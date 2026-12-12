use super::{Panel, PanelEvent};
use crate::pane::{Pane, archive_action_error};
use file_explorer_core::{TransferKind, TransferRequest};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityId, ExternalPaths, InteractiveElement,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled as _, WeakEntity, Window, div,
};
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct DraggedEntries {
    source_pane: EntityId,
    paths: Vec<PathBuf>,
    directories: Vec<bool>,
    archive_source: Option<PathBuf>,
}

// GPUI takes the payload when building the row. Resolve the selection when the drag starts.
type InternalDrag = OnceCell<DraggedEntries>;

pub(crate) fn drag_row<E: StatefulInteractiveElement>(
    row: E,
    pane: Entity<Pane>,
    index: u32,
    path: PathBuf,
) -> E {
    row.on_drag(InternalDrag::new(), move |payload, _, window, cx| {
        let entries = payload.get_or_init(|| {
            let state = pane.read(cx);
            let indices = if state.is_showing_previous_folder()
                || state.entries().get(index as usize).is_none()
                || state.entry_path(index) != path
            {
                Vec::new()
            } else if state.selection().is_selected(index) {
                state.selection().selected_in(state.rows())
            } else {
                vec![index]
            };
            let (paths, directories): (Vec<_>, Vec<_>) = indices
                .into_iter()
                .map(|i| {
                    (
                        state.entry_path(i),
                        state.entries()[i as usize].kind.is_navigable(),
                    )
                })
                .unzip();
            DraggedEntries {
                source_pane: pane.entity_id(),
                directories,
                archive_source: paths
                    .iter()
                    .find(|path| state.archive_contains(path))
                    .cloned(),
                paths,
            }
        });
        let label = match entries.paths.as_slice() {
            [path] => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            paths => format!("{} items", paths.len()),
        };
        cx.new(|cx| DragBadge::new(label, window, cx))
    })
    .external_drag_payload(|payload: &InternalDrag, _, _| {
        let entries = payload.get()?;
        if entries.archive_source.is_some() || entries.paths.is_empty() {
            return None;
        }
        let paths = entries
            .paths
            .iter()
            .cloned()
            .zip(entries.directories.iter().copied());
        Some(gpui_kit::ExternalDragPayload::Files(
            gpui_kit::FileDragPaths::new(paths),
        ))
    })
}

pub(super) struct DragBadge {
    text: SharedString,
    #[cfg(target_os = "linux")]
    label: Rc<file_explorer_drag_icon::Label>,
}

impl DragBadge {
    pub(super) fn new(text: String, window: &Window, cx: &App) -> Self {
        // Keep unusual filenames on one line in both the local and native views.
        let text = text.replace(char::is_control, " ");
        #[cfg(target_os = "linux")]
        let label = {
            use file_explorer_drag_icon::{Label, Style};
            let theme = cx.theme();
            let rgba = |color: gpui_kit::Hsla| {
                let c = color.to_rgb();
                [c.r, c.g, c.b, c.a]
            };
            Label::prepare(
                text.clone(),
                Style {
                    font_family: theme.font_family.to_string(),
                    font_size: window.rem_size().as_f32() * 0.75,
                    scale: window.scale_factor(),
                    surface: rgba(theme.popover),
                    text: rgba(theme.popover_foreground),
                    border: rgba(theme.border),
                },
            )
        };
        Self {
            text: text.into(),
            #[cfg(target_os = "linux")]
            label,
        }
    }

    pub(super) fn element(&self, window: &Window, cx: &App) -> gpui_kit::AnyElement {
        #[cfg(target_os = "linux")]
        if self.label.is_native() {
            return gpui_kit::Empty.into_any_element();
        }
        let theme = cx.theme();
        div()
            .max_w(window.viewport_size().width.min(gpui_kit::px(320.)))
            .truncate()
            .rounded_sm()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .px_2()
            .py_1()
            .text_xs()
            .child(self.text.clone())
            .into_any_element()
    }
}

impl Render for DragBadge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.element(window, cx)
    }
}

pub(crate) struct DropTarget {
    pub(crate) owner: EntityId,
    pub(crate) generation: (u64, u64),
    pub(crate) panel: WeakEntity<Panel>,
    pub(crate) directory: PathBuf,
    pub(crate) list_pane: Option<EntityId>,
}

