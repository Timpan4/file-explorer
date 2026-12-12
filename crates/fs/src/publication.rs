//! Coordinate a setting change with the final publication of background work.
#[cfg(unix)]
use std::io;
use std::sync::{Arc, Mutex};

/// A fresh permit is issued after revocation. Already queued workers retain
/// their original permit, even across a quick off/on toggle.
#[derive(Clone, Default)]
pub struct WritePermit {
    revoked: Arc<Mutex<bool>>,
}

impl WritePermit {
    pub fn revoke(&self) {
        *self.revoked.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    pub fn active(&self) -> bool {
        !*self.revoked.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep encoding, staging and fsync outside this critical section.
    #[cfg(unix)]
    pub(crate) fn publish(&self, commit: impl FnOnce() -> io::Result<()>) -> io::Result<bool> {
        let revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        if *revoked {
            return Ok(false);
        }
        commit()?;
        Ok(true)
    }
}
