//! Rendering of one pane's details list: the column header and the virtualized rows.

mod columns;

pub(crate) use columns::{Columns, HeaderResize, update_widths};

use crate::file_ops::FileClipboard;
use crate::format;
use crate::glass::Glass;
use crate::pane::{LoadState, Pane};
use crate::panel::Panel;
use crate::panel::drag_drop::{DropTarget, drag_row};
use file_explorer_core::state::DetailColumn;
use file_explorer_core::{Entry, EntryKind, SortDirection, SortField};
use file_explorer_fs::icons::{IconCatalog, IconNames};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AnyElement, App, Asset, ClickEvent, Div, ElementId, Entity, Hsla, ImageCacheError,
    ImgResourceLoader, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px, uniform_list,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const ROW_HEIGHT: f32 = 26.0;
/// Entry names in the details list and under grid tiles. Metadata stays at `text_xs`.
pub(crate) const NAME_TEXT_SIZE: f32 = 13.0;
const ICON_SIZE: u16 = 16;
const BORDER_WIDTH: f32 = 1.0;
const LIST_PADDING: f32 = 4.0;
const ROW_PADDING: f32 = 4.0;
const ROW_RADIUS: f32 = 4.0;
const CELL_PADDING: f32 = 8.0;
const ICON_GAP: f32 = 8.0;
const CURSOR_BAR_WIDTH: f32 = 2.0;
/// Keeps the cursor bar clear of the row's rounded corners.
const CURSOR_BAR_INSET: f32 = 5.0;
/// Distance from the list's edge to a row's first and last cell: the body border,
/// list padding, and row padding. The header uses it as its own padding so header
/// labels line up with the cells below them.
const ROW_INSET: f32 = BORDER_WIDTH + LIST_PADDING + ROW_PADDING;

/// A filled folder on a 24px grid: the back plate with its tab at reduced alpha, so
/// one tint gives two tones, and the front plate at full strength. It sits one unit
/// below centre, which keeps a large grid icon close to its label.
const FOLDER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-opacity=".62" d="M1 6a1.5 1.5 0 0 1 1.5-1.5h6.1a1.5 1.5 0 0 1 1.2.6l1.6 2.15h10.1A1.5 1.5 0 0 1 23 8.75V13H1z"/><path d="M1 11.25a1.5 1.5 0 0 1 1.5-1.5h19a1.5 1.5 0 0 1 1.5 1.5V20a1.5 1.5 0 0 1-1.5 1.5h-19A1.5 1.5 0 0 1 1 20z"/></svg>"#;
/// Where the name text starts inside the name cell: past the icon and its gap.
const NAME_TEXT_INSET: f32 = CELL_PADDING + ICON_SIZE as f32 + ICON_GAP;
/// Horizontal space a row spends outside its columns.
const ROW_CHROME_WIDTH: f32 = ROW_INSET * 2.0 + NAME_TEXT_INSET + CELL_PADDING;

