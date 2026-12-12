pub(crate) use file_explorer_core::clipboard_formats::ClipboardMode;
use file_explorer_core::{ItemOutcome, ItemReport, TransferKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CutGeneration(u64);

impl CutGeneration {
    pub(super) fn get(self) -> u64 {
        self.0
    }
}

pub(super) struct CutUpdate {
    pub generation: u64,
    pub remaining: Option<Arc<Vec<PathBuf>>>,
}

enum Contents {
    Copy(Arc<Vec<PathBuf>>),
    Cut {
        paths: Arc<Vec<PathBuf>>,
        // Keep paste order while making each visible row a single lookup.
        markers: HashSet<PathBuf>,
    },
}

#[derive(Default)]
pub(crate) struct FileClipboard {
    contents: Option<Contents>,
    generation: Arc<AtomicU64>,
    pending_cut: Option<CutGeneration>,
}

impl FileClipboard {
    pub(super) fn capture(&mut self, mode: ClipboardMode, paths: Arc<Vec<PathBuf>>) -> u64 {
        self.generation.fetch_add(1, Ordering::Release);
        self.contents = Some(match mode {
            ClipboardMode::Copy => Contents::Copy(paths),
            ClipboardMode::Cut => Contents::Cut {
                markers: paths.iter().cloned().collect(),
                paths,
            },
        });
        self.pending_cut = None;
        self.generation()
    }

    pub(super) fn guard(&self, cut: CutGeneration) -> impl FnOnce() -> bool + Send + use<> {
        let generation = self.generation.clone();
        move || generation.load(Ordering::Acquire) == cut.get()
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(super) fn lose_selection(&mut self, generation: u64) -> bool {
        if self.generation() != generation {
            return false;
        }
        self.pending_cut = None;
        self.contents.take().is_some()
    }

    pub(super) fn has_contents(&self) -> bool {
        self.contents.is_some()
    }

    pub(crate) fn is_cut(&self, path: &Path) -> bool {
        matches!(&self.contents, Some(Contents::Cut { markers, .. }) if markers.contains(path))
    }

    pub(super) fn claimed(&self, cut: CutGeneration) -> bool {
        self.pending_cut == Some(cut)
    }

    pub(super) fn begin_paste(
        &mut self,
    ) -> Option<(TransferKind, Vec<PathBuf>, Option<CutGeneration>)> {
        match self.contents.as_ref()? {
            Contents::Copy(paths) => Some((TransferKind::Copy, paths.as_ref().clone(), None)),
            Contents::Cut { paths, .. } if self.pending_cut.is_none() => {
                let cut = CutGeneration(self.generation());
                self.pending_cut = Some(cut);
                Some((TransferKind::Move, paths.as_ref().clone(), Some(cut)))
            }
            Contents::Cut { .. } => None,
        }
    }

    pub(super) fn finish_cut(
        &mut self,
        cut: CutGeneration,
        reports: &[ItemReport],
    ) -> Option<CutUpdate> {
        if self.pending_cut != Some(cut) {
            return None;
        }
        self.pending_cut = None;
        let Some(Contents::Cut { paths, markers }) = &mut self.contents else {
            return None;
        };
        for report in reports {
            if matches!(report.outcome, ItemOutcome::Completed { .. }) {
                markers.remove(report.source.as_path());
            }
        }
        Arc::make_mut(paths).retain(|path| markers.contains(path.as_path()));
        let remaining = (!paths.is_empty()).then(|| paths.clone());
        if remaining.is_none() {
            self.contents = None;
        }
        Some(CutUpdate {
            generation: cut.0,
            remaining,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_markers_follow_partial_moves_without_changing_paste_order() {
        let mut clipboard = FileClipboard::default();
        let paths = Arc::new(vec![
            PathBuf::from("z"),
            PathBuf::from("a"),
            PathBuf::from("b"),
        ]);
        let generation = clipboard.capture(ClipboardMode::Cut, paths.clone());
        assert!(paths.iter().all(|p| clipboard.is_cut(p)));
        let (kind, sources, cut) = clipboard.begin_paste().unwrap();
        assert_eq!(kind, TransferKind::Move);
        assert_eq!(sources, *paths);
        let reports = [
            ItemReport {
                changed_directories: Vec::new(),
                source: paths[1].clone(),
                outcome: ItemOutcome::Completed { dest: None },
            },
            ItemReport {
                changed_directories: Vec::new(),
                source: paths[2].clone(),
                outcome: ItemOutcome::Skipped,
            },
        ];
        let remaining = clipboard
            .finish_cut(cut.unwrap(), &reports)
            .unwrap()
            .remaining
            .unwrap();
        assert_eq!(*remaining, [paths[0].clone(), paths[2].clone()]);
        assert!(!clipboard.is_cut(&paths[1]));
        assert!(remaining.iter().all(|p| clipboard.is_cut(p)));
        let (_, retry, cut) = clipboard.begin_paste().unwrap();
        assert_eq!(retry, *remaining);

        clipboard.capture(ClipboardMode::Copy, paths.clone());
        assert!(!clipboard.lose_selection(generation));
        assert!(clipboard.finish_cut(cut.unwrap(), &reports).is_none());
        assert!(paths.iter().all(|p| !clipboard.is_cut(p)));
        assert_eq!(clipboard.begin_paste().unwrap().1, *paths);
    }
}