impl DropTarget {
    pub(crate) fn bind<E: InteractiveElement>(self, element: E) -> E {
        let target = Rc::new(self);
        element
            .drag_over::<InternalDrag>({
                let target = target.clone();
                move |style, payload, _, cx| {
                    if target.current(cx)
                        && !target.archive_destination(cx)
                        && payload
                            .get()
                            .is_none_or(|entries| entries.archive_source.is_none())
                        && let Some(paths) = target.internal_paths(payload)
                        && paths.iter().any(|path| target.accepts(path))
                    {
                        target_style(style, cx)
                    } else {
                        style
                    }
                }
            })
            .drag_over::<ExternalPaths>({
                let target = target.clone();
                move |style, payload, _, cx| {
                    if super::tab_drag::external(payload, cx).is_none()
                        && target.current(cx)
                        && !target.archive_destination(cx)
                        && external_paths(payload).any(|path| target.accepts(path))
                    {
                        target_style(style, cx)
                    } else {
                        style
                    }
                }
            })
            .on_drop::<InternalDrag>({
                let target = target.clone();
                move |payload, window, cx| {
                    let archive_source = payload
                        .get()
                        .and_then(|entries| entries.archive_source.as_deref());
                    if target.refuse_archive_drop(archive_source, cx) {
                        return;
                    }
                    if let Some(paths) = target.internal_paths(payload) {
                        // Internal drops copy by default; Shift at release requests a move.
                        let kind = if window.modifiers().shift {
                            TransferKind::Move
                        } else {
                            TransferKind::Copy
                        };
                        target.enqueue(paths, kind, cx);
                    }
                }
            })
            .on_drop::<ExternalPaths>(move |payload, window, cx| {
                if let Some(tab) = super::tab_drag::external(payload, cx) {
                    target
                        .panel
                        .update(cx, |p, cx| p.receive_tab(&tab, None, false, window, cx))
                        .ok();
                    return;
                }
                if !target.refuse_archive_drop(None, cx) {
                    target.enqueue(external_paths(payload), TransferKind::Copy, cx);
                }
            })
    }

    fn current(&self, cx: &App) -> bool {
        self.panel.upgrade().is_some_and(|panel| {
            let pane = panel.read(cx).active_pane();
            let state = pane.read(cx);
            pane.entity_id() == self.owner
                && state.selection_scope() == self.generation
                && !state.is_showing_previous_folder()
        })
    }

    fn archive_destination(&self, cx: &App) -> bool {
        self.panel.upgrade().is_some_and(|panel| {
            panel
                .read(cx)
                .active_pane()
                .read(cx)
                .archive_contains(&self.directory)
        })
    }

    fn refuse_archive_drop(&self, source: Option<&Path>, cx: &mut App) -> bool {
        if !self.current(cx) {
            let _ = self.panel.update(cx, |panel, cx| {
                panel.show_action_error(
                    format!(
                        "Drop cancelled. The view of {} changed",
                        self.directory.display()
                    ),
                    cx,
                )
            });
            return true;
        }
        let archive = if self.archive_destination(cx) {
            Some(self.directory.as_path())
        } else {
            source
        };
        let Some(path) = archive else { return false };
        self.panel
            .update(cx, |panel, cx| {
                panel.show_action_error(archive_action_error("Drop", path), cx)
            })
            .ok();
        true
    }

    fn internal_paths<'a>(&self, payload: &'a InternalDrag) -> Option<&'a [PathBuf]> {
        let entries = payload.get()?;
        (self.list_pane != Some(entries.source_pane)).then_some(&entries.paths)
    }

    fn accepts(&self, source: &Path) -> bool {
        source.file_name().is_some()
            && source.parent() != Some(self.directory.as_path())
            && !self.directory.starts_with(source)
    }

    fn enqueue<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        kind: TransferKind,
        cx: &mut App,
    ) {
        let sources: Vec<_> = paths
            .into_iter()
            .filter(|path| self.accepts(path))
            .cloned()
            .collect();
        if !sources.is_empty() {
            self.panel
                .update(cx, |_, cx| {
                    cx.emit(PanelEvent::DropTransfer(TransferRequest {
                        id: 0,
                        kind,
                        sources,
                        destination: Some(self.directory.clone()),
                    }));
                })
                .ok();
        }
    }
}

fn external_paths(payload: &ExternalPaths) -> impl Iterator<Item = &PathBuf> {
    payload.paths().iter().filter(|path| path.is_absolute())
}

fn target_style(style: StyleRefinement, cx: &App) -> StyleRefinement {
    let theme = cx.theme();
    style.border_color(theme.blue).bg(theme.tokens.drop_target)
}
