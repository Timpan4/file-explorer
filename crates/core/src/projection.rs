use crate::file_type::{TypeLabel, type_label};
use crate::{Entry, EntryKind, fuzzy::fold, natural_cmp};
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SortField {
    #[default]
    Name,
    Type,
    Modified,
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

impl SortDirection {
    pub fn toggled(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SortSpec {
    pub field: SortField,
    pub direction: SortDirection,
}

impl SortSpec {
    /// Clicking the active column flips direction; another column starts ascending.
    pub fn clicked(self, field: SortField) -> Self {
        if self.field == field {
            Self {
                field,
                direction: self.direction.toggled(),
            }
        } else {
            Self {
                field,
                direction: SortDirection::Ascending,
            }
        }
    }
}

/// Everything besides the entries that decides which rows show and in what order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub filter: String,
    pub show_hidden: bool,
    pub sort: SortSpec,
    pub show_folder_sizes: bool,
}

impl View {
    pub fn project(&self, entries: &[Entry]) -> Vec<u32> {
        project_rows(
            entries,
            &self.filter,
            self.show_hidden,
            self.sort,
            self.show_folder_sizes,
        )
    }

    /// Whether metadata (size, modified time) can change the row order.
    pub fn orders_by_metadata(&self) -> bool {
        matches!(self.sort.field, SortField::Size | SortField::Modified)
    }
}

/// Computes the visible rows: indices into `entries`, filtered and sorted.
///
/// Folders always group first regardless of direction. The filter matches names
/// by case-insensitive substring or fuzzy subsequence without changing their order.
pub fn project(entries: &[Entry], filter: &str, show_hidden: bool, sort: SortSpec) -> Vec<u32> {
    project_rows(entries, filter, show_hidden, sort, false)
}

fn project_rows(
    entries: &[Entry],
    filter: &str,
    show_hidden: bool,
    sort: SortSpec,
    show_folder_sizes: bool,
) -> Vec<u32> {
    let needle = filter.trim().to_lowercase();
    // Filtering needs a yes/no subsequence check. Computing the optimal
    // alignment for every filename is only useful for ranked search.
    let pattern: Vec<char> = needle
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(fold)
        .collect();
    let mut rows: Vec<u32> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| show_hidden || !entry.hidden)
        .filter(|(_, entry)| pattern.is_empty() || matches_name(&entry.name, &needle, &pattern))
        .map(|(index, _)| index as u32)
        .collect();

    // Labels are looked up once per entry, not once per comparison.
    let type_labels: Vec<TypeLabel<'_>> = if sort.field == SortField::Type {
        entries
            .iter()
            .map(|entry| type_label(entry.kind, &entry.name))
            .collect()
    } else {
        Vec::new()
    };
    rows.sort_by(|&left, &right| {
        let (left, right) = (left as usize, right as usize);
        let by_type = || type_labels[left].cmp(&type_labels[right]);
        compare(
            &entries[left],
            &entries[right],
            sort,
            show_folder_sizes,
            by_type,
        )
    });
    rows
}

fn matches_name(name: &str, needle: &str, pattern: &[char]) -> bool {
    if name.is_ascii() {
        let mut bytes = name.bytes();
        return pattern
            .iter()
            .all(|&want| bytes.any(|b| char::from(b.to_ascii_lowercase()) == want));
    }
    // Full Unicode lowercasing can expand one character into several or
    // depend on its neighbours. Keep the original substring semantics.
    let mut chars = name.chars().map(fold);
    pattern.iter().all(|&want| chars.any(|c| c == want)) || name.to_lowercase().contains(needle)
}

fn compare(
    left: &Entry,
    right: &Entry,
    sort: SortSpec,
    show_folder_sizes: bool,
    by_type: impl FnOnce() -> Ordering,
) -> Ordering {
    let folders_first = right.kind.is_navigable().cmp(&left.kind.is_navigable());
    if folders_first != Ordering::Equal {
        return folders_first;
    }

    let by_field = match sort.field {
        SortField::Name => Ordering::Equal,
        SortField::Type => by_type(),
        SortField::Modified => modified(left).cmp(&modified(right)),
        SortField::Size => size(left, show_folder_sizes).cmp(&size(right, show_folder_sizes)),
    };
    // Different raw names can share a display name; order those deterministically.
    let ordering = by_field
        .then_with(|| natural_cmp(&left.name, &right.name))
        .then_with(|| left.raw_name.cmp(&right.raw_name));

    match sort.direction {
        SortDirection::Ascending => ordering,
        SortDirection::Descending => ordering.reverse(),
    }
}

