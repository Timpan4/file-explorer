//! Snapshots travel with jobs, including those waiting on a clipboard read.
use super::{Device, Enabled};
use file_explorer_core::clipboard_formats::decode_uri;
use file_explorer_fs::mount::MountIdentity;
use gpui_kit::{App, Global};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone)]
struct Drive {
    root: PathBuf,
    uuid: Option<String>,
    identity: Option<MountIdentity>,
    removed: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub(crate) struct Drives(Arc<Vec<Drive>>);
impl Global for Drives {}

impl Drives {
    pub(crate) fn snapshot(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    pub(crate) fn update(devices: &[Device], cx: &mut App) {
        if !cx.has_global::<Enabled>() {
            return;
        }
        let old = Self::snapshot(cx);
        let mut current = Vec::new();
        for device in devices {
            let Some(root) = device
                .location
                .as_ref()
                .and_then(|u| decode_uri(u.as_bytes()))
                .filter(|p| p.parent().is_some())
            else {
                continue;
            };
            let previous = old
                .0
                .iter()
                .find(|d| d.root == root && d.uuid == device.uuid && d.identity == device.identity);
            current.push(previous.cloned().unwrap_or_else(|| Drive {
                root,
                uuid: device.uuid.clone(),
                identity: device.identity,
                removed: Arc::default(),
            }));
        }
        for previous in old.0.iter() {
            if !current
                .iter()
                .any(|d| Arc::ptr_eq(&d.removed, &previous.removed))
            {
                previous.removed.store(true, Ordering::Release);
            }
        }
        current.sort_by_key(|d| std::cmp::Reverse(d.root.as_os_str().len()));
        cx.set_global(Self(Arc::new(current)));
    }

    pub(crate) fn check(&self, path: &Path) -> io::Result<()> {
        self.check_all(std::iter::once(path))
    }

    pub(crate) fn check_all<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut checked = std::collections::HashSet::new();
        for path in paths {
            let Some(d) = self.0.iter().find(|d| path.starts_with(&d.root)) else {
                continue;
            };
            if checked.insert(&d.root)
                && (d.removed.load(Ordering::Acquire)
                    || !d.identity.is_some_and(|id| id.verify(&d.root).is_ok()))
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    format!(
                        "Cannot verify the original drive at {}. Reconnect it and refresh with F5.",
                        d.root.display()
                    ),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_ops::{FileClipboard, FileOpsQueue};
    use file_explorer_core::{TransferKind, TransferRequest, clipboard_formats::file_uri};
    use gpui_kit::AppContext as _;

    #[gpui_kit::test]
    async fn repurposed_mount_cannot_receive_a_queued_move(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drive");
        let source = dir.path().join("keep");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(&source, b"original").unwrap();
        let drive = Device {
            id: "fake".into(),
            label: "Drive".into(),
            location: Some(file_uri(&root).unwrap()),
            identity: Some(MountIdentity::observe(&root, false).unwrap()),
            uuid: Some("first".into()),
            mount: false,
            unmount: true,
            eject: false,
        };
        cx.update(|cx| {
            cx.set_global(Enabled);
            Drives::update(std::slice::from_ref(&drive), cx);
        });
        cx.executor().allow_parking();
        let clipboard = cx.new(|_| FileClipboard::default());
        let queue = cx.new(|cx| FileOpsQueue::new(clipboard, cx));
        queue.update(cx, |queue, cx| {
            queue.enqueue(
                TransferRequest {
                    id: 1,
                    kind: TransferKind::Move,
                    sources: vec![source.clone()],
                    destination: Some(root.clone()),
                },
                cx,
            );
            std::fs::rename(&root, dir.path().join("removed")).unwrap();
            std::fs::create_dir(&root).unwrap();
        });
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        assert_eq!(std::fs::read(source).unwrap(), b"original");
        assert!(!root.join("keep").exists());
    }
}
