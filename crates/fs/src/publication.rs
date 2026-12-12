//! Coordinate a setting change with the final publication of background work.
#[cfg(unix)]
use std::io;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// A fresh permit is issued after revocation. Already queued workers retain
/// their original permit, even across a quick off/on toggle.
#[derive(Clone, Default)]
pub struct WritePermit {
    revoked: Arc<AtomicBool>,
    publishing: Arc<Mutex<()>>,
}

impl WritePermit {
    /// Reject new publications immediately. Call revoke off the UI thread to drain a rename already in progress.
    pub fn stop(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    pub fn revoke(&self) {
        self.stop();
        // Wait only for a commit that was admitted before the stop.
        drop(self.publishing.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }

    /// Keep encoding, staging and fsync outside this critical section.
    #[cfg(unix)]
    pub(crate) fn publish(&self, commit: impl FnOnce() -> io::Result<()>) -> io::Result<bool> {
        let _guard = self.publishing.lock().unwrap_or_else(|e| e.into_inner());
        if !self.active() {
            return Ok(false);
        }
        commit()?;
        Ok(true)
    }
}
