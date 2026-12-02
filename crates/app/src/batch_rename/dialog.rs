mod view;

use super::Event;
use file_explorer_core::{
    Entry,
    batch_rename::{self, Case, Plan, Row, Rule, Status},
};
use file_explorer_fs::batch_rename::{Listing, Snapshot};
use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

const CASES: [(&str, Case); 4] = [
    ("Keep", Case::Keep),
    ("lower", Case::Lower),
    ("UPPER", Case::Upper),
    ("Title", Case::Title),
];

pub(super) struct Dialog {
    sources: Vec<Entry>,
    template: Entity<InputState>,
    find: Entity<InputState>,
    replace: Entity<InputState>,
    counter: Entity<InputState>,
    case: Entity<SelectState<Vec<String>>>,
    case_focus: FocusHandle,
    rule: Rule,
    counter_valid: bool,
    snapshot: Option<Arc<Snapshot>>,
    updated_listing: Option<Listing>,
    rows: Vec<Row>,
    conflicts: usize,
    invalid: usize,
    changed: usize,
    scroll: UniformListScrollHandle,
    preview_focus: FocusHandle,
    preview_cursor: usize,
    apply_focus: FocusHandle,
    cancel_focus: FocusHandle,
    running: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
    _capture: Task<()>,
}

impl EventEmitter<Event> for Dialog {}

impl Dialog {
    pub fn new(
        dir: PathBuf,
        sources: Vec<Entry>,
        rule: Rule,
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
        let names: Vec<_> = sources.iter().map(|entry| entry.raw_name.clone()).collect();
        let capture = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { Snapshot::capture(&dir, &names) })
                .await;
            this.update(cx, |dialog, cx| {
                match result {
                    Ok(snapshot) => dialog.snapshot = Some(Arc::new(snapshot)),
                    Err(error) => dialog.error = Some(error.to_string()),
                }
                dialog.rebuild_preview();
                cx.notify();
            })
            .ok();
        });
        let mut dialog = Self {
            sources,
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
            rows: Vec::new(),
            conflicts: 0,
            invalid: 0,
            changed: 0,
            scroll: UniformListScrollHandle::new(),
            preview_focus: cx.focus_handle(),
            preview_cursor: 0,
            apply_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            running: false,
            error: None,
            _subscriptions: subscriptions,
            _capture: capture,
        };
        dialog.rebuild_preview();
        dialog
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
        self.rebuild_preview();
        cx.notify();
    }

    fn rebuild_preview(&mut self) {
        let listing = self
            .updated_listing
            .as_ref()
            .or_else(|| self.snapshot.as_ref().map(|snapshot| &snapshot.listing));
        let empty = HashSet::new();
        self.rows = batch_rename::preview(
            &self.sources,
            listing.map_or(&empty, |listing| &listing.names),
            &self.rule,
        );
        self.conflicts = 0;
        self.invalid = 0;
        self.changed = 0;
        for row in &mut self.rows {
            if listing.is_some_and(|listing| listing.changed.contains(&row.old)) {
                row.status = Status::Invalid("Entry changed since the dialog opened".into());
            } else if !self.counter_valid {
                row.status = Status::Invalid("Counter start must be a whole number".into());
                row.new = None;
            }
            match row.status {
                Status::Renamed => self.changed += 1,
                Status::Conflict(_) => self.conflicts += 1,
                Status::Invalid(_) => self.invalid += 1,
                Status::Unchanged => {}
            }
        }
    }

    fn can_apply(&self) -> bool {
        !self.running
            && self.snapshot.is_some()
            && self.changed > 0
            && self.invalid + self.conflicts == 0
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.can_apply()
            && let Some(snapshot) = self.snapshot.clone()
            && let Some(plan) = Plan::from_preview(&self.rows)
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
        self.updated_listing = listing;
        self.rebuild_preview();
        cx.notify();
    }

    fn tab(&self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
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
