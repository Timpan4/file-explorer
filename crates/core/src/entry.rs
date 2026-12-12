use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::time::SystemTime;

/// What a directory entry is, as reported by the directory read itself (no `stat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Directory,
    File,
    /// A symlink whose target is a directory navigates like a directory.
    SymlinkToDirectory,
    Symlink,
    Other,
}

impl EntryKind {
    /// Entries that open by navigating into them.
    pub fn is_navigable(self) -> bool {
        matches!(self, Self::Directory | Self::SymlinkToDirectory)
    }
}

/// Fields that need a `stat` call. Filled in after the first paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Metadata {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// The filesystem identity recorded for a listed entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryIdentity {
    pub dev: u64,
    pub ino: u64,
    pub birth: Option<SystemTime>,
}

/// Apparent size of the files below a directory. A partial size is a lower bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirSize {
    pub bytes: u64,
    pub partial: bool,
}

/// One child of a listed directory.
///
/// `raw_name` is the name exactly as the filesystem returned it. It is unique within
/// its listing, so it remaps rows across refreshes and is the only name that may build
/// a path. `name` is its lossy UTF-8 form for display, sorting, and
/// filtering; two different raw names can share it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub raw_name: OsString,
    pub name: String,
    pub kind: EntryKind,
    pub hidden: bool,
    /// `None` until the metadata pass for this listing completes.
    pub metadata: Option<Metadata>,
    /// Recorded by this listing's metadata pass. For symlinks, identifies the link.
    pub identity: Option<EntryIdentity>,
    /// Filled by the optional recursive directory size pass.
    pub dir_size: Option<DirSize>,
}

impl Entry {
    /// An entry whose name is valid UTF-8.
    pub fn new(name: impl Into<String>, kind: EntryKind) -> Self {
        let name = name.into();
        Self::with_names(OsString::from(&name), name, kind)
    }

    /// An entry named exactly as the filesystem returned it.
    pub fn from_raw(raw_name: OsString, kind: EntryKind) -> Self {
        let name = raw_name.to_string_lossy().into_owned();
        Self::with_names(raw_name, name, kind)
    }

    fn with_names(raw_name: OsString, name: String, kind: EntryKind) -> Self {
        let hidden = name.starts_with('.');
        Self {
            raw_name,
            name,
            kind,
            hidden,
            metadata: None,
            identity: None,
            dir_size: None,
        }
    }

    pub fn with_metadata(mut self, metadata: Metadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Fills missing metadata in `next` from same-named entries of `previous`, so a
    /// refresh keeps showing sizes and dates until the new metadata pass lands.
    pub fn carry_metadata(previous: &[Entry], next: &mut [Entry]) {
        let by_name: HashMap<&OsStr, Metadata> = previous
            .iter()
            .filter_map(|entry| Some((entry.raw_name.as_os_str(), entry.metadata?)))
            .collect();
        for entry in next.iter_mut().filter(|entry| entry.metadata.is_none()) {
            entry.metadata = by_name.get(entry.raw_name.as_os_str()).copied();
        }
    }

    /// Carry sizes only after the new metadata pass has verified the directory identity.
    pub fn carry_dir_sizes(previous: &[Entry], next: &mut [Entry]) {
        let by_name: HashMap<_, _> = previous
            .iter()
            .filter(|entry| entry.kind == EntryKind::Directory)
            .filter_map(|entry| {
                Some((
                    entry.raw_name.as_os_str(),
                    (entry.identity?, entry.dir_size?),
                ))
            })
            .collect();
        for entry in next {
            if entry.kind == EntryKind::Directory && entry.dir_size.is_none() {
                entry.dir_size =
                    by_name
                        .get(entry.raw_name.as_os_str())
                        .and_then(|&(identity, size)| {
                            (entry.identity == Some(identity)).then_some(size)
                        });
            }
        }
    }

    /// The text after the last dot of a file name, as written; folders have none.
    pub fn extension(&self) -> Option<&str> {
        if self.kind.is_navigable() {
            return None;
        }
        let (stem, extension) = self.name.rsplit_once('.')?;
        (!stem.is_empty() && !extension.is_empty()).then_some(extension)
    }

    /// Byte range of `name` to preselect when renaming: the stem when there is an
    /// extension, so typing keeps it, and the whole name otherwise.
    pub fn rename_selection(&self) -> Range<usize> {
        match self.extension() {
            Some(extension) => 0..self.name.len() - extension.len() - 1,
            None => 0..self.name.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_selection_keeps_the_extension_of_files_only() {
        let file = |name| Entry::new(name, EntryKind::File);
        assert_eq!(file("notes.txt").rename_selection(), 0..5);
        assert_eq!(file("archive.tar.gz").rename_selection(), 0..11);
        assert_eq!(file("Makefile").rename_selection(), 0..8);
        assert_eq!(file(".bashrc").rename_selection(), 0..7);
        assert_eq!(file("trailing.").rename_selection(), 0..9);
        assert_eq!(file("räksmörgås.md").rename_selection(), 0..13);
        let folder = Entry::new("photos.2024", EntryKind::Directory);
        assert_eq!(folder.rename_selection(), 0..11);
    }

    #[test]
    fn carry_metadata_fills_by_name_only() {
        let metadata = Metadata {
            size: 7,
            modified: None,
        };
        let previous = vec![Entry::new("kept", EntryKind::File).with_metadata(metadata)];
        let mut next = vec![
            Entry::new("kept", EntryKind::File),
            Entry::new("new", EntryKind::File),
        ];
        Entry::carry_metadata(&previous, &mut next);
        assert_eq!(next[0].metadata, Some(metadata));
        assert_eq!(next[1].metadata, None);
    }

    #[test]
    fn carry_dir_sizes_requires_the_same_raw_name_and_a_real_directory() {
        let mut old = Entry::new("dir", EntryKind::Directory);
        old.dir_size = Some(DirSize {
            bytes: 42,
            partial: true,
        });
        let id = EntryIdentity {
            dev: 2,
            ino: 1,
            birth: None,
        };
        old.identity = Some(id);
        let mut replaced = Entry::new("replaced", EntryKind::Directory);
        replaced.identity = Some(id);
        replaced.dir_size = old.dir_size;
        let mut next = [
            Entry::new("dir", EntryKind::Directory),
            Entry::new("replaced", EntryKind::SymlinkToDirectory),
            Entry::new("new", EntryKind::Directory),
        ];
        let size = old.dir_size;
        next[0].identity = Some(id);
        next[1].identity = Some(id);
        let mut replacement = [Entry::new("dir", EntryKind::Directory)];
        replacement[0].identity = Some(EntryIdentity { ino: 2, ..id });
        Entry::carry_dir_sizes(std::slice::from_ref(&old), &mut replacement);
        assert_eq!(replacement[0].dir_size, None);
        Entry::carry_dir_sizes(&[old, replaced], &mut next);
        assert_eq!(next.map(|entry| entry.dir_size), [size, None, None]);
    }

    #[test]
    fn extension_ignores_dotfiles_and_folders() {
        assert_eq!(
            Entry::new("a.tar.gz", EntryKind::File).extension(),
            Some("gz")
        );
        assert_eq!(Entry::new(".bashrc", EntryKind::File).extension(), None);
        assert_eq!(Entry::new("v1.2", EntryKind::Directory).extension(), None);
        assert!(Entry::new(".git", EntryKind::Directory).hidden);
    }
}
