//! Rendering of one pane's details list: the column header and the virtualized rows.

use crate::file_ops::FileClipboard;
use crate::format;
use crate::pane::{LoadState, Pane};
use crate::panel::Panel;
use crate::panel::drag_drop::{DropTarget, drag_row};
use file_explorer_core::{Entry, EntryKind, SortDirection, SortField};
use file_explorer_fs::icons::{IconCatalog, IconNames};
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Theme};
use gpui_kit::{
    AnyElement, App, Asset, ClickEvent, Div, ElementId, Entity, ImageCacheError, ImgResourceLoader,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    WeakEntity, Window, div, img, prelude::FluentBuilder as _, px, uniform_list,
};
use std::path::Path;
use std::sync::Arc;

pub const ROW_HEIGHT: f32 = 26.0;
const ICON_SIZE: u16 = 16;
const MODIFIED_WIDTH: f32 = 140.0;
/// Fits the longest built-in type label (16 characters, enforced by a test in
/// `file_explorer_core::file_type`) at `text_xs` plus the cell padding.
const TYPE_WIDTH: f32 = 120.0;
const SIZE_WIDTH: f32 = 90.0;
/// Narrowest the name column may get before secondary columns are dropped.
const NAME_MIN_WIDTH: f32 = 200.0;
const BORDER_WIDTH: f32 = 1.0;
const LIST_PADDING: f32 = 4.0;
const ROW_PADDING: f32 = 4.0;
const CELL_PADDING: f32 = 8.0;
const ICON_GAP: f32 = 8.0;
/// Distance from the list's edge to a row's first and last cell: the body border,
/// list padding, row border, and row padding. The header uses it as its own
/// padding so header labels line up with the cells below them.
const ROW_INSET: f32 = BORDER_WIDTH + LIST_PADDING + BORDER_WIDTH + ROW_PADDING;
/// Where the name text starts inside the name cell: past the icon and its gap.
const NAME_TEXT_INSET: f32 = CELL_PADDING + ICON_SIZE as f32 + ICON_GAP;
/// Horizontal space a row spends outside its columns.
const ROW_CHROME_WIDTH: f32 = ROW_INSET * 2.0 + NAME_TEXT_INSET + CELL_PADDING;

/// Which secondary columns fit next to the name column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    modified: bool,
    kind: bool,
    size: bool,
}

impl Columns {
    /// Drops Type, then Size, then Modified until the name keeps `NAME_MIN_WIDTH`.
    pub fn fit(width: Pixels) -> Self {
        let mut columns = Self {
            modified: true,
            kind: true,
            size: true,
        };
        let name_width = |columns: &Self| {
            let mut used = ROW_CHROME_WIDTH;
            if columns.modified {
                used += MODIFIED_WIDTH;
            }
            if columns.kind {
                used += TYPE_WIDTH;
            }
            if columns.size {
                used += SIZE_WIDTH;
            }
            f32::from(width) - used
        };
        for drop in [
            |c: &mut Self| c.kind = false,
            |c: &mut Self| c.size = false,
            |c: &mut Self| c.modified = false,
        ] {
            if name_width(&columns) >= NAME_MIN_WIDTH {
                break;
            }
            drop(&mut columns);
        }
        columns
    }
}

pub fn header(pane: &Entity<Pane>, columns: Columns, cx: &App) -> impl IntoElement {
    let sort = pane.read(cx).sort();
    let theme = cx.theme();
    let column = |id: &'static str, label: &'static str, field: SortField| {
        let active = sort.field == field;
        let arrow = match sort.direction {
            SortDirection::Ascending => IconName::ChevronUp,
            SortDirection::Descending => IconName::ChevronDown,
        };
        let pane = pane.clone();
        div()
            .id(id)
            .debug_selector(|| id.to_string())
            .flex()
            .items_center()
            .gap_1()
            .h_full()
            .px(px(CELL_PADDING))
            .cursor_pointer()
            .hover(|style| style.text_color(theme.foreground))
            .when(active, |el| el.text_color(theme.foreground))
            .child(label)
            .when(active, |el| el.child(Icon::new(arrow).xsmall()))
            .on_click(move |_, _, cx| pane.update(cx, |pane, cx| pane.sort_by(field, cx)))
    };

    div()
        .flex()
        .flex_none()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_INSET))
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(
            column("col-name", "Name", SortField::Name)
                .flex_1()
                .min_w_0()
                .pl(px(NAME_TEXT_INSET)),
        )
        .when(columns.modified, |el| {
            el.child(
                column("col-modified", "Modified", SortField::Modified)
                    .flex_none()
                    .w(px(MODIFIED_WIDTH)),
            )
        })
        .when(columns.kind, |el| {
            el.child(
                column("col-type", "Type", SortField::Type)
                    .flex_none()
                    .w(px(TYPE_WIDTH)),
            )
        })
        .when(columns.size, |el| {
            el.child(
                column("col-size", "Size", SortField::Size)
                    .flex_none()
                    .w(px(SIZE_WIDTH))
                    .justify_end(),
            )
        })
}

