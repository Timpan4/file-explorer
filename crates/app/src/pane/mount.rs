//! A disconnected tab must not list or edit the host's underlying mount point.
use super::{Pane, PaneEvent};
use file_explorer_core::{History, state::MountHint};
use file_explorer_fs::FsError;
use gpui_kit::Context;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

impl Pane {
    pub(crate) fn restore_tab(&mut self, first: usize, mount: Option<MountHint>) {
        self.first_visible = first;
        self.offline = mount.is_some();
        self.mount = mount;
        self.restoring = true;
    }

    pub(super) fn isolate_reads(&self, cx: &gpui_kit::App) -> bool {
        (self.mount.is_some() || file_explorer_fs::archive::mount_path(self.dir()))
            && cx.has_global::<crate::devices::Enabled>()
    }

    pub(crate) fn mount(&self) -> Option<&MountHint> {
        self.mount.as_ref()
    }

    pub(super) fn restored_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.restoring {
            self.restoring = false;
            if self.dir() != path {
                self.history = History::new(path.to_owned());
                self.first_visible = 0;
                cx.emit(PaneEvent::Navigated);
            }
        }
    }

    pub(crate) fn sync_mount(&mut self, mounts: &[MountHint], cx: &mut Context<Self>) {
        let current = mounts
            .iter()
            .filter(|mount| self.dir().starts_with(&mount.root))
            .max_by_key(|mount| mount.root.as_os_str().len());
        let Some(expected) = &self.mount else {
            if let Some(mount) = current {
                self.mount = Some(mount.clone());
                if self.stale {
                    self.load(cx);
                }
            }
            return;
        };
        let available = current.is_some_and(|mount| {
            mount.root == expected.root && (expected.uuid.is_none() || expected.uuid == mount.uuid)
        });
        if self.offline == available {
            self.offline = !available;
            if !self.is_deferred() {
                self.load(cx);
            }
        }
    }

    pub(super) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self._load_task = None;
        self._git = None;
        self.member_task = None;
        self.rename_after_load = None;
        self.leave_rename(cx);
        let reason = io::Error::new(
            io::ErrorKind::NotConnected,
            "reconnect the original drive or server",
        );
        self.fail_load(self.generation, &FsError::Io(reason), cx);
    }
}

// A kernel read on a disconnected share can outlive cancellation. Bound the
// number of those calls, and let unrelated panes keep the shared workers.
static MOUNT_READS: AtomicUsize = AtomicUsize::new(0);
const MAX_MOUNT_READS: usize = 6;
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        MOUNT_READS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) async fn read_location<T: Send + 'static>(
    isolate: bool,
    read: impl FnOnce() -> Result<T, FsError> + Send + 'static,
) -> Result<T, FsError> {
    if !isolate {
        return read();
    }
    MOUNT_READS
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
            (count < MAX_MOUNT_READS).then_some(count + 1)
        })
        .map_err(|_| io::Error::other("too many pending drive reads"))?;
    let slot = Slot;
    let (send, receive) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("mount-read".into())
        .spawn(move || {
            let result = read();
            drop(slot);
            let _ = send.send(result);
        })?;
    receive
        .await
        .map_err(|_| io::Error::other("drive reader stopped"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_drives_are_bounded_and_do_not_block_local_reads() {
        use futures::{FutureExt as _, executor::block_on};
        use std::{sync::mpsc, time::Duration};
        let (entered, events) = mpsc::channel();
        let mut releases = Vec::new();
        let mut tasks = Vec::new();
        for _ in 0..MAX_MOUNT_READS {
            let (send, receive) = mpsc::channel();
            let entered = entered.clone();
            let mut task = Box::pin(read_location(true, move || {
                entered.send(()).unwrap();
                receive.recv_timeout(Duration::from_secs(8)).unwrap();
                Ok(())
            }));
            assert!(task.as_mut().now_or_never().is_none());
            releases.push(send);
            tasks.push(task);
        }
        for _ in 0..MAX_MOUNT_READS {
            events.recv_timeout(Duration::from_secs(4)).unwrap();
        }
        assert!(block_on(read_location(true, || Ok(()))).is_err());
        assert_eq!(block_on(read_location(false, || Ok(42))).unwrap(), 42);
        for send in releases {
            send.send(()).unwrap();
        }
        for task in tasks {
            block_on(task).unwrap();
        }
        assert_eq!(block_on(read_location(true, || Ok(12))).unwrap(), 12);
    }
}
