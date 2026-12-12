use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferKind {
    Copy,
    Move,
    Duplicate,
    Trash,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferRequest {
    pub id: u64,
    pub kind: TransferKind,
    pub sources: Vec<PathBuf>,
    /// Target folder for Copy and Move. Duplicate uses each source's parent.
    pub destination: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictChoice {
    Skip,
    KeepBoth,
    Replace,
    Merge,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConflictResolution {
    pub choice: ConflictChoice,
    pub apply_to_remaining: bool,
}

impl From<ConflictChoice> for ConflictResolution {
    fn from(choice: ConflictChoice) -> Self {
        Self {
            choice,
            apply_to_remaining: false,
        }
    }
}

/// Remembers a job-wide conflict choice. Duplicate starts with Keep Both.
#[derive(Debug)]
pub struct ConflictPolicy {
    common: Option<ConflictChoice>,
    merge: bool,
    replace: bool,
}

impl ConflictPolicy {
    pub fn new(kind: TransferKind) -> Self {
        Self {
            common: (kind == TransferKind::Duplicate).then_some(ConflictChoice::KeepBoth),
            merge: false,
            replace: false,
        }
    }

    /// A remembered merge does not answer a file collision, or vice versa.
    pub fn choose_for(
        &mut self,
        extra: Option<ConflictChoice>,
        prompt: impl FnOnce() -> ConflictResolution,
    ) -> ConflictChoice {
        let offered = |choice| {
            matches!(choice, ConflictChoice::Skip | ConflictChoice::KeepBoth)
                || Some(choice) == extra
        };
        if let Some(choice) = self.common {
            return choice;
        }
        if let Some(choice) = extra
            && ((choice == ConflictChoice::Merge && self.merge)
                || (choice == ConflictChoice::Replace && self.replace))
        {
            return choice;
        }
        let resolution = prompt();
        if !offered(resolution.choice) {
            return ConflictChoice::Skip;
        }
        if resolution.apply_to_remaining {
            match resolution.choice {
                ConflictChoice::Merge => self.merge = true,
                ConflictChoice::Replace => self.replace = true,
                choice => self.common = Some(choice),
            }
        }
        resolution.choice
    }

    pub fn choose(&mut self, prompt: impl FnOnce() -> ConflictResolution) -> ConflictChoice {
        self.choose_for(None, prompt)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemOutcome {
    PartialMerge {
        message: String,
    },
    Completed {
        dest: Option<PathBuf>,
    },
    Skipped,
    CopiedSourceRetained {
        source: PathBuf,
        dest: PathBuf,
        reason: String,
    },
    Cancelled,
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemReport {
    /// Descendant folders changed by a merge, even if a later child failed.
    pub changed_directories: Vec<PathBuf>,
    pub source: PathBuf,
    pub outcome: ItemOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferProgress {
    pub job_id: u64,
    pub kind: TransferKind,
    pub current_item: Option<PathBuf>,
    /// Number of items with a terminal outcome, including skips and cancellations.
    pub completed_items: usize,
    pub total_items: usize,
    pub bytes_copied: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferSummary {
    pub partial_merges: usize,
    pub completed: usize,
    pub skipped: usize,
    pub copied_source_retained: usize,
    pub cancelled: usize,
    pub failed: usize,
}

impl TransferSummary {
    pub fn from_reports(reports: &[ItemReport]) -> Self {
        let mut summary = Self::default();
        for report in reports {
            match report.outcome {
                ItemOutcome::Completed { .. } => summary.completed += 1,
                ItemOutcome::Skipped => summary.skipped += 1,
                ItemOutcome::PartialMerge { .. } => summary.partial_merges += 1,
                ItemOutcome::CopiedSourceRetained { .. } => summary.copied_source_retained += 1,
                ItemOutcome::Cancelled => summary.cancelled += 1,
                ItemOutcome::Failed { .. } => summary.failed += 1,
            }
        }
        summary
    }
}

/// Builds the sibling filename for a Keep Both attempt. Numbering starts at 2.
pub fn keep_both_name(name: &OsStr, is_directory: bool, index: usize) -> OsString {
    let path = Path::new(name);
    let mut sibling = if is_directory {
        name.to_owned()
    } else {
        path.file_stem().unwrap_or(name).to_owned()
    };
    sibling.push(format!(" ({index})"));
    if let Some(extension) = path.extension().filter(|_| !is_directory) {
        sibling.push(".");
        sibling.push(extension);
    }
    sibling
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_both_preserves_the_final_extension_and_directory_names() {
        for (original, is_directory, expected) in [
            ("file.txt", false, "file (2).txt"),
            ("report.tar.gz", false, "report.tar (2).gz"),
            ("dir", true, "dir (2)"),
            ("dir.with.dots", true, "dir.with.dots (2)"),
            (".env", false, ".env (2)"),
            ("name.", false, "name (2)."),
        ] {
            assert_eq!(
                keep_both_name(OsStr::new(original), is_directory, 2),
                expected
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn keep_both_preserves_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let sibling = keep_both_name(OsStr::from_bytes(b"file-\xff.txt"), false, 3);
        assert_eq!(sibling.as_bytes(), b"file-\xff (3).txt");
    }

    #[test]
    fn conflict_policy_remembers_only_choices_applied_to_the_job() {
        use ConflictChoice::{KeepBoth, Skip};
        let mut policy = ConflictPolicy::new(TransferKind::Copy);
        assert_eq!(policy.choose(|| Skip.into()), Skip);
        assert_eq!(
            policy.choose(|| ConflictResolution {
                choice: KeepBoth,
                apply_to_remaining: true,
            }),
            KeepBoth
        );
        assert_eq!(
            policy.choose(|| panic!("job choice is already set")),
            KeepBoth
        );
        assert_eq!(
            ConflictPolicy::new(TransferKind::Duplicate)
                .choose(|| panic!("duplicate never prompts")),
            KeepBoth
        );
    }

    #[test]
    fn an_unoffered_answer_cannot_authorize_later_replacements() {
        use ConflictChoice::{Merge, Replace, Skip};
        let all = |choice| ConflictResolution {
            choice,
            apply_to_remaining: true,
        };
        let mut policy = ConflictPolicy::new(TransferKind::Move);
        assert_eq!(policy.choose_for(Some(Merge), || all(Replace)), Skip);
        assert_eq!(policy.choose_for(Some(Replace), || Skip.into()), Skip);
        assert_eq!(policy.choose_for(Some(Merge), || all(Merge)), Merge);
        let mut both = ConflictPolicy::new(TransferKind::Move);
        for choice in [Merge, Replace] {
            assert_eq!(both.choose_for(Some(choice), || all(choice)), choice);
        }
        for choice in [Merge, Replace] {
            assert_eq!(
                both.choose_for(Some(choice), || panic!("forgot {choice:?}")),
                choice
            );
        }
        assert_eq!(policy.choose_for(None, || all(Replace)), Skip);
        assert_eq!(policy.choose_for(Some(Replace), || Skip.into()), Skip);
        assert_eq!(
            policy.choose_for(Some(Merge), || panic!("merge was remembered")),
            Merge
        );
    }

    #[test]
    fn summary_counts_each_terminal_outcome_separately() {
        let source = PathBuf::from("source");
        let dest = PathBuf::from("destination");
        let reports = [
            ItemOutcome::Completed { dest: None },
            ItemOutcome::Completed {
                dest: Some(dest.clone()),
            },
            ItemOutcome::Skipped,
            ItemOutcome::PartialMerge {
                message: "partial".into(),
            },
            ItemOutcome::CopiedSourceRetained {
                source: source.clone(),
                dest,
                reason: "changed".into(),
            },
            ItemOutcome::Cancelled,
            ItemOutcome::Failed {
                message: "missing".into(),
            },
        ]
        .map(|outcome| ItemReport {
            changed_directories: Vec::new(),
            source: source.clone(),
            outcome,
        });
        assert_eq!(
            TransferSummary::from_reports(&reports),
            TransferSummary {
                completed: 2,
                partial_merges: 1,
                skipped: 1,
                copied_source_retained: 1,
                cancelled: 1,
                failed: 1
            }
        );
        assert_eq!(
            TransferSummary::from_reports(&[]),
            TransferSummary::default()
        );
    }
}