pub(crate) struct Interactions<F> {
    pub(crate) open_context_menu: F,
    pub(crate) panel: WeakEntity<Panel>,
    pub(crate) clipboard: Entity<FileClipboard>,
}

pub(crate) fn body(
    pane: &Entity<Pane>,
    columns: Columns,
    interactions: Interactions<
        impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + Clone + 'static,
    >,
    cx: &App,
) -> AnyElement {
    let state = pane.read(cx);
    if let LoadState::Failed(message) = state.load_state() {
        return empty_message(message.clone(), cx);
    }
    let target = DropTarget {
        panel: interactions.panel.clone(),
        directory: state.dir().to_path_buf(),
        list_pane: Some(pane.entity_id()),
    };
    let show_previous = state.is_showing_previous_folder();
    let contents =
        if state.rows().is_empty() && matches!(state.load_state(), LoadState::Ready { .. }) {
            let message = if state.filter().is_empty() {
                "This folder is empty"
            } else {
                "No items match the filter"
            };
            empty_message(message, cx)
        } else {
            let row_count = state.rows().len();
            let scroll = state.scroll.clone();
            let pane = pane.clone();
            uniform_list("file-rows", row_count, move |range, _window, cx| {
                let rows = pane.read(cx).rows();
                range
                    .filter_map(|position| {
                        let entry_index = *rows.get(position)?;
                        Some(row(
                            &pane,
                            position,
                            entry_index,
                            columns,
                            &interactions,
                            cx,
                        ))
                    })
                    .collect()
            })
            .track_scroll(&scroll)
            .size_full()
            .px(px(LIST_PADDING))
            .into_any_element()
        };

    div()
        .size_full()
        .border(px(BORDER_WIDTH))
        .border_color(cx.theme().border.opacity(0.0))
        .when(!show_previous, |el| target.bind(el))
        .child(contents)
        .into_any_element()
}

pub(crate) fn empty_message(message: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .flex()
        .size_full()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message.into())
        .into_any_element()
}

