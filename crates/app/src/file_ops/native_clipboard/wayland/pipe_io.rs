use file_explorer_core::clipboard_formats::ClipboardPayloads;
use futures::channel::oneshot;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::{self as fd_io, Errno};
use rustix::pipe::{PipeFlags, fcntl_getpipe_size, fcntl_setpipe_size, pipe_with};
use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use super::{Mime, READ_TIMEOUT};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_TRANSFERS_PER_DIRECTION: usize = 8;

#[derive(Default)]
pub(super) struct TransferSlots(Arc<AtomicUsize>);

impl TransferSlots {
    pub(super) fn try_acquire(&self) -> Option<TransferSlot> {
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |active| {
                (active < MAX_TRANSFERS_PER_DIRECTION).then_some(active + 1)
            })
            .ok()?;
        Some(TransferSlot(self.0.clone()))
    }
}

pub(super) struct TransferSlot(Arc<AtomicUsize>);

impl Drop for TransferSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn remaining(deadline: Instant) -> io::Result<Timespec> {
    let wait = deadline.saturating_duration_since(Instant::now());
    if wait.is_zero() {
        return Err(timeout());
    }
    Timespec::try_from(wait).map_err(io::Error::other)
}

pub(super) fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "clipboard transfer timed out")
}

fn nonblocking(fd: &OwnedFd) -> io::Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

pub(super) fn reader_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
    // The source expects a blocking write end.
    nonblocking(&reader)?;
    Ok((reader, writer))
}

pub(super) async fn read_on_thread(
    fd: OwnedFd,
    deadline: Instant,
    mime: Mime,
    slot: TransferSlot,
) -> io::Result<Vec<u8>> {
    let (reply, result) = oneshot::channel();
    thread::Builder::new()
        .name("file-clipboard-read".into())
        .spawn(move || {
            if !reply.is_canceled() {
                let bytes = read(fd, deadline, mime);
                drop(slot);
                reply.send(bytes).ok();
            }
        })?;
    result.await.map_err(|_| io::ErrorKind::BrokenPipe)?
}

fn read(fd: OwnedFd, deadline: Instant, mime: Mime) -> io::Result<Vec<u8>> {
    let limit = if matches!(mime, Mime::KdeCut) {
        1
    } else {
        MAX_BYTES
    };
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        wait_for(&fd, PollFlags::IN, deadline)?;
        match fd_io::read(&fd, &mut buffer) {
            Ok(0) => return Ok(output),
            Ok(count) if output.len() + count <= limit => {
                output.extend_from_slice(&buffer[..count])
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("clipboard data exceeds {limit} bytes"),
                ));
            }
            Err(Errno::INTR | Errno::AGAIN) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

pub(super) fn serve(
    fd: OwnedFd,
    payloads: Arc<ClipboardPayloads>,
    mime: String,
    writers: &TransferSlots,
) {
    let Some(slot) = writers.try_acquire() else {
        return;
    };
    thread::Builder::new()
        .name("file-clipboard-send".into())
        .spawn(move || {
            let _slot = slot;
            if let Some(bytes) = payloads.bytes_for(&mime) {
                write(fd, bytes, Instant::now() + READ_TIMEOUT).ok();
            }
        })
        .ok();
}

fn write(fd: OwnedFd, bytes: &[u8], deadline: Instant) -> io::Result<()> {
    write_with_resize(fd, bytes, deadline, |fd, requested| {
        let _ = fcntl_setpipe_size(fd, requested);
    })
}

