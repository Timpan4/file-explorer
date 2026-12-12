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
                if !self.is_deferred() {
                    // A newly mounted tree can have the same path and names
                    // as the host folder that used to be visible here.
                    if self.listing.resolved && self.listing.dir == self.dir() {
                        self.invalidate_volume(cx);
                    }
                    self.load(cx);
                }
            }
            return;
        };
        let same_root = current.filter(|mount| mount.root == expected.root);
        let available = same_root.is_some_and(|mount| {
            expected.uuid == mount.uuid && (!self.offline || expected.uuid.is_some())
        });
        let nested = current.filter(|mount| {
            mount.root != expected.root
                && mount.root.starts_with(&expected.root)
                && mounts.contains(expected)
        });
        let reconnect = if nested.is_some() {
            nested.cloned()
        } else if !available && expected.uuid.is_none() {
            same_root.cloned()
        } else {
            None
        };
        let changed = self.reconnect != reconnect;
        self.reconnect = reconnect;
        if self.offline == available || changed {
            self.offline = !available;
            if !self.is_deferred() {
                self.load(cx);
            }
        }
    }

    fn invalidate_volume(&mut self, cx: &mut Context<Self>) {
        self.size_pass = None;
        self.abandon_rename(cx);
        self.rename_after_load = None;
        self.selection.clear();
        self.selection_revision += 1;
        self.pending_reveal = None;
        self.select_after_load = None;
        self.reveal_after_load = None;
        self.batch_selection = None;
        self.listing.resolved = false;
        self.listing.archive = None;
        self.listing.entries = Default::default();
        self.rows.clear();
        self.counts = Default::default();
        self.git_status.clear();
        self.watcher = None;
        self._git = None;
        self.stale = true;
        self.provisional = false;
        self.first_visible = 0;
        cx.emit(PaneEvent::Navigated);
    }

    /// Explicit Refresh can accept an unidentified drive or a nested overlay.
    pub(crate) fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(current) = self.reconnect.take() {
            self.offline = false;
            self.mount = Some(current);
            self.invalidate_volume(cx);
        }
        self.load(cx);
    }

    pub(super) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self._load_task = None;
        self._git = None;
        self.member_task = None;
        self.rename_after_load = None;
        self.size_pass = None;
        self.abandon_rename(cx);
        let reason = io::Error::new(
            io::ErrorKind::NotConnected,
            if self
                .reconnect
                .as_ref()
                .zip(self.mount.as_ref())
                .is_some_and(|(new, old)| new.root != old.root)
            {
                "a nested drive covers this folder. Verify the drive before switching with F5"
            } else if self.reconnect.is_some() {
                "drive identity unknown. Verify the current drive before opening it with F5"
            } else {
                "reconnect the original drive or server"
            },
        );
        self.fail_load(self.generation, &FsError::Io(reason), cx);
    }
}

// A kernel read on a disconnected share can outlive cancellation. Bound the
// number of those calls, and let unrelated panes keep the shared workers.
static MOUNT_READS: AtomicUsize = AtomicUsize::new(0);
const MAX_MOUNT_READS: usize = 6;
struct Slot(&'static AtomicUsize);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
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
    let slot = Slot(&MOUNT_READS);
    isolated(move || {
        let _slot = slot;
        read()
    })
    .await
}

// Only two libgit2 scans can be in blocking calls at a time. Waiting for
// capacity is asynchronous, so a dropped pane also drops its queued scan.
#[derive(Clone)]
pub(super) struct GitSlots(async_channel::Sender<()>, async_channel::Receiver<()>);
impl gpui_kit::Global for GitSlots {}
impl Default for GitSlots {
    fn default() -> Self {
        let (send, receive) = async_channel::bounded(2);
        Self(send, receive)
    }
}
impl GitSlots {
    async fn acquire(&self) -> GitSlot {
        self.0.send(()).await.expect("slot receiver stays open");
        GitSlot(self.1.clone())
    }
}
struct GitSlot(async_channel::Receiver<()>);
impl Drop for GitSlot {
    fn drop(&mut self) {
        let _ = self.0.try_recv();
    }
}

pub(super) async fn read_git<T: Send + 'static>(
    slots: GitSlots,
    isolate: bool,
    read: impl FnOnce() -> T + Send + 'static,
) -> Result<T, FsError> {
    let permit = slots.acquire().await;
    if !isolate {
        return Ok(read());
    }
    // The blocking syscall may outlive its caller. Hold the permit on the
    // worker itself and keep these slots separate from directory listings.
    isolated(move || {
        let _permit = permit;
        Ok(read())
    })
    .await
}

