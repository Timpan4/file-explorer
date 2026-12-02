use file_explorer_core::clipboard_formats::ClipboardPayloads;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::{self as fd_io, Errno};
use rustix::pipe::{PipeFlags, pipe_with};
use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

use super::{Mime, READ_TIMEOUT};

const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn remaining(deadline: Instant) -> io::Result<Timespec> {
    let wait = deadline.saturating_duration_since(Instant::now());
    if wait.is_zero() {
        return Err(timeout());
    }
    Timespec::try_from(wait).map_err(io::Error::other)
}

fn timeout() -> io::Error {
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

pub(super) fn read(fd: OwnedFd, deadline: Instant, mime: Mime) -> io::Result<Vec<u8>> {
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

pub(super) fn serve(fd: OwnedFd, payloads: Arc<ClipboardPayloads>, mime: String) {
    std::thread::Builder::new()
        .name("file-clipboard-send".into())
        .spawn(move || {
            if let Some(bytes) = payloads.bytes_for(&mime) {
                write(fd, bytes, Instant::now() + READ_TIMEOUT).ok();
            }
        })
        .ok();
}

fn write(fd: OwnedFd, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    nonblocking(&fd)?;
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
    fn reads_available_bytes_through_eof() {
        let (reader, writer) = reader_pipe().unwrap();
        let deadline = Instant::now() + READ_TIMEOUT;
        write(writer, b"clipboard", deadline).unwrap();
        assert_eq!(read(reader, deadline, Mime::Gnome).unwrap(), b"clipboard");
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