fn write_with_resize(
    fd: OwnedFd,
    mut bytes: &[u8],
    deadline: Instant,
    resize: impl FnOnce(&OwnedFd, usize),
) -> io::Result<()> {
    nonblocking(&fd)?;
    // A pipe with room for the whole payload takes it in one write, so a reader
    // that stalls cannot see a URI cut short at the deadline. Growing the pipe
    // is best effort: past the user's pipe size limit (usually 1 MiB), or once
    // the user's pipe buffer quota is spent, a stalled read can still end
    // mid-record.
    if fcntl_getpipe_size(&fd).is_ok_and(|size| size < bytes.len()) {
        resize(&fd, bytes.len());
    }
    while !bytes.is_empty() {
        wait_for(&fd, PollFlags::OUT, deadline)?;
        match fd_io::write(&fd, bytes) {
            Ok(count) => bytes = &bytes[count..],
            Err(Errno::INTR | Errno::AGAIN) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn wait_for(fd: &OwnedFd, flags: PollFlags, deadline: Instant) -> io::Result<()> {
    let mut fds = [PollFd::new(fd, flags)];
    loop {
        match poll(&mut fds, Some(&remaining(deadline)?)) {
            Ok(0) => return Err(timeout()),
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_active_writes_closes_excess_requests_and_reuses_released_slots() {
        use file_explorer_core::clipboard_formats::{ClipboardMode, GNOME_FILES, encode};

        let writers = TransferSlots::default();
        let mut active: Vec<_> = (0..MAX_TRANSFERS_PER_DIRECTION)
            .map(|_| writers.try_acquire().unwrap())
            .collect();
        assert!(writers.try_acquire().is_none());
        let deadline = Instant::now() + READ_TIMEOUT;
        let (reader, writer) = reader_pipe().unwrap();
        let payloads = Arc::new(encode(ClipboardMode::Copy, &["/tmp/file".into()]));
        serve(writer, payloads, GNOME_FILES.into(), &writers);
        assert!(read(reader, deadline, Mime::Gnome).unwrap().is_empty());
        drop(active.pop());
        assert!(writers.try_acquire().is_some());
    }

    #[test]
    fn a_pending_pipe_read_yields_to_the_executor() {
        futures::executor::block_on(async {
            let (reader, writer) = reader_pipe().unwrap();
            let deadline = Instant::now() + READ_TIMEOUT;
            let slot = TransferSlots::default().try_acquire().unwrap();
            let mut read = std::pin::pin!(read_on_thread(reader, deadline, Mime::Gnome, slot));
            assert!(futures::poll!(&mut read).is_pending());
            write(writer, b"clipboard", deadline).unwrap();
            assert_eq!(read.await.unwrap(), b"clipboard");
        });
    }

    #[test]
    fn reads_available_bytes_through_eof() {
        let (reader, writer) = reader_pipe().unwrap();
        let deadline = Instant::now() + READ_TIMEOUT;
        write(writer, b"clipboard", deadline).unwrap();
        assert_eq!(read(reader, deadline, Mime::Gnome).unwrap(), b"clipboard");
    }

    #[test]
    fn a_payload_within_the_pipe_limit_is_written_whole_without_a_reader() {
        let (reader, writer) = reader_pipe().unwrap();
        // The per-user quota changes concurrently. Reserve on the pipe that
        // will actually be tested rather than holding a second pipe open.
        let capacity = fcntl_setpipe_size(&writer, 256 * 1024)
            .unwrap_or_else(|_| fcntl_getpipe_size(&writer).unwrap());
        assert!(capacity > 0);
        let payload = vec![b'x'; capacity];
        // Nothing reads until the write has returned.
        write(writer, &payload, Instant::now() + READ_TIMEOUT).unwrap();
        let deadline = Instant::now() + READ_TIMEOUT;
        assert_eq!(read(reader, deadline, Mime::Gnome).unwrap(), payload);
    }

    #[test]
    fn oversized_payload_attempts_growth_even_when_the_reader_is_draining() {
        let (reader, writer) = reader_pipe().unwrap();
        let size = fcntl_getpipe_size(&writer).unwrap() + 1;
        let payload = vec![b'x'; size];
        let deadline = Instant::now() + READ_TIMEOUT;
        let reading = std::thread::spawn(move || read(reader, deadline, Mime::Gnome));
        let mut requested = None;
        write_with_resize(writer, &payload, deadline, |_, capacity| {
            requested = Some(capacity)
        })
        .unwrap();
        assert_eq!(requested, Some(size));
        assert_eq!(reading.join().unwrap().unwrap(), payload);
    }

    #[test]
    fn a_payload_past_the_pipe_limit_is_written_to_a_draining_reader() {
        let (reader, writer) = reader_pipe().unwrap();
        let payload = vec![b'x'; 4 * 1024 * 1024];
        let deadline = Instant::now() + READ_TIMEOUT;
        let reading = std::thread::spawn(move || read(reader, deadline, Mime::Gnome));
        write(writer, &payload, deadline).unwrap();
        assert_eq!(reading.join().unwrap().unwrap(), payload);
    }

    #[test]
    fn open_pipe_does_not_extend_read_deadline() {
        let (reader, _writer) = reader_pipe().unwrap();
        let error = read(reader, Instant::now(), Mime::Gnome).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn rejects_a_payload_larger_than_the_read_cap() {
        let (reader, writer) = reader_pipe().unwrap();
        let deadline = Instant::now() + READ_TIMEOUT;
        let send = std::thread::spawn(move || {
            let chunk = [b'x'; 8192];
            for _ in 0..MAX_BYTES / chunk.len() {
                let mut bytes = &chunk[..];
                while !bytes.is_empty() {
                    let sent = fd_io::write(&writer, bytes).unwrap();
                    bytes = &bytes[sent..];
                }
            }
            write(writer, b"x", deadline).unwrap();
        });
        assert_eq!(
            read(reader, deadline, Mime::Gnome).unwrap_err().to_string(),
            format!("clipboard data exceeds {MAX_BYTES} bytes")
        );
        send.join().unwrap();
    }
}
