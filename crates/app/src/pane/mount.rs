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
        self.clear_volume_actions(cx);
        self.listing.resolved = false;
        self.listing.directory_id = None;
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

    pub(crate) fn matches_live_folder(&self, dir: &Path) -> bool {
        !self.offline && self.dir() == dir
    }

    fn clear_volume_actions(&mut self, cx: &mut Context<Self>) {
        self.cancel_reprojection();
        self.member_task = None;
        self.size_pass = None;
        self.abandon_rename(cx);
        self.rename_after_load = None;
        self.selection.clear();
        self.selection_revision += 1;
        self.counts.selected = 0;
        self.pending_reveal = None;
        self.select_after_load = None;
        self.reveal_after_load = None;
        self.batch_selection = None;
    }

    pub(super) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self._load_task = None;
        self._git = None;
        self.clear_volume_actions(cx);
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
static MOUNT_THREADS: AtomicUsize = AtomicUsize::new(0);
const MAX_MOUNT_READS: usize = 6;
/// How long a read waits for a stalled one to finish before it fails.
const SLOT_WAIT: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 250 } else { 2_000 });
static ACTIVE: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static FREE: std::sync::Condvar = std::sync::Condvar::new();
struct ThreadSlot;
impl Drop for ThreadSlot {
    fn drop(&mut self) {
        MOUNT_THREADS.fetch_sub(1, Ordering::Relaxed);
    }
}
struct ReadSlot;
impl Drop for ReadSlot {
    fn drop(&mut self) {
        *ACTIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        FREE.notify_one();
    }
}

pub(crate) async fn read_location<T: Send + 'static>(
    isolate: bool,
    read: impl FnOnce() -> Result<T, FsError> + Send + 'static,
) -> Result<T, FsError> {
    if !isolate {
        return read();
    }
    // Allow one further wave to wait on dedicated threads. Never park
    // GPUI workers behind a drive that could remain in a syscall.
    MOUNT_THREADS
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 2 * MAX_MOUNT_READS).then_some(n + 1)
        })
        .map_err(|_| io::Error::other("too many pending drive reads"))?;
    let slot = ThreadSlot;
    let (send, receive) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("mount-read".into())
        .spawn(move || {
            let _slot = slot;
            let active = ACTIVE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (mut active, _) = FREE
                .wait_timeout_while(active, SLOT_WAIT, |n| {
                    *n >= MAX_MOUNT_READS && !send.is_canceled()
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if send.is_canceled() {
                FREE.notify_one();
                return;
            }
            if *active >= MAX_MOUNT_READS {
                let _ = send.send(Err(io::Error::other("too many pending drive reads").into()));
                return;
            }
            *active += 1;
            drop(active);
            let _permit = ReadSlot;
            let _ = send.send(read());
        })?;
    receive
        .await
        .map_err(|_| io::Error::other("drive reader stopped"))?
}

// Each pool admits at most two blocking libgit2 calls. Waiting for
// capacity is asynchronous, so a dropped pane also drops its queued scan.
#[derive(Clone)]
struct Pool(async_channel::Sender<()>, async_channel::Receiver<()>);
#[derive(Default, Clone)]
pub(super) struct GitSlots {
    local: Pool,
    mounted: Pool,
}
impl gpui_kit::Global for GitSlots {}
impl Default for Pool {
    fn default() -> Self {
        let (send, receive) = async_channel::bounded(2);
        Self(send, receive)
    }
}
impl Pool {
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
    let permit = if isolate {
        slots.mounted.acquire().await
    } else {
        slots.local.acquire().await
    };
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
        let first = block_on(slots.mounted.acquire());
        let _second = block_on(slots.mounted.acquire());
        let mut queued = Box::pin(slots.mounted.acquire());
        assert!(queued.as_mut().now_or_never().is_none());
        drop(first);
        let _third = queued.now_or_never().expect("next scan admitted");
        assert_eq!(slots.mounted.1.len(), 2);
        assert!(slots.local.acquire().now_or_never().is_some());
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
        let mut seventh = Box::pin(read_location(true, || Ok(7)));
        assert!(seventh.as_mut().now_or_never().is_none());
        releases.pop().unwrap().send(()).unwrap();
        assert_eq!(block_on(seventh).unwrap(), 7);
        for send in releases {
            send.send(()).unwrap();
        }
        for task in tasks {
            block_on(task).unwrap();
        }
        assert_eq!(block_on(read_location(true, || Ok(12))).unwrap(), 12);
    }
}