fn row(
    pane: &Entity<Pane>,
    position: usize,
    entry_index: u32,
    columns: Columns,
    interactions: &Interactions<
        impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + Clone + 'static,
    >,
    cx: &App,
) -> AnyElement {
    let state = pane.read(cx);
    let entry = &state.entries()[entry_index as usize];
    let selected = state.selection().is_selected(entry_index);
    let cursor = state.selection().cursor() == Some(entry_index);
    let path = state.entry_path(entry_index);
    let cut = interactions.clipboard.read(cx).is_cut(&path);
    let theme = cx.theme();
    let icon = entry_icon(pane, entry_index, entry, ICON_SIZE, |icon| icon.small(), cx);
    let (modified, size) = match entry.metadata {
        Some(metadata) => (
            metadata.modified.map(format::modified).unwrap_or_default(),
            if entry.kind.is_navigable() {
                String::new()
            } else {
                format::size(metadata.size)
            },
        ),
        None => (String::new(), String::new()),
    };
    let kind = format::entry_type(entry.kind, &entry.name);

    let row = div()
        .id(ElementId::Path(Path::new(&entry.raw_name).into()))
        .debug_selector(|| format!("file-row-{}", entry.name))
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .rounded(px(4.0))
        .text_sm()
        .border(px(BORDER_WIDTH))
        .border_color(theme.border.opacity(0.0))
        .when(selected, |el| el.bg(selection_fill(theme)))
        .when(!selected, |el| el.hover(|style| style.bg(theme.list_hover)))
        .when(cursor, |el| el.border_color(theme.blue))
        .when(entry.hidden, |el| el.opacity(0.6));
    bind_entry(row, pane, position, entry_index, interactions, cx)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(ICON_GAP))
                .px(px(CELL_PADDING))
                .when(cut, |el| {
                    el.opacity(0.5)
                        .debug_selector(|| format!("cut-file-row-{}", entry.name))
                })
                .child(icon)
                .child(name_cell(pane, entry, cx)),
        )
        .when(columns.modified, |el| {
            el.child(
                cell(modified, MODIFIED_WIDTH, theme.muted_foreground)
                    .debug_selector(|| format!("modified-cell-{}", entry.name)),
            )
        })
        .when(columns.kind, |el| {
            el.child(
                cell(kind, TYPE_WIDTH, theme.muted_foreground)
                    .debug_selector(|| format!("type-cell-{}", entry.name)),
            )
        })
        .when(columns.size, |el| {
            el.child(
                cell(size, SIZE_WIDTH, theme.muted_foreground)
                    .justify_end()
                    .debug_selector(|| format!("size-cell-{}", entry.name)),
            )
        })
        .into_any_element()
}

/// Selection clicks, double-click to open, the context menu, and drag and drop for
/// the entry at display `position`. Details rows and grid tiles share it.
pub(crate) fn bind_entry(
    element: Stateful<Div>,
    pane: &Entity<Pane>,
    position: usize,
    entry_index: u32,
    interactions: &Interactions<
        impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + Clone + 'static,
    >,
    cx: &App,
) -> Stateful<Div> {
    let state = pane.read(cx);
    let entry = &state.entries()[entry_index as usize];
    let selected = state.selection().is_selected(entry_index);
    let preserve_on_drag = selected && state.selection().len() > 1;
    let path = state.entry_path(entry_index);
    let open_context_menu = interactions.open_context_menu.clone();
    let pane_for_click = pane.clone();
    element
        .on_mouse_down(MouseButton::Left, {
            let pane = pane_for_click.clone();
            move |event, _window, cx| {
                let modifiers = event.modifiers;
                if preserve_on_drag && !modifiers.control && !modifiers.shift {
                    return;
                }
                pane.update(cx, |pane, cx| {
                    pane.click_row(position, modifiers.control, modifiers.shift, cx)
                });
            }
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            open_context_menu(position, event, window, cx);
        })
        .on_click(move |event: &ClickEvent, _window, cx| {
            if preserve_on_drag
                && let ClickEvent::Mouse(click) = event
                && !click.down.modifiers.control
                && !click.down.modifiers.shift
            {
                pane_for_click.update(cx, |pane, cx| pane.click_row(position, false, false, cx));
            }
            if event.click_count() >= 2 {
                pane_for_click.update(cx, |pane, cx| pane.open_row(position, cx));
            }
        })
        .when(!state.is_showing_previous_folder(), |el| {
            el.when(entry.kind.is_navigable(), |el| {
                DropTarget {
                    panel: interactions.panel.clone(),
                    directory: path.clone(),
                    list_pane: None,
                }
                .bind(el)
            })
            .when(state.rename_input(&entry.raw_name).is_none(), |el| {
                drag_row(el, pane.clone(), entry_index, path)
            })
        })
}

struct LoadIconCatalog;

impl Asset for LoadIconCatalog {
    type Source = ();
    type Output = Arc<IconCatalog>;

    #[expect(
        clippy::manual_async_fn,
        reason = "The future runs without the app borrow"
    )]
    fn load((): (), _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async { Arc::new(IconCatalog::load()) }
    }
}

struct ResolveIcon;

impl Asset for ResolveIcon {
    /// Icon names, logical size, and output scale.
    type Source = (IconNames, u16, u16);
    type Output = Option<Arc<Path>>;

    fn load(
        (names, size, scale): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let catalog = cx.fetch_asset::<LoadIconCatalog>(&());
        async move { catalog?.resolve(&names, size, scale) }
    }
}

