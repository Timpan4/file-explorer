use file_explorer_core::{ItemOutcome, ItemReport, TransferKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(crate) enum ClipboardMode {
    Copy,
    Cut,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CutGeneration(u64);

#[derive(Default)]
pub(crate) struct FileClipboard {
    contents: Option<(ClipboardMode, Vec<PathBuf>)>,
    generation: u64,
    pending_cut: Option<CutGeneration>,
}

impl FileClipboard {
    pub(crate) fn capture(&mut self, mode: ClipboardMode, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.generation += 1;
            self.contents = Some((mode, paths));
            self.pending_cut = None;
        }
    }

    pub(crate) fn is_cut(&self, path: &Path) -> bool {
        matches!(&self.contents, Some((ClipboardMode::Cut, paths)) if paths.iter().any(|entry| entry == path))
    }

    pub(super) fn begin_paste(
        &mut self,
    ) -> Option<(TransferKind, Vec<PathBuf>, Option<CutGeneration>)> {
        let (mode, paths) = self.contents.as_ref()?;
        match mode {
            ClipboardMode::Copy => Some((TransferKind::Copy, paths.clone(), None)),
            ClipboardMode::Cut if self.pending_cut.is_none() => {
                let cut = CutGeneration(self.generation);
                self.pending_cut = Some(cut);
                Some((TransferKind::Move, paths.clone(), Some(cut)))
            }
            ClipboardMode::Cut => None,
        }
    }

    pub(super) fn finish_cut(&mut self, cut: CutGeneration, reports: &[ItemReport]) {
        if self.pending_cut != Some(cut) {
            return;
        }
        self.pending_cut = None;
        if let Some((ClipboardMode::Cut, paths)) = &mut self.contents {
            let moved: HashSet<_> = reports
                .iter()
                .filter(|report| matches!(report.outcome, ItemOutcome::Completed { .. }))
                .map(|report| report.source.as_path())
                .collect();
            paths.retain(|path| !moved.contains(path.as_path()));
            if paths.is_empty() {
                self.contents = None;
            }
        }
    }
}
