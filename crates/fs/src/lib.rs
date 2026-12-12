//! Filesystem IO for the explorer. Every function here blocks; callers run them on a
//! background executor and pass a cancel flag for work that can race navigation.

pub mod archive;
#[cfg(unix)]
pub mod batch_rename;
#[cfg(target_os = "linux")]
pub mod cache;
pub mod chooser;
pub mod create_file;
mod dir_size;
#[cfg(target_os = "linux")]
pub mod git;
pub mod icons;
#[cfg(target_os = "linux")]
pub mod index;
pub mod inspector;
pub mod launch;
mod listing;
#[cfg(target_os = "linux")]
pub mod mount;
mod ops;
mod places;
#[cfg(target_os = "linux")]
pub mod properties;
mod publication;
#[cfg(target_os = "linux")]
pub mod recovery;
pub mod search;
#[cfg(unix)]
pub mod state_store;
pub use publication::WritePermit;
pub mod thumbnails;
pub mod transfer;
mod watch;

pub use create_file::create_file;
pub use dir_size::{DirSize, dir_size};
pub use inspector::{FileInspection, InspectKind, InspectLimits, PreviewContent, inspect};
pub use listing::{carry_verified_sizes, list_directory, read_metadata};
pub use ops::{create_folder, rename, trash};
pub use places::{Place, PlaceKind, Usage, home_dir, places, usage};
pub use search::{SearchOptions, SearchStats, walk_search};
#[cfg(unix)]
pub use state_store::{
    LoadOutcome, Locations, load_bookmarks, load_session, resolve_existing_ancestor,
    save_bookmarks, save_session,
};
pub use thumbnails::{
    ThumbnailCache, ThumbnailImage, ThumbnailKey, ThumbnailLimits, generate_thumbnail,
};
pub use transfer::execute_transfer;
pub use watch::{DirWatcher, watch_directory};

/// Set by the owner when a newer request supersedes this one.
pub type CancelFlag = std::sync::atomic::AtomicBool;

#[cfg(target_os = "linux")]
fn openat2_error(err: rustix::io::Errno) -> std::io::Error {
    use rustix::io::Errno;
    match err {
        Errno::NOSYS | Errno::PERM => std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "This operation needs Linux 5.6 or newer with openat2 allowed. Check the kernel and sandbox settings.",
        ),
        _ => err.into(),
    }
}

#[derive(Debug)]
pub enum FsError {
    Cancelled,
    Io(std::io::Error),
    Archive {
        action: &'static str,
        path: std::path::PathBuf,
        reason: Box<dyn std::error::Error + Send + Sync>,
    },
    /// The user supplied a name the filesystem would reject or misinterpret.
    InvalidName(&'static str),
    AlreadyExists(String),
    Trash(String),
    TrashCleanup(String),
    InHolding(String),
    PublishedElsewhere(std::path::PathBuf),
}

impl std::fmt::Display for FsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("cancelled"),
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Archive {
                action,
                path,
                reason,
            } => {
                write!(formatter, "Could not {action} {}: {reason}", path.display())
            }
            Self::InvalidName(reason) => formatter.write_str(reason),
            Self::AlreadyExists(name) => write!(formatter, "\"{name}\" already exists"),
            Self::PublishedElsewhere(path) => write!(
                formatter,
                "Created {}, but the output or its location changed. Undo is unavailable.",
                path.display()
            ),
            Self::TrashCleanup(message) | Self::InHolding(message) => formatter.write_str(message),
            Self::Trash(message) => write!(formatter, "could not move to trash: {message}"),
        }
    }
}

impl std::error::Error for FsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Archive { reason, .. } => Some(reason.as_ref()),
            _ => None,
        }
    }
}

impl From<std::io::Error> for FsError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use super::FsError;
    use std::error::Error as _;

    #[test]
    fn io_errors_expose_their_source() {
        let error = FsError::from(std::io::Error::other("disk"));
        assert_eq!(error.source().map(ToString::to_string), Some("disk".into()));
        assert!(FsError::Cancelled.source().is_none());
    }
}
