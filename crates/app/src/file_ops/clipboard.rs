pub(crate) use file_explorer_core::clipboard_formats::ClipboardMode;
use file_explorer_core::{ItemOutcome, ItemReport, TransferKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CutGeneration(u64);

pub(super) struct CutUpdate {
    pub expected: u64,
    pub generation: u64,
    pub remaining: Option<Arc<Vec<PathBuf>>>,
}

#[derive(Default)]
pub(crate) struct FileClipboard {
    contents: Option<(ClipboardMode, Arc<Vec<PathBuf>>)>,
    generation: u64,
    pending_cut: Option<CutGeneration>,
}

impl FileClipboard {
    pub(super) fn capture(&mut self, mode: ClipboardMode, paths: Arc<Vec<PathBuf>>) -> u64 {
        self.generation += 1;
        self.contents = Some((mode, paths));
        self.pending_cut = None;
        self.generation
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn lose_selection(&mut self, generation: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        self.pending_cut = None;
        self.contents.take().is_some()
    }

    pub(super) fn has_contents(&self) -> bool {
        self.contents.is_some()
    }

    pub(crate) fn is_cut(&self, path: &Path) -> bool {
        matches!(&self.contents, Some((ClipboardMode::Cut, paths)) if paths.iter().any(|entry| entry == path))
    }

    pub(super) fn begin_paste(
        &mut self,
    ) -> Option<(TransferKind, Vec<PathBuf>, Option<CutGeneration>)> {
        let (mode, paths) = self.contents.as_ref()?;
        match mode {
            ClipboardMode::Copy => Some((TransferKind::Copy, paths.as_ref().clone(), None)),
            ClipboardMode::Cut if self.pending_cut.is_none() => {
                let cut = CutGeneration(self.generation);
                self.pending_cut = Some(cut);
                Some((TransferKind::Move, paths.as_ref().clone(), Some(cut)))
            }
            ClipboardMode::Cut => None,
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
        let Some((ClipboardMode::Cut, paths)) = &mut self.contents else {
            return None;
        };
        let moved: HashSet<_> = reports
            .iter()
            .filter(|report| matches!(report.outcome, ItemOutcome::Completed { .. }))
            .map(|report| report.source.as_path())
            .collect();
        Arc::make_mut(paths).retain(|path| !moved.contains(path.as_path()));
        let remaining = (!paths.is_empty()).then(|| paths.clone());
        if remaining.is_none() {
            self.contents = None;
        }
        self.generation += 1;
        Some(CutUpdate {
            expected: cut.0,
            generation: self.generation,
            remaining,
        })
    }
}