pub(crate) fn header(
    pane: &Entity<Pane>,
    columns: Columns,
    resize: &HeaderResize,
    cx: &App,
) -> impl IntoElement {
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

    resize
        .listen(div())
        .flex()
        .flex_none()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_INSET))
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(Glass::of(cx).hairline)
        .child(
            column("col-name", "Name", SortField::Name)
                .flex_1()
                .min_w_0()
                .pl(px(NAME_TEXT_INSET)),
        )
        .when_some(columns.modified, |el, width| {
            el.child(
                column("col-modified", "Modified", SortField::Modified)
                    .flex_none()
                    .relative()
                    .w(px(width))
                    .child(resize.handle(DetailColumn::Modified, cx)),
            )
        })
        .when_some(columns.kind, |el, width| {
            el.child(
                column("col-type", "Type", SortField::Type)
                    .flex_none()
                    .relative()
                    .w(px(width))
                    .child(resize.handle(DetailColumn::Type, cx)),
            )
        })
        .when_some(columns.size, |el, width| {
            el.child(
                column("col-size", "Size", SortField::Size)
                    .flex_none()
                    .relative()
                    .w(px(width))
                    .justify_end()
                    .child(resize.handle(DetailColumn::Size, cx)),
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
    if let LoadState::Failed(message) = state.load_state()
        && state.rows().is_empty()
    {
        return empty_message(message.clone(), cx);
    }
    let target = DropTarget {
        owner: pane.entity_id(),
        generation: state.selection_scope(),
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
            let viewport = scroll.clone();
            let pane = pane.clone();
            uniform_list("file-rows", row_count, move |range, window, cx| {
                Pane::track_viewport(&pane, &viewport, &range, 1, window, cx);
                let rows = pane.read(cx).rows();
                let glass = Glass::of(cx);
                range
                    .filter_map(|position| {
                        let entry_index = *rows.get(position)?;
                        Some(row(
                            &pane,
                            position,
                            entry_index,
                            columns,
                            &interactions,
                            glass,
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
    glass: Glass,
    cx: &App,
) -> AnyElement {
    let state = pane.read(cx);
    let entry = &state.entries()[entry_index as usize];
    let selection = state.selection();
    let selected = selection.is_selected(entry_index);
    let cursor = selection.cursor() == Some(entry_index);
    // A run of selected rows reads as one block: only its outer corners are round.
    let selected_at = |position: Option<usize>| {
        position
            .and_then(|position| state.rows().get(position))
            .is_some_and(|index| selection.is_selected(*index))
    };
    let joins_above = selected && selected_at(position.checked_sub(1));
    let joins_below = selected && selected_at(position.checked_add(1));
    let path = state.entry_path(entry_index);
    let cut = interactions.clipboard.read(cx).is_cut(&path);
    let theme = cx.theme();
    let icon = entry_icon(entry, ICON_SIZE, cx);
    // Archive listings have no folder sizes, so they show none rather than pending.
    let folder_sizes = state.show_folder_sizes() && !state.listing_is_archive();

    let row = div()
        .id(ElementId::Path(Path::new(&entry.raw_name).into()))
        .debug_selector(|| format!("file-row-{}", entry.name))
        .relative()
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .when(!joins_above, |el| el.rounded_t(px(ROW_RADIUS)))
        .when(!joins_below, |el| el.rounded_b(px(ROW_RADIUS)))
        .text_size(px(NAME_TEXT_SIZE))
        .when(selected, |el| el.bg(glass.selected))
        .when(!selected, |el| el.hover(|style| style.bg(glass.hover)))
        .when(entry.hidden, |el| el.opacity(0.6));
    bind_entry(row, pane, position, entry_index, path, interactions, cx)
        .when(cursor, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(CURSOR_BAR_INSET))
                    .bottom(px(CURSOR_BAR_INSET))
                    .w(px(CURSOR_BAR_WIDTH))
                    .rounded(px(CURSOR_BAR_WIDTH / 2.0))
                    .bg(glass.accent)
                    .debug_selector(|| format!("cursor-bar-{}", entry.name)),
            )
        })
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
        .when_some(columns.modified, |el, width| {
            let modified = entry
                .metadata
                .and_then(|metadata| metadata.modified)
                .map(format::modified)
                .unwrap_or_default();
            el.child(
                cell(width, theme.muted_foreground)
                    .child(modified)
                    .debug_selector(|| format!("modified-cell-{}", entry.name)),
            )
        })
        .when_some(columns.kind, |el, width| {
            let kind = format::entry_type(entry.kind, &entry.name);
            el.child(
                cell(width, theme.muted_foreground)
                    .child(kind)
                    .debug_selector(|| format!("type-cell-{}", entry.name)),
            )
        })
        .when_some(columns.size, |el, width| {
            let (size, pending) = format::details_size(entry, folder_sizes);
            let color = if pending {
                theme.muted_foreground.opacity(0.75)
            } else {
                theme.muted_foreground
            };
            el.child(
                cell(width, color)
                    .justify_end()
                    .debug_selector(|| format!("size-cell-{}", entry.name))
                    .child(
                        div()
                            .truncate()
                            .debug_selector(|| format!("size-cell-{}={size}", entry.name))
                            .child(size),
                    ),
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
    path: PathBuf,
    interactions: &Interactions<
        impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + Clone + 'static,
    >,
    cx: &App,
) -> Stateful<Div> {
    let state = pane.read(cx);
    let entry = &state.entries()[entry_index as usize];
    let selected = state.selection().is_selected(entry_index);
    let preserve_on_drag = selected && state.selection().len() > 1;
    let open_context_menu = interactions.open_context_menu.clone();
    let pane_for_click = pane.clone();
    element
        .on_mouse_down(MouseButton::Left, {
            let pane = pane_for_click.clone();
            move |event, _window, cx| {
                let modifiers = event.modifiers;
                // The second press of a double click keeps the cursor the first one set.
                if event.click_count >= 2
                    || preserve_on_drag && !modifiers.control && !modifiers.shift
                {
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
        .on_click({
            let path = path.clone();
            move |event: &ClickEvent, _window, cx| {
                if event.click_count() >= 2 {
                    let modifiers = event.modifiers();
                    pane_for_click.update(cx, |pane, cx| {
                        pane.open_double_clicked(
                            position,
                            &path,
                            modifiers.control,
                            modifiers.shift,
                            cx,
                        )
                    });
                } else if preserve_on_drag
                    && let ClickEvent::Mouse(click) = event
                    && !click.down.modifiers.control
                    && !click.down.modifiers.shift
                {
                    pane_for_click
                        .update(cx, |pane, cx| pane.click_row(position, false, false, cx));
                }
            }
        })
        .when(!state.is_showing_previous_folder(), |el| {
            el.when(entry.kind.is_navigable(), |el| {
                DropTarget {
                    owner: pane.entity_id(),
                    generation: state.selection_scope(),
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

/// The entry's icon at `icon_size` logical pixels. Folders get the built-in gold
/// folder, so they stand out whatever the desktop icon theme draws. Files get their
/// desktop MIME icon, and a tinted glyph when the theme has none.
pub(crate) fn entry_icon(entry: &Entry, icon_size: u16, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let size = px(f32::from(icon_size));
    if entry.kind.is_navigable() {
        return Icon::default()
            .data(FOLDER_SVG)
            .size(size)
            .flex_none()
            .text_color(theme.yellow)
            .into_any_element();
    }
    let glyph = move |icon: AssetIcon, color: Hsla| {
        move || {
            Icon::new(icon)
                .size(size)
                .flex_none()
                .text_color(color)
                .into_any_element()
        }
    };
    let (fallback_icon, fallback_color) = file_glyph(&entry.name, cx);
    let filename = entry.name.clone();

    img(move |window: &mut Window, cx: &mut App| {
        let catalog = window.use_asset::<LoadIconCatalog>(&(), cx)?;
        let names = catalog.names(&filename, None);
        let scale = window.scale_factor().ceil() as u16;
        let Some(path) = window.use_asset::<ResolveIcon>(&(names, icon_size, scale), cx)? else {
            return Some(Err(ImageCacheError::Asset("No desktop icon".into())));
        };
        window.use_asset::<ImgResourceLoader>(&path.into(), cx)
    })
    .id("type-icon")
    .size(size)
    .flex_none()
    // Neutral while the desktop icon resolves, so rows do not flash a tint first.
    .with_loading(glyph(AssetIcon::File, theme.muted_foreground))
    .with_fallback(glyph(fallback_icon, fallback_color))
    .into_any_element()
}

/// The glyph and tint that stand in for a file the desktop icon theme has no icon
/// for. Only the broad families get a tint; everything else stays neutral.
fn file_glyph(name: &str, cx: &App) -> (AssetIcon, Hsla) {
    let theme = cx.theme();
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref().unwrap_or_default() {
        "c" | "cc" | "cpp" | "css" | "go" | "h" | "hpp" | "html" | "java" | "js" | "json"
        | "jsx" | "kt" | "lua" | "py" | "rb" | "rs" | "sh" | "sql" | "swift" | "toml" | "ts"
        | "tsx" | "xml" | "yaml" | "yml" | "zig" => (AssetIcon::FileCode, theme.blue),
        "md" | "markdown" | "rst" | "txt" | "pdf" => (AssetIcon::FileText, theme.cyan),
        "7z" | "bz2" | "deb" | "gz" | "rar" | "rpm" | "tar" | "tgz" | "xz" | "zip" | "zst" => {
            (AssetIcon::FileArchive, theme.yellow)
        }
        "avif" | "bmp" | "gif" | "ico" | "jpeg" | "jpg" | "png" | "svg" | "tif" | "tiff"
        | "webp" => (AssetIcon::FileImage, theme.magenta),
        "aac" | "flac" | "m4a" | "mp3" | "ogg" | "opus" | "wav" => {
            (AssetIcon::FileMusic, theme.green)
        }
        "avi" | "m4v" | "mkv" | "mov" | "mp4" | "webm" => (AssetIcon::FilePlay, theme.red),
        _ => (AssetIcon::File, theme.muted_foreground),
    }
}

pub(crate) fn git_marker(pane: &Entity<Pane>, entry: &Entry, cx: &App) -> Option<Div> {
    use file_explorer_fs::git::Change;
    let theme = cx.theme();
    if !crate::preferences::current(cx).is_some_and(|p| p.git) {
        return None;
    }
    let (mark, color) = match pane.read(cx).git_change(&entry.raw_name)? {
        Change::Untracked => ("?", theme.muted_foreground),
        Change::Added => ("A", theme.success),
        Change::Modified => ("M", theme.warning),
        Change::Deleted => ("D", theme.danger),
        Change::Conflict => ("!", theme.danger),
    };
    Some(
        div()
            .flex_none()
            .text_xs()
            .text_color(color)
            .debug_selector(|| format!("git-{mark}-{}", entry.name))
            .child(mark),
    )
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
        let marker = git_marker(pane, entry, cx);
        let text = div().min_w_0().truncate().child(entry.name.clone());
        if !link && marker.is_none() {
            return text.flex_1().into_any_element();
        }
        return div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(text)
            .children(marker)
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

fn cell(width: f32, color: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .w(px(width))
        .px(px(CELL_PADDING))
        .text_xs()
        .text_color(color)
        .truncate()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn only_the_cursor_row_of_a_selection_carries_the_bar(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(root.path().join(name), "x").expect("write");
        }
        let (_, cx) = cx.add_window_view(|window, cx| {
            crate::Workspace::new(root.path().to_path_buf(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(cx.debug_bounds("cursor-bar-a.txt").is_none());

        cx.simulate_keystrokes("down shift-down");
        let row = cx.debug_bounds("file-row-b.txt").expect("row b");
        let bar = cx.debug_bounds("cursor-bar-b.txt").expect("bar on b");
        assert_eq!(bar.left(), row.left());
        assert_eq!(bar.size.width, px(CURSOR_BAR_WIDTH));
        assert!(bar.top() > row.top() && bar.bottom() < row.bottom());
        assert!(cx.debug_bounds("cursor-bar-a.txt").is_none());
        assert!(cx.debug_bounds("cursor-bar-c.txt").is_none());
    }
}
