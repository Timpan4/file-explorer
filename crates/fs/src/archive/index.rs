use super::check_cancel;
use crate::{CancelFlag, FsError};
use file_explorer_core::{Entry, EntryKind, Metadata};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::{Component, Path};

pub(super) struct Index {
    nodes: Vec<Node>,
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
    pub(super) fn new() -> Self {
        Self {
            nodes: vec![Node::default()],
        }
    }

    pub(super) fn add(
        &mut self,
        path: &[u8],
        separators: Separators,
        kind: EntryKind,
        metadata: Metadata,
        archive: &Path,
    ) {
        if !safe_member_path(path, archive) {
            return;
        }

        let mut parent = 0;
        for part in member_parts(path, separators) {
            let next = self.nodes.len();
            let child = self.nodes[parent]
                .children
                .entry(os_name(part))
                .or_insert(next);
            parent = *child;
            if parent == next {
                self.nodes.push(Node::default());
            }
        }
        if parent != 0 {
            self.nodes[parent].member = Some((kind, metadata));
        }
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

pub(super) fn safe_member_path(path: &[u8], archive: &Path) -> bool {
    let safe = !path.starts_with(b"/")
        && !path.starts_with(b"\\")
        && !path.contains(&0)
        && member_parts(path, Separators::SlashOrBackslash).all(|part| {
            part != b".." && !(part.get(1) == Some(&b':') && part[0].is_ascii_alphabetic())
        });
    if !safe {
        let _ = writeln!(
            io::stderr().lock(),
            "Skipping unsafe member {:?} in {}",
            String::from_utf8_lossy(path),
            archive.display()
        );
    }
    safe
}

/// How member names split into folders. ZIP tools on Windows sometimes write `\`,
/// while a TAR name may hold a literal backslash, which is valid in a Unix name.
/// Safety checks split on both, so neither form can climb out of the archive.
#[derive(Clone, Copy)]
pub(super) enum Separators {
    Slash,
    SlashOrBackslash,
}

fn member_parts(path: &[u8], separators: Separators) -> impl Iterator<Item = &[u8]> {
    path.split(move |&byte| {
        byte == b'/' || matches!(separators, Separators::SlashOrBackslash) && byte == b'\\'
    })
    .filter(|&part| !part.is_empty() && part != b".")
}

#[cfg(unix)]
fn os_name(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::OsStr::from_bytes(bytes).to_os_string()
}

#[cfg(not(unix))]
fn os_name(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}
