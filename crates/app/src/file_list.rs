//! Rendering of one pane's details list: the column header and the virtualized rows.

use crate::format;
use crate::pane::{LoadState, Pane};
use file_explorer_core::{Entry, EntryKind, SortDirection, SortField};
use file_explorer_fs::icons::{IconCatalog, IconNames};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AnyElement, App, Asset, ClickEvent, Context, Entity, ImageCacheError, ImgResourceLoader,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img,
    prelude::FluentBuilder as _, px, uniform_list,
};
use std::path::Path;
use std::sync::Arc;

pub const ROW_HEIGHT: f32 = 26.0;
const ICON_SIZE: u16 = 16;
const MODIFIED_WIDTH: f32 = 140.0;
const TYPE_WIDTH: f32 = 90.0;
const SIZE_WIDTH: f32 = 90.0;

pub fn header(pane: &Entity<Pane>, cx: &App) -> impl IntoElement {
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
            .flex()
            .items_center()
            .gap_1()
            .h_full()
            .px_2()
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
        .px_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(
            column("col-name", "Name", SortField::Name)
                .flex_1()
                .pl(px(30.0)),
        )
        .child(column("col-modified", "Modified", SortField::Modified).w(px(MODIFIED_WIDTH)))
        .child(column("col-type", "Type", SortField::Type).w(px(TYPE_WIDTH)))
        .child(
            column("col-size", "Size", SortField::Size)
                .w(px(SIZE_WIDTH))
                .justify_end(),
        )
}

pub fn body(pane: &Entity<Pane>, cx: &mut Context<crate::workspace::Workspace>) -> AnyElement {
    let state = pane.read(cx);
    if let LoadState::Failed(message) = state.load_state() {
        return empty_message(message.clone(), cx);
    }
    if state.rows().is_empty() && matches!(state.load_state(), LoadState::Ready { .. }) {
        let message = if state.filter().is_empty() {
            "This folder is empty"
        } else {
            "No items match the filter"
        };
        return empty_message(message, cx);
    }

    let row_count = state.rows().len();
    let scroll = state.scroll.clone();
    let pane_for_rows = pane.clone();
    uniform_list("file-rows", row_count, move |range, _window, cx| {
        let pane = pane_for_rows.read(cx);
        let rows = pane.rows();
        range
            .filter_map(|position| {
                let entry_index = *rows.get(position)?;
                let entry = &pane.entries()[entry_index as usize];
                Some(row(
                    &pane_for_rows,
                    position,
                    entry_index,
                    entry,
                    pane.selection().is_selected(entry_index),
                    pane.selection().cursor() == Some(entry_index),
                    cx,
                ))
            })
            .collect()
    })
    .track_scroll(&scroll)
    .size_full()
    .px_1()
    .into_any_element()
}

fn empty_message(message: impl Into<SharedString>, cx: &App) -> AnyElement {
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
    entry: &Entry,
    selected: bool,
    cursor: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let pane_for_click = pane.clone();
    let icon = row_icon(pane, entry_index, entry, cx);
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
    let kind = match entry.kind {
        EntryKind::Directory => "Folder".to_string(),
        EntryKind::SymlinkToDirectory => "Folder link".to_string(),
        EntryKind::Symlink => "Link".to_string(),
        EntryKind::Other => "Special".to_string(),
        EntryKind::File => entry
            .extension()
            .map(|extension| extension.to_uppercase())
            .unwrap_or_else(|| "File".to_string()),
    };

    div()
        .id(SharedString::from(format!("row-{}", entry.name)))
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_1()
        .rounded(px(4.0))
        .text_sm()
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .when(selected, |el| el.bg(theme.blue.opacity(0.35)))
        .when(!selected, |el| el.hover(|style| style.bg(theme.list_hover)))
        .when(cursor, |el| el.border_color(theme.blue))
        .when(entry.hidden, |el| el.opacity(0.6))
        .on_mouse_down(MouseButton::Left, {
            let pane = pane_for_click.clone();
            move |event, _window, cx| {
                let modifiers = event.modifiers;
                pane.update(cx, |pane, cx| {
                    pane.click_row(position, modifiers.control, modifiers.shift, cx)
                });
            }
        })
        .on_click(move |event: &ClickEvent, _window, cx| {
            if event.click_count() >= 2 {
                pane_for_click.update(cx, |pane, cx| pane.open_row(position, cx));
            }
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .px_2()
                .child(icon)
                .child(div().truncate().child(entry.name.clone())),
        )
        .child(cell(modified, MODIFIED_WIDTH, theme.muted_foreground))
        .child(cell(kind, TYPE_WIDTH, theme.muted_foreground))
        .child(cell(size, SIZE_WIDTH, theme.muted_foreground).justify_end())
        .into_any_element()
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
    type Source = (IconNames, u16);
    type Output = Option<Arc<Path>>;

    fn load(
        (names, scale): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let catalog = cx.fetch_asset::<LoadIconCatalog>(&());
        async move { catalog?.resolve(&names, ICON_SIZE, scale) }
    }
}

fn row_icon(pane: &Entity<Pane>, index: u32, entry: &Entry, cx: &App) -> impl IntoElement {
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
    let size = px(f32::from(ICON_SIZE));
    let fallback = move || {
        div()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(glyph.clone()).small().text_color(color))
            .into_any_element()
    };

    img(move |window: &mut Window, cx: &mut App| {
        let catalog = window.use_asset::<LoadIconCatalog>(&(), cx)?;
        let names = catalog.names(&filename, directory.as_deref());
        let scale = window.scale_factor().ceil() as u16;
        let Some(path) = window.use_asset::<ResolveIcon>(&(names, scale), cx)? else {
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

fn cell(text: String, width: f32, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .flex()
        .flex_none()
        .w(px(width))
        .px_2()
        .text_xs()
        .text_color(color)
        .truncate()
        .child(text)
}
