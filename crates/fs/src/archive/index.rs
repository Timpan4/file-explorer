use super::check_cancel;
use crate::{CancelFlag, FsError};
use file_explorer_core::{Entry, EntryKind, Metadata};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::path::{Component, Path};

// TAR long names and ZIP names can each be large, so the entry bound alone does
// not bound an index's memory. New names count against this budget.
pub(super) const NAME_BYTES_LIMIT: usize = 64 * 1024 * 1024;

pub(super) struct Index {
    nodes: Vec<Node>,
    members: usize,
    entry_limit: usize,
    name_bytes: usize,
    name_bytes_limit: usize,
}

#[derive(Default)]
struct Node {
    children: HashMap<OsString, usize>,
    member: Option<(EntryKind, Metadata)>,
}

impl Node {
    fn kind(&self) -> EntryKind {
        self.member.map_or(EntryKind::Directory, |(kind, _)| kind)
    }
}

impl Index {
    pub(super) fn new(entry_limit: usize) -> Self {
        Self {
            nodes: vec![Node::default()],
            members: 0,
            entry_limit,
            name_bytes: 0,
            name_bytes_limit: NAME_BYTES_LIMIT,
        }
    }

    #[cfg(test)]
    pub(super) fn with_name_bytes_limit(mut self, limit: usize) -> Self {
        self.name_bytes_limit = limit;
        self
    }

    pub(super) fn check_entry_count(&self, count: usize) -> io::Result<()> {
        if count > self.entry_limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("entry limit of {} exceeded", self.entry_limit),
            ));
        }
        Ok(())
    }

    pub(super) fn add(
        &mut self,
        path: &[u8],
        separators: Separators,
        kind: EntryKind,
        metadata: Metadata,
        archive: &Path,
    ) -> io::Result<()> {
        self.check_entry_count(self.members + 1)?;
        self.members += 1;
        if !safe_member_path(path, separators)
            || !member_parts(path, separators).all(|part| native_name(part).is_some())
        {
            skip_member(path, archive);
            return Ok(());
        }

        let conflict = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "a member is both a file and a folder",
            )
        };
        let mut parent = 0;
        for name in member_parts(path, separators).filter_map(native_name) {
            // A symlink is a leaf. Never follow children recorded beneath it.
            if self.nodes[parent].kind() == EntryKind::Symlink {
                return Ok(());
            }
            if self.nodes[parent].kind() != EntryKind::Directory {
                return Err(conflict());
            }
            let next = self.nodes.len();
            if let Some(&child) = self.nodes[parent].children.get(name) {
                parent = child;
            } else {
                // Include implicit directories in the bound and exclude the virtual root.
                self.check_entry_count(next)?;
                let name_bytes = self.name_bytes + name.len();
                if name_bytes > self.name_bytes_limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("name byte limit of {} exceeded", self.name_bytes_limit),
                    ));
                }
                self.name_bytes = name_bytes;
                self.nodes[parent]
                    .children
                    .insert(name.to_os_string(), next);
                self.nodes.push(Node::default());
                parent = next;
            }
        }
        if parent != 0 {
            let node = &mut self.nodes[parent];
            if node.member.is_some() && (kind == EntryKind::File || node.kind() == EntryKind::File)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate archive member",
                ));
            }
            if kind == EntryKind::Symlink {
                node.children.clear();
            }
            if kind != EntryKind::Directory && !node.children.is_empty()
                || node.member.is_some_and(|(previous, _)| {
                    (previous == EntryKind::Directory) != (kind == EntryKind::Directory)
                })
            {
                return Err(conflict());
            }
            node.member = Some((kind, metadata));
        }
        Ok(())
    }

    pub(super) fn folder(&self, path: &Path) -> Option<usize> {
        let mut node = 0;
        for component in path.components() {
            match component {
                Component::CurDir => continue,
                Component::Normal(name) => node = *self.nodes[node].children.get(name)?,
                _ => return None,
            }
            if self.nodes[node].kind() != EntryKind::Directory {
                return None;
            }
        }
        Some(node)
    }

    pub(super) fn list(&self, folder: usize, cancel: &CancelFlag) -> Result<Vec<Entry>, FsError> {
        check_cancel(cancel)?;
        self.nodes[folder]
            .children
            .iter()
            .map(|(name, &id)| {
                check_cancel(cancel)?;
                Ok(Entry::from_raw(name.clone(), self.nodes[id].kind()))
            })
            .collect()
    }

    pub(super) fn metadata(
        &self,
        folder: usize,
        entries: &[Entry],
        cancel: &CancelFlag,
    ) -> Result<Vec<Option<Metadata>>, FsError> {
        check_cancel(cancel)?;
        entries
            .iter()
            .map(|entry| {
                check_cancel(cancel)?;
                Ok(self.nodes[folder]
                    .children
                    .get(&entry.raw_name)
                    .and_then(|&id| self.nodes[id].member.map(|(_, metadata)| metadata)))
            })
            .collect()
    }
}

pub(super) fn safe_member_path(path: &[u8], separators: Separators) -> bool {
    let zip = matches!(separators, Separators::SlashOrBackslash);
    !path.first().is_some_and(|&byte| separators.matches(byte))
        && !path.contains(&0)
        && member_parts(path, separators).all(|part| {
            let drive = zip && part.get(1) == Some(&b':') && part[0].is_ascii_alphabetic();
            part != b".." && !drive
        })
}

pub(super) fn skip_member(path: &[u8], archive: &Path) {
    let _ = writeln!(
        io::stderr().lock(),
        "Skipping unsafe member {:?} in {}",
        String::from_utf8_lossy(path),
        archive.display()
    );
}

/// How member names split into folders. ZIP tools on Windows sometimes write `\`,
/// while a TAR name may hold a literal backslash, which is valid in a Unix name.
#[derive(Clone, Copy)]
pub(super) enum Separators {
    Slash,
    SlashOrBackslash,
}

impl Separators {
    fn matches(self, byte: u8) -> bool {
        byte == b'/' || matches!(self, Self::SlashOrBackslash) && byte == b'\\'
    }
}

fn member_parts(path: &[u8], separators: Separators) -> impl Iterator<Item = &[u8]> {
    path.split(move |&byte| separators.matches(byte))
        .filter(|&part| !part.is_empty() && part != b".")
}

fn native_name(bytes: &[u8]) -> Option<&OsStr> {
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStrExt as _;
        OsStr::from_bytes(bytes)
    };
    #[cfg(not(unix))]
    let name = OsStr::new(std::str::from_utf8(bytes).ok()?);
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(part)), None) if part == name => Some(name),
        _ => None,
    }
}
