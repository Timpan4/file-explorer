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

/// One child of a listed directory. `name` is unique within its listing, so it is the
/// entry's identity across refreshes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub hidden: bool,
    /// `None` until the metadata pass for this listing completes.
    pub metadata: Option<Metadata>,
}

impl Entry {
    pub fn new(name: impl Into<String>, kind: EntryKind) -> Self {
        let name = name.into();
        let hidden = name.starts_with('.');
        Self {
            name,
            kind,
            hidden,
            metadata: None,
        }
    }

    pub fn with_metadata(mut self, metadata: Metadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Fills missing metadata in `next` from same-named entries of `previous`, so a
    /// refresh keeps showing sizes and dates until the new metadata pass lands.
    pub fn carry_metadata(previous: &[Entry], next: &mut [Entry]) {
        let by_name: std::collections::HashMap<&str, Metadata> = previous
            .iter()
            .filter_map(|entry| Some((entry.name.as_str(), entry.metadata?)))
            .collect();
        for entry in next.iter_mut().filter(|entry| entry.metadata.is_none()) {
            entry.metadata = by_name.get(entry.name.as_str()).copied();
        }
    }

    /// Lower-cased extension used for the "Type" column and type sorting.
    pub fn extension(&self) -> Option<&str> {
        if self.kind.is_navigable() {
            return None;
        }
        let (stem, extension) = self.name.rsplit_once('.')?;
        (!stem.is_empty() && !extension.is_empty()).then_some(extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