/// The entry's desktop icon at `icon_size` logical pixels. Until it resolves, or when
/// the theme has none, a built-in folder or file glyph sized by `size_glyph` stands in.
pub(crate) fn entry_icon(
    pane: &Entity<Pane>,
    index: u32,
    entry: &Entry,
    icon_size: u16,
    size_glyph: impl Fn(Icon) -> Icon + Clone + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let directory = entry
        .kind
        .is_navigable()
        .then(|| pane.read(cx).entry_path(index));
    let (glyph, color) = if directory.is_some() {
        (IconName::Folder, theme.warning)
    } else {
        (IconName::File, theme.muted_foreground)
    };
    let filename = entry.name.clone();
    let size = px(f32::from(icon_size));
    let fallback = move || {
        div()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .child(size_glyph(Icon::new(glyph.clone())).text_color(color))
            .into_any_element()
    };

    img(move |window: &mut Window, cx: &mut App| {
        let catalog = window.use_asset::<LoadIconCatalog>(&(), cx)?;
        let names = catalog.names(&filename, directory.as_deref());
        let scale = window.scale_factor().ceil() as u16;
        let Some(path) = window.use_asset::<ResolveIcon>(&(names, icon_size, scale), cx)? else {
            return Some(Err(ImageCacheError::Asset("No desktop icon".into())));
        };
        window.use_asset::<ImgResourceLoader>(&path.into(), cx)
    })
    .id("type-icon")
    .size(size)
    .flex_none()
    .with_loading(fallback.clone())
    .with_fallback(fallback)
}

/// The entry name, or the inline rename editor while that entry is being renamed.
/// Symlinks carry a small link mark after the name, inside the name column, so the
/// other columns keep their alignment.
pub(crate) fn name_cell(pane: &Entity<Pane>, entry: &Entry, cx: &App) -> AnyElement {
    let Some(input) = pane.read(cx).rename_input(&entry.raw_name) else {
        let link = matches!(
            entry.kind,
            EntryKind::Symlink | EntryKind::SymlinkToDirectory
        );
        return div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(div().min_w_0().truncate().child(entry.name.clone()))
            .when(link, |el| {
                el.child(
                    Icon::new(IconName::ExternalLink)
                        .xsmall()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground),
                )
            })
            .into_any_element();
    };
    let pane = pane.clone();
    div()
        .flex_1()
        .min_w_0()
        // Clicks inside the editor must not select or open the row underneath.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_action(move |_: &Escape, window, cx| {
            pane.update(cx, |pane, cx| pane.cancel_rename(window, cx))
        })
        .child(Input::new(input).id("rename-input").xsmall())
        .into_any_element()
}

fn cell(text: impl Into<SharedString>, width: f32, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .flex()
        .flex_none()
        .w(px(width))
        .px(px(CELL_PADDING))
        .text_xs()
        .text_color(color)
        .truncate()
        .child(text.into())
}

/// Selected rows tint with the accent blue. Folder icons are blue too, so light mode
/// keeps the tint faint enough that they stay distinct; dark backgrounds take more.
pub(crate) fn selection_fill(theme: &Theme) -> gpui_kit::Hsla {
    theme
        .blue
        .opacity(if theme.is_dark() { 0.35 } else { 0.18 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(width: f32) -> (bool, bool, bool) {
        let columns = Columns::fit(px(width));
        (columns.modified, columns.kind, columns.size)
    }

    #[test]
    fn columns_drop_type_then_size_then_modified() {
        let all = ROW_CHROME_WIDTH + NAME_MIN_WIDTH + MODIFIED_WIDTH + TYPE_WIDTH + SIZE_WIDTH;
        assert_eq!(fit(1600.0), (true, true, true));
        assert_eq!(fit(960.0), (true, true, true));
        assert_eq!(fit(all), (true, true, true));
        assert_eq!(fit(all - 1.0), (true, false, true));
        assert_eq!(fit(all - TYPE_WIDTH - 1.0), (true, false, false));
        assert_eq!(
            fit(all - TYPE_WIDTH - SIZE_WIDTH - 1.0),
            (false, false, false)
        );
    }
}
