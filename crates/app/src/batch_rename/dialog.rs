#[cfg(test)]
mod tests;
mod view;

use super::Event;
use crate::pane::{LoadState, Pane};
use file_explorer_core::{
    Entry,
    batch_rename::{self, Case, EntryIdentity, Plan, Row, Rule, Status},
};
use file_explorer_fs::batch_rename::{Error, Listing, Snapshot};
use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

const CASES: [(&str, Case); 4] = [
    ("Keep", Case::Keep),
    ("lower", Case::Lower),
    ("UPPER", Case::Upper),
    ("Title", Case::Title),
];

pub(super) struct Dialog {
    dir: PathBuf,
    sources: Arc<[Entry]>,
    expected: Arc<HashMap<OsString, EntryIdentity>>,
    template: Entity<InputState>,
    find: Entity<InputState>,
    replace: Entity<InputState>,
    counter: Entity<InputState>,
    case: Entity<SelectState<Vec<String>>>,
    case_focus: FocusHandle,
    rule: Rule,
    counter_valid: bool,
    snapshot: Option<Arc<Snapshot>>,
    updated_listing: Option<Arc<Listing>>,
    preview: Preview,
    preview_generation: u64,
    preview_task: Option<Task<()>>,
    recheck_task: Option<Task<()>>,
    recheck_pending: Option<bool>,
    recheck_error: Option<String>,
    scroll: UniformListScrollHandle,
    preview_focus: FocusHandle,
    preview_cursor: usize,
    apply_focus: FocusHandle,
    recheck_focus: FocusHandle,
    cancel_focus: FocusHandle,
    running: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

enum Checked {
    Captured(Snapshot),
    Observed(Listing),
}

#[derive(Default)]
struct Preview {
    rows: Vec<Row>,
    conflicts: usize,
    invalid: usize,
    changed: usize,
}

impl Preview {
    fn new(sources: &[Entry], listing: &Listing, rule: &Rule, counter_valid: bool) -> Self {
        let mut preview = Self {
            rows: batch_rename::preview(sources, &listing.names, rule),
            ..Self::default()
        };
        for row in &mut preview.rows {
            if listing.changed.contains(&row.old) {
                row.status = Status::Invalid("Entry changed since it was listed".into());
            } else if !counter_valid {
                row.status = Status::Invalid("Counter start must be a whole number".into());
                row.new = None;
            }
            match row.status {
                Status::Renamed => preview.changed += 1,
                Status::Conflict(_) => preview.conflicts += 1,
                Status::Invalid(_) => preview.invalid += 1,
                Status::Unchanged => {}
            }
        }
        preview
    }
}

impl EventEmitter<Event> for Dialog {}

impl Dialog {
    pub fn new(
        dir: PathBuf,
        sources: Vec<Entry>,
        rule: Rule,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let template = input(&rule.template, window, cx);
        let find = input(&rule.find, window, cx);
        let replace = input(&rule.replace, window, cx);
        let counter = input(&rule.start.to_string(), window, cx);
        template.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..rule.template.len(), cx);
        });
        let case = cx.new(|cx| {
            let index = CASES
                .iter()
                .position(|&(_, case)| case == rule.case)
                .unwrap_or_default();
            SelectState::new(
                CASES
                    .iter()
                    .map(|(name, _)| name.to_string())
                    .collect::<Vec<_>>(),
                Some(IndexPath::new(index)),
                window,
                cx,
            )
        });
        let case_focus = case.read(cx).focus_handle(cx);
        let mut subscriptions: Vec<_> = [&template, &find, &replace, &counter]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |dialog, _, event, cx| match event {
                    InputEvent::Change => dialog.update_inputs(cx),
                    InputEvent::PressEnter { .. } => dialog.apply(cx),
                    _ => {}
                })
            })
            .collect();
        subscriptions.push(cx.subscribe(&case, |dialog, _, event, cx| {
            if let SelectEvent::Confirm(Some(value)) = event
                && let Some(&(_, case)) = CASES.iter().find(|(name, _)| *name == value)
            {
                dialog.rule.case = case;
                dialog.rule_changed(cx);
            }
        }));
        let watched_dir = dir.clone();
        let mut loading = matches!(pane.read(cx).load_state(), LoadState::Loading { .. });
        subscriptions.push(cx.observe(pane, move |dialog, pane, cx| {
            let pane = pane.read(cx);
            let was_loading = std::mem::replace(
                &mut loading,
                matches!(pane.load_state(), LoadState::Loading { .. }),
            );
            if pane.dir() != watched_dir || pane.is_showing_previous_folder() {
                return;
            }
            if !dialog.has_details() {
                dialog.fill_identities(pane.entries());
                if dialog.has_details() {
                    dialog.recheck(false, cx);
                }
            } else if was_loading && matches!(pane.load_state(), LoadState::Ready { .. }) {
                dialog.recheck(false, cx);
            }
        }));
        let expected = sources
            .iter()
            .filter_map(|entry| {
                entry
                    .identity
                    .map(|identity| (entry.raw_name.clone(), identity))
            })
            .collect();
        let mut dialog = Self {
            dir,
            sources: sources.into(),
            expected: Arc::new(expected),
            template,
            find,
            replace,
            counter,
            case,
            case_focus,
            rule,
            counter_valid: true,
            snapshot: None,
            updated_listing: None,
            preview: Preview::default(),
            preview_generation: 0,
            preview_task: None,
            recheck_task: None,
            recheck_pending: None,
            recheck_error: None,
            scroll: UniformListScrollHandle::new(),
            preview_focus: cx.focus_handle(),
            preview_cursor: 0,
            apply_focus: cx.focus_handle(),
            recheck_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            running: false,
            error: None,
            _subscriptions: subscriptions,
        };
        dialog.recheck(false, cx);
        dialog
    }

    fn has_details(&self) -> bool {
        self.expected.len() == self.sources.len()
    }

    fn fill_identities(&mut self, entries: &[Entry]) {
        let missing: HashSet<_> = self
            .sources
            .iter()
            .map(|entry| entry.raw_name.as_os_str())
            .filter(|&name| !self.expected.contains_key(name))
            .collect();
        let expected = Arc::make_mut(&mut self.expected);
        for entry in entries {
            if let Some(identity) = entry.identity
                && missing.contains(entry.raw_name.as_os_str())
            {
                expected.insert(entry.raw_name.clone(), identity);
            }
        }
    }

    fn update_inputs(&mut self, cx: &mut Context<Self>) {
        self.rule.template = self.template.read(cx).value().to_string();
        self.rule.find = self.find.read(cx).value().to_string();
        self.rule.replace = self.replace.read(cx).value().to_string();
        let counter = self.counter.read(cx).value().parse();
        self.counter_valid = counter.is_ok();
        if let Ok(start) = counter {
            self.rule.start = start;
        }
        self.rule_changed(cx);
    }

    fn rule_changed(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.is_some() && self.updated_listing.is_some() {
            self.error = None;
        }
        self.rebuild_preview(cx);
    }

    fn rebuild_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_generation += 1;
        self.start_preview(cx);
        cx.notify();
    }

    fn start_preview(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        // Keep one worker in flight. Its completion starts only the latest requested preview.
        if self.preview_task.is_some() {
            return;
        }
        let generation = self.preview_generation;
        let listing = self.updated_listing.clone();
        let sources = self.sources.clone();
        let rule = self.rule.clone();
        let counter_valid = self.counter_valid;
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let preview = cx
                .background_spawn(async move {
                    Preview::new(
                        &sources,
                        listing.as_deref().unwrap_or(&snapshot.listing),
                        &rule,
                        counter_valid,
                    )
                })
                .await;
            this.update(cx, |dialog, cx| {
                dialog.preview_task = None;
                if dialog.preview_generation == generation {
                    dialog.preview = preview;
                    cx.notify();
                } else {
                    dialog.start_preview(cx);
                }
            })
            .ok();
        }));
    }

    fn can_recheck(&self) -> bool {
        !self.running && self.has_details()
    }

    fn recheck(&mut self, manual: bool, cx: &mut Context<Self>) {
        if !self.can_recheck() {
            return;
        }
        if self.recheck_task.is_some() {
            self.recheck_pending = Some(manual || self.recheck_pending.unwrap_or(false));
            return;
        }
        let snapshot = self.snapshot.clone();
        let dir = self.dir.clone();
        let expected = self.expected.clone();
        self.recheck_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if let Some(snapshot) = snapshot {
                        snapshot.observe().map(Checked::Observed)
                    } else {
                        Snapshot::capture(&dir, &expected).map(Checked::Captured)
                    }
                })
                .await;
            this.update(cx, |dialog, cx| {
                dialog.rechecked(result, manual, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn rechecked(&mut self, result: Result<Checked, Error>, manual: bool, cx: &mut Context<Self>) {
        self.recheck_task = None;
        let pending = self.recheck_pending.take();
        match result {
            Ok(Checked::Captured(snapshot)) => self.snapshot = Some(Arc::new(snapshot)),
            Ok(Checked::Observed(listing)) if pending.is_none() => {
                self.updated_listing = Some(Arc::new(listing));
            }
            Err(error) if pending.is_none() => {
                self.recheck_error = Some(error.to_string());
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Some(pending_manual) = pending {
            self.recheck(manual || pending_manual, cx);
            return;
        }
        self.recheck_error = None;
        if manual {
            self.error = None;
        }
        self.rebuild_preview(cx);
    }

    fn can_apply(&self) -> bool {
        !self.running
            && self.snapshot.is_some()
            && self.preview_task.is_none()
            && self.recheck_task.is_none()
            && self.recheck_error.is_none()
            && self.preview.changed > 0
            && self.preview.invalid + self.preview.conflicts == 0
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.can_apply()
            && let Some(snapshot) = self.snapshot.clone()
            && let Some(plan) = Plan::from_preview(&self.preview.rows)
        {
            cx.emit(Event::Apply { snapshot, plan });
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(Event::Cancel);
    }

    pub(super) fn set_running(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.cancel_focus, cx);
        self.running = true;
        self.error = None;
        cx.notify();
    }

    pub(super) fn failed(
        &mut self,
        error: String,
        listing: Option<Listing>,
        cx: &mut Context<Self>,
    ) {
        self.running = false;
        self.error = Some(error);
        if let Some(listing) = listing {
            self.updated_listing = Some(Arc::new(listing));
        }
        self.rebuild_preview(cx);
    }

    fn tab(&self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.running {
            window.focus(&self.cancel_focus, cx);
            return;
        }
        let first = self.template.read(cx).focus_handle(cx);
        let last = if self.can_apply() {
            &self.apply_focus
        } else {
            &self.cancel_focus
        };
        if backwards && first.is_focused(window) {
            window.focus(last, cx);
        } else if !backwards && last.is_focused(window) {
            window.focus(&first, cx);
        } else if backwards {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
    }
}

fn input(value: &str, window: &mut Window, cx: &mut Context<Dialog>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()))
}
