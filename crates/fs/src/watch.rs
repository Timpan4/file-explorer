use crate::FsError;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use std::path::Path;

/// Watches one folder (not its subfolders) for changes to its entries. Dropping it
/// stops watching.
pub struct DirWatcher {
    _watcher: RecommendedWatcher,
}

/// Calls `on_change` from the watcher thread whenever an entry in `dir` is created,
/// removed, renamed, or modified. Access events are ignored: listing the folder opens
/// it, and reacting to that would refresh forever.
pub fn watch_directory(
    dir: &Path,
    on_change: impl Fn() + Send + 'static,
) -> Result<DirWatcher, FsError> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        match event {
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => {}
            // Errors (such as a dropped event queue) mean the listing may be stale.
            _ => on_change(),
        }
    })
    .map_err(watch_error)?;
    watcher
        .watch(dir, RecursiveMode::NonRecursive)
        .map_err(watch_error)?;
    Ok(DirWatcher { _watcher: watcher })
}

fn watch_error(error: notify::Error) -> FsError {
    match error.kind {
        notify::ErrorKind::Io(io) => FsError::Io(io),
        _ => FsError::Io(std::io::Error::other(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn reports_created_files_and_ignores_listing() {
        let dir = tempfile::tempdir().unwrap();
        let (sender, receiver) = mpsc::channel();
        let _watcher = watch_directory(dir.path(), move || {
            sender.send(()).ok();
        })
        .unwrap();

        std::fs::read_dir(dir.path()).unwrap().for_each(drop);
        // Delivery is asynchronous: wait out a quiet period so a late listing event
        // fails here instead of satisfying the create assertion below.
        assert!(
            receiver.recv_timeout(Duration::from_millis(300)).is_err(),
            "listing must not count as a change"
        );

        std::fs::write(dir.path().join("new.txt"), b"x").unwrap();
        // The watcher thread delivers asynchronously; bound the test, not the app.
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("creating a file is reported");
    }
}