async fn isolated<T: Send + 'static>(
    read: impl FnOnce() -> Result<T, FsError> + Send + 'static,
) -> Result<T, FsError> {
    let (send, receive) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("mount-read".into())
        .spawn(move || {
            let _ = send.send(read());
        })?;
    receive
        .await
        .map_err(|_| io::Error::other("drive reader stopped"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn unidentified_mount_requires_explicit_retry_after_disconnect_and_restore(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let root = tempfile::tempdir().unwrap();
        let hint = MountHint {
            root: root.path().to_owned(),
            uuid: None,
        };
        std::fs::write(root.path().join("old"), b"").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(super::super::LiveRefresh(false));
            cx.new(|cx| Pane::new(root.path().to_owned(), cx))
        });
        cx.run_until_parked();
        pane.update(cx, |p, cx| {
            p.select_all(cx);
            assert_eq!(p.selected_paths(), [root.path().join("old")]);
            p.sync_mount(std::slice::from_ref(&hint), cx);
            assert!(!p.has_complete_listing());
            assert!(p.rows().is_empty());
            assert!(p.selected_paths().is_empty());
        });
        cx.run_until_parked();
        pane.update(cx, |p, cx| {
            assert!(p.has_complete_listing());
            assert!(p.selected_paths().is_empty());
            p.select_all(cx);
            assert_eq!(p.selected_paths(), [root.path().join("old")]);
            p.sync_mount(&[], cx);
            assert!(p.is_showing_previous_folder());
        });
        let restored = cx.new(|cx| {
            let mut p = Pane::new_deferred(root.path().to_owned(), cx);
            p.restore_tab(10, Some(hint.clone()));
            p
        });
        std::fs::write(root.path().join("new"), b"").unwrap();
        for pane in [pane, restored] {
            pane.update(cx, |p, cx| {
                p.sync_mount(std::slice::from_ref(&hint), cx);
                p.ensure_loaded(cx);
                p.refresh(cx);
            });
            cx.run_until_parked();
            pane.update(cx, |p, cx| {
                assert!(p.is_showing_previous_folder());
                assert!(p.warning().unwrap().contains("Verify"));
                assert!(p.selected_paths().is_empty());
                p.retry(cx);
            });
            cx.run_until_parked();
            cx.update(|cx| {
                let p = pane.read(cx);
                assert!(p.has_complete_listing());
                assert_eq!(p.entries().len(), 2);
                assert!(p.selected_paths().is_empty());
            });
        }
    }

    #[test]
    fn git_scans_wait_for_a_slot_without_losing_a_request() {
        use futures::{FutureExt as _, executor::block_on};
        let slots = GitSlots::default();
        let first = block_on(slots.acquire());
        let _second = block_on(slots.acquire());
        let mut queued = Box::pin(slots.acquire());
        assert!(queued.as_mut().now_or_never().is_none());
        drop(first);
        let _third = queued.now_or_never().expect("next scan admitted");
        assert_eq!(slots.1.len(), 2);
    }

    #[gpui_kit::test]
    fn nested_mount_requires_an_explicit_switch_and_drops_the_old_selection(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("item"), b"a").unwrap();
        let base = MountHint {
            root: root.path().to_owned(),
            uuid: Some("parent".into()),
        };
        let child = MountHint {
            root: nested.clone(),
            uuid: Some("child".into()),
        };
        let pane = cx.update(|cx| {
            cx.set_global(super::super::LiveRefresh(false));
            cx.new(|cx| Pane::new(nested, cx))
        });
        cx.run_until_parked();
        pane.update(cx, |p, cx| p.sync_mount(std::slice::from_ref(&base), cx));
        cx.run_until_parked();
        pane.update(cx, |p, cx| {
            p.select_all(cx);
            assert_eq!(p.selected_paths().len(), 1);
            p.sync_mount(std::slice::from_ref(&child), cx);
            assert!(p.reconnect.is_none(), "missing original mount");
            p.sync_mount(&[base, child.clone()], cx);
            assert!(p.offline);
            assert_eq!(p.reconnect.as_ref(), Some(&child));
            assert!(p.selected_paths().is_empty());
            p.retry(cx);
            assert!(p.rows().is_empty());
            assert_eq!(p.mount(), Some(&child));
        });
        cx.run_until_parked();
        pane.update(cx, |p, _| {
            assert!(p.has_complete_listing());
            assert!(p.selected_paths().is_empty());
        });
    }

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
        assert_eq!(
            block_on(read_git(GitSlots::default(), true, || 23)).unwrap(),
            23
        );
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