fn modified(entry: &Entry) -> Option<std::time::SystemTime> {
    entry.metadata.and_then(|metadata| metadata.modified)
}

fn size(entry: &Entry, show_folder_sizes: bool) -> Option<u64> {
    match entry.kind {
        // An unmeasured folder has no size, which sorts apart from a measured 0 B.
        EntryKind::Directory if show_folder_sizes => entry.dir_size.map(|size| size.bytes),
        EntryKind::Directory | EntryKind::SymlinkToDirectory => None,
        _ => entry.metadata.map(|metadata| metadata.size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DirSize, EntryKind, Metadata};

    fn names(entries: &[Entry], rows: &[u32]) -> Vec<String> {
        rows.iter()
            .map(|&row| entries[row as usize].name.clone())
            .collect()
    }

    fn file(name: &str, size: u64) -> Entry {
        Entry::new(name, EntryKind::File).with_metadata(Metadata {
            size,
            modified: None,
        })
    }

    #[test]
    fn fast_filter_agrees_with_substring_and_ranked_membership() {
        for name in [
            "file 10",
            "İstanbul",
            "Årsrapport",
            "Straße",
            "ΚΟΣ",
            "data.tar.gz",
            "Σίσυφος",
            "ß",
            "🗂 report",
        ] {
            for query in [
                " ", "fr", "fl 1", "f  1", "I", "İ", "ς", "Σ", "År", "ss", "ße", "ΣΣ", "d.g",
                "🗂rep", "tar.gz", "xy",
            ] {
                let needle = query.trim().to_lowercase();
                let expected = name.to_lowercase().contains(&needle)
                    || crate::fuzzy_score(&needle, name).is_some();
                let actual =
                    !project(&[file(name, 0)], query, false, SortSpec::default()).is_empty();
                assert_eq!(actual, expected, "{query:?} in {name:?}");
            }
        }
    }

    #[test]
    fn folders_group_first_in_both_directions() {
        let entries = vec![
            file("b.txt", 1),
            Entry::new("Zoo", EntryKind::Directory),
            file("a.txt", 2),
            Entry::new("link", EntryKind::SymlinkToDirectory),
        ];
        let ascending = project(&entries, "", false, SortSpec::default());
        assert_eq!(
            names(&entries, &ascending),
            ["link", "Zoo", "a.txt", "b.txt"]
        );

        let descending = SortSpec::default().clicked(SortField::Name);
        let rows = project(&entries, "", false, descending);
        assert_eq!(names(&entries, &rows), ["Zoo", "link", "b.txt", "a.txt"]);
    }

    #[test]
    fn filter_matches_name_case_insensitively_and_hides_dotfiles() {
        let entries = vec![
            file("Report.PDF", 1),
            file(".hidden-report", 1),
            file("notes", 1),
        ];
        let rows = project(&entries, " report ", false, SortSpec::default());
        assert_eq!(names(&entries, &rows), ["Report.PDF"]);

        let rows = project(&entries, "report", true, SortSpec::default());
        assert_eq!(names(&entries, &rows), [".hidden-report", "Report.PDF"]);
    }

    #[test]
    fn fuzzy_filter_preserves_folders_first_and_the_active_sort() {
        let entries = [
            file("fexp.txt", 1),
            file("file-explorer", 9),
            Entry::new("FileExports", EntryKind::Directory),
            file("explorer-file", 10),
        ];
        let sort = SortSpec {
            field: SortField::Size,
            direction: SortDirection::Descending,
        };
        let rows = project(&entries, " FeXp ", false, sort);
        assert_eq!(
            names(&entries, &rows),
            ["FileExports", "file-explorer", "fexp.txt"]
        );

        let rows = project(&entries, "  ", false, sort);
        assert_eq!(
            names(&entries, &rows),
            ["FileExports", "explorer-file", "file-explorer", "fexp.txt"]
        );
    }

    #[test]
    fn size_sort_breaks_ties_by_name() {
        let entries = vec![file("b", 5), file("a", 5), file("c", 1)];
        let sort = SortSpec {
            field: SortField::Size,
            direction: SortDirection::Ascending,
        };
        let rows = project(&entries, "", false, sort);
        assert_eq!(names(&entries, &rows), ["c", "a", "b"]);
    }

    #[test]
    fn size_sort_uses_recursive_sizes_inside_the_folder_group() {
        let folder = |name, bytes| {
            let mut entry = Entry::new(name, EntryKind::Directory);
            entry.dir_size = Some(DirSize {
                bytes,
                partial: true,
            });
            entry
        };
        let entries = [
            folder("a-large", 9),
            folder("z-small", 1),
            folder("y-empty", 0),
            Entry::new("unknown", EntryKind::Directory),
            Entry::new("link", EntryKind::SymlinkToDirectory).with_metadata(Metadata {
                size: 15,
                modified: None,
            }),
            file("tiny-file", 0),
        ];
        let mut view = View {
            sort: SortSpec::default().clicked(SortField::Size),
            show_folder_sizes: true,
            ..View::default()
        };
        assert_eq!(
            names(&entries, &view.project(&entries)),
            [
                "link",
                "unknown",
                "y-empty",
                "z-small",
                "a-large",
                "tiny-file"
            ]
        );
        view.sort.direction = SortDirection::Descending;
        assert_eq!(
            names(&entries, &view.project(&entries)),
            [
                "a-large",
                "z-small",
                "y-empty",
                "unknown",
                "link",
                "tiny-file"
            ]
        );
        view.show_folder_sizes = false;
        assert_eq!(
            names(&entries, &view.project(&entries)),
            [
                "z-small",
                "y-empty",
                "unknown",
                "link",
                "a-large",
                "tiny-file"
            ]
        );
    }

    #[test]
    fn type_sort_follows_descriptive_labels() {
        let entries = vec![
            file("b.TXT", 1),
            file("run.sh", 1),
            file("Makefile", 1),
            file("a.md", 1),
            file("logo.png", 1),
            file("c.txt", 1),
            file("setup.bash", 1),
            file("model.foo", 1),
            file("notes", 1),
            Entry::new("src", EntryKind::Directory),
        ];
        let sort = SortSpec {
            field: SortField::Type,
            direction: SortDirection::Ascending,
        };
        let rows = project(&entries, "", false, sort);
        // Folder, Bash script, File, FOO file, Makefile, Markdown, Plain text x2,
        // PNG image, Shell script.
        assert_eq!(
            names(&entries, &rows),
            [
                "src",
                "setup.bash",
                "notes",
                "model.foo",
                "Makefile",
                "a.md",
                "b.TXT",
                "c.txt",
                "logo.png",
                "run.sh",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn names_that_display_alike_sort_by_raw_name() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        let invalid = Entry::from_raw(OsString::from_vec(b"bad\xff".to_vec()), EntryKind::File);
        let replacement = Entry::new("bad\u{FFFD}", EntryKind::File);
        // "\xff" sorts after the UTF-8 lead byte of U+FFFD ("\xef").
        for entries in [
            vec![invalid.clone(), replacement.clone()],
            vec![replacement.clone(), invalid.clone()],
        ] {
            let rows = project(&entries, "", false, SortSpec::default());
            let raw: Vec<_> = rows.iter().map(|&row| &entries[row as usize]).collect();
            assert_eq!(raw, [&replacement, &invalid]);
        }
    }

    #[test]
    fn clicking_active_column_toggles_direction() {
        let spec = SortSpec::default();
        assert_eq!(
            spec.clicked(SortField::Name).direction,
            SortDirection::Descending
        );
        let by_size = spec.clicked(SortField::Size);
        assert_eq!(by_size.field, SortField::Size);
        assert_eq!(by_size.direction, SortDirection::Ascending);
    }
}
