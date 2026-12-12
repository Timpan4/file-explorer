//! Rendering of one pane's grid view: virtualized rows of tiles, each showing a
//! thumbnail or type icon above the entry name and a quiet size line.

use crate::file_list::{
    Interactions, NAME_TEXT_SIZE, bind_entry, empty_message, entry_icon, name_cell,
};
use crate::format;
use crate::glass::{self, Glass};
use crate::pane::{LoadState, Pane};
use crate::panel::drag_drop::DropTarget;
use crate::thumbnails::{Thumbnail, Thumbnails};
use file_explorer_core::{Entry, EntryKind, GridDensity, grid_columns};
use file_explorer_fs::thumbnails::ThumbnailKey;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AnyElement, App, BoxShadow, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseDownEvent, ObjectFit, ParentElement as _, Pixels, RenderImage, Styled as _,
    StyledImage as _, UniformListScrollHandle, Window, div, img, prelude::FluentBuilder as _, px,
    uniform_list,
};
use image::ImageFormat;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Space between tiles and between rows.
const GAP: f32 = 8.0;
/// Space between the grid and the list edges.
const PADDING: f32 = 8.0;
const BORDER_WIDTH: f32 = 1.0;
const TILE_PADDING: f32 = 6.0;
/// The name line under the picture.
const NAME_HEIGHT: f32 = 18.0;
/// The `text_xs` subtitle line under the name.
const SUBTITLE_HEIGHT: f32 = 16.0;
/// Both lines under the picture. The inline rename editor takes the whole block.
const LABEL_HEIGHT: f32 = NAME_HEIGHT + SUBTITLE_HEIGHT;

/// Share of the picture square a type icon fills when there is no thumbnail.
const ICON_SHARE: f32 = 0.75;
/// Corner radius of a thumbnail card, half the tile's.
const CARD_RADIUS: f32 = 3.0;

/// What the tiles of one rendered range share.
struct TileChrome {
    layout: GridLayout,
    glass: Glass,
    /// The drop under a tile while the pointer is over it.
    lift: Vec<BoxShadow>,
    /// The lit edge, ring and short drop of a thumbnail card.
    card: Vec<BoxShadow>,
    /// Device pixels per logical pixel.
    scale: f32,
}

/// How tiles of one density fill a list of a given width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLayout {
    pub cols: usize,
    tile: f32,
    /// Left offset of every row that splits the leftover width evenly on both
    /// sides. Rows stay left-aligned after it, so a short last row keeps to the
    /// columns above.
    inset: f32,
}

/// Compact hit ranges for drag selection. Equality is constant time even
/// when the rectangle covers the entire listing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HitRange {
    pub first: usize,
    pub last: usize,
    pub columns: usize,
    pub left: usize,
    pub right: usize,
}

impl HitRange {
    pub fn positions(self, len: usize) -> impl Iterator<Item = usize> {
        (self.first..=self.last)
            .flat_map(move |row| (self.left..=self.right).map(move |col| row * self.columns + col))
            .take_while(move |&i| i < len)
    }
}

impl GridLayout {
    pub fn fit(width: Pixels, density: GridDensity) -> Self {
        let tile = f32::from(density.tile_px());
        let inner = f32::from(width) - 2.0 * (BORDER_WIDTH + PADDING);
        let cols = grid_columns(inner, tile, GAP);
        let used = cols as f32 * tile + cols.saturating_sub(1) as f32 * GAP;
        Self {
            cols,
            tile,
            inset: ((inner - used) / 2.0).max(0.0).floor(),
        }
    }

    /// Height of one list item: a row of tiles and the gap below it.
    pub fn row_height(&self) -> f32 {
        self.tile + LABEL_HEIGHT + GAP
    }

    /// A point just inside the right edge of the tile in `column`, as an offset
    /// from the left of the scrolling list.
    pub(crate) fn tile_anchor_x(&self, column: usize) -> f32 {
        let left = PADDING + self.inset + column as f32 * (self.tile + GAP);
        left + self.tile - GAP
    }

    pub(crate) fn intersect(self, rect: gpui_kit::Bounds<Pixels>, len: usize) -> Option<HitRange> {
        let left = f32::from(rect.left()) - PADDING - self.inset;
        let right = f32::from(rect.right()) - PADDING - self.inset;
        let top = f32::from(rect.top()) - PADDING;
        let bottom = f32::from(rect.bottom()) - PADDING;
        let height = self.row_height();
        let stride = self.tile + GAP;
        let first_col = ((left - self.tile) / stride).ceil() as usize;
        let last_col = ((right / stride).floor() as usize).min(self.cols - 1);
        if len == 0 || bottom < 0. || right < 0. || first_col > last_col {
            return None;
        }
        let first = ((top - (height - GAP)) / height).ceil() as usize;
        let last = ((bottom / height).floor() as usize).min((len - 1) / self.cols);
        if first > last || first * self.cols + first_col >= len {
            return None;
        }
        Some(HitRange {
            first,
            last,
            columns: self.cols,
            left: first_col,
            right: last_col,
        })
    }

    /// Edge of the square picture area inside a tile.
    fn picture_edge(&self) -> f32 {
        self.tile - 2.0 * (BORDER_WIDTH + TILE_PADDING)
    }

    /// Longest thumbnail edge in device pixels.
    fn max_edge(&self, window: &Window) -> u32 {
        (self.picture_edge() * window.scale_factor()).ceil() as u32
    }
}

pub(crate) fn body(
    pane: &Entity<Pane>,
    layout: GridLayout,
    thumbnails: &Entity<Thumbnails>,
    scroll: &UniformListScrollHandle,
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
    let contents = if state.rows().is_empty()
        && matches!(state.load_state(), LoadState::Ready { .. })
    {
        let message = if state.filter().is_empty() {
            "This folder is empty"
        } else {
            "No items match the filter"
        };
        empty_message(message, cx)
    } else {
        let row_count = state.rows().len().div_ceil(layout.cols);
        let pane = pane.clone();
        let thumbnails = thumbnails.clone();
        let viewport = Pane::viewport(&pane, scroll, layout.cols);
        uniform_list("file-grid-rows", row_count, move |range, window, cx| {
            let max_edge = layout.max_edge(window);
            let chrome = TileChrome {
                layout,
                glass: Glass::of(cx),
                lift: glass::lift_shadow(cx),
                card: glass::raised_shadow(cx),
                scale: window.scale_factor(),
            };
            let state = pane.read(cx);
            let dir = state.dir().to_path_buf();
            // Rows of the folder just left stay visible until the new listing lands;
            // they show what is cached but start no decodes in the new folder's scope.
            let decode = !state.is_showing_previous_folder();
            let virtual_rows = state.listing_is_archive();
            let rows = state.rows();
            let end = (range.end * layout.cols).min(rows.len());
            let tiles: Vec<(usize, u32, Option<ThumbnailKey>)> = (range.start * layout.cols..end)
                .map(|position| {
                    let entry_index = rows[position];
                    let entry = &state.entries()[entry_index as usize];
                    let key = (!virtual_rows)
                        .then(|| thumbnail_key(state.entry_path(entry_index), entry, max_edge))
                        .flatten();
                    (position, entry_index, key)
                })
                .collect();
            let visible = range.len() * layout.cols;
            let pictures: Vec<Thumbnail> = thumbnails.update(cx, |thumbnails, cx| {
                thumbnails.enter(&dir, max_edge, visible);
                tiles
                    .iter()
                    .map(|(_, _, key)| match key {
                        Some(key) if decode => thumbnails.request(key.clone(), cx),
                        Some(key) => thumbnails.cached(key).unwrap_or(Thumbnail::Pending),
                        None => Thumbnail::Unavailable,
                    })
                    .collect()
            });
            let mut tiles = tiles.into_iter().zip(pictures).peekable();
            range
                .map(|grid_row| {
                    let last = ((grid_row + 1) * layout.cols).min(end);
                    let mut row = div()
                        .flex()
                        .gap(px(GAP))
                        .h(px(layout.row_height()))
                        .pl(px(layout.inset))
                        .pb(px(GAP));
                    while let Some(((position, entry_index, _), picture)) =
                        tiles.next_if(|((position, _, _), _)| *position < last)
                    {
                        row = row.child(tile(
                            &pane,
                            position,
                            entry_index,
                            picture,
                            &chrome,
                            &interactions,
                            cx,
                        ));
                    }
                    row.into_any_element()
                })
                .collect()
        })
        .with_decoration(viewport)
        .track_scroll(scroll)
        .size_full()
        .p(px(PADDING))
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

/// The cache key for an image file once its size and date are known. Other entries
/// keep their type icon.
fn thumbnail_key(path: PathBuf, entry: &Entry, max_edge: u32) -> Option<ThumbnailKey> {
    let metadata = entry.metadata?;
    (entry.kind == EntryKind::File && is_thumbnail_format(&path)).then_some(ThumbnailKey {
        path,
        modified: metadata.modified,
        size: metadata.size,
        max_edge,
    })
}

/// The formats `generate_thumbnail` decodes.
fn is_thumbnail_format(path: &Path) -> bool {
    matches!(
        path.extension().and_then(ImageFormat::from_extension),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
    )
}

fn tile(
    pane: &Entity<Pane>,
    position: usize,
    entry_index: u32,
    picture: Thumbnail,
    chrome: &TileChrome,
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
    let (layout, glass) = (chrome.layout, chrome.glass);
    let edge = layout.picture_edge();
    let thumbnail = matches!(picture, Thumbnail::Ready(_));
    let picture = match picture {
        Thumbnail::Ready(image) => thumbnail_card(image, edge, chrome),
        Thumbnail::Pending | Thumbnail::Unavailable => {
            entry_icon(entry, (edge * ICON_SHARE).round() as u16, cx)
        }
    };
    let label = div().flex().flex_none().h(px(LABEL_HEIGHT));
    let label = if state.rename_input(&entry.raw_name).is_some() {
        label.items_center().child(name_cell(pane, entry, cx))
    } else {
        let link = matches!(
            entry.kind,
            EntryKind::Symlink | EntryKind::SymlinkToDirectory
        );
        let subtitle = format::tile_subtitle(
            entry.kind,
            &entry.name,
            entry.metadata.map(|metadata| metadata.size),
        );
        label
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .items_center()
                    .gap_1()
                    .h(px(NAME_HEIGHT))
                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                    .children(crate::file_list::git_marker(pane, entry, cx))
                    .when(link, |el| {
                        el.child(
                            Icon::new(IconName::ExternalLink)
                                .xsmall()
                                .flex_none()
                                .text_color(theme.muted_foreground),
                        )
                    }),
            )
            .child(
                // The line keeps its height while the size is unknown, so tiles do
                // not move when the second listing pass lands.
                div()
                    .debug_selector(|| format!("grid-subtitle-{}", entry.name))
                    .flex()
                    .flex_none()
                    .justify_center()
                    .items_center()
                    .h(px(SUBTITLE_HEIGHT))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(div().min_w_0().truncate().child(subtitle)),
            )
    };

    let element = div()
        .id(ElementId::Path(Path::new(&entry.raw_name).into()))
        .debug_selector(|| format!("grid-tile-{}", entry.name))
        .flex()
        .flex_col()
        .flex_none()
        .w(px(layout.tile))
        .h(px(layout.tile + LABEL_HEIGHT))
        .p(px(TILE_PADDING))
        .rounded(px(6.0))
        .text_size(px(NAME_TEXT_SIZE))
        // Selected tiles carry the fill alone. Only the cursor tile is ringed, so a
        // multi-selection is not a wall of boxes.
        .border(px(BORDER_WIDTH))
        .border_color(glass.accent.opacity(0.0))
        .when(selected, |el| el.bg(glass.selected))
        .when(cursor, |el| el.border_color(glass.accent))
        // A drop shadow paints under the whole tile, so the lifted tile takes its
        // fill composited onto the content colour: the same colour, made opaque.
        .hover(|style| {
            let fill = if selected {
                glass.selected
            } else {
                glass.hover
            };
            let style = style
                .bg(glass.content.blend(fill))
                .shadow(chrome.lift.clone());
            if selected || cursor {
                style
            } else {
                style.border_color(glass.edge)
            }
        })
        .when(entry.hidden, |el| el.opacity(0.6));
    bind_entry(element, pane, position, entry_index, path, interactions, cx)
        .child(
            div()
                .flex()
                .flex_col()
                .size_full()
                .when(cut, |el| {
                    el.opacity(0.5)
                        .debug_selector(|| format!("cut-grid-tile-{}", entry.name))
                })
                .child(
                    // Labels share one baseline across a row, so a type icon sits at
                    // the bottom of the picture square, just above its label.
                    div()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .when(thumbnail, |el| el.items_center())
                        .when(!thumbnail, |el| el.items_end())
                        .size(px(edge))
                        .child(picture),
                )
                .child(label),
        )
        .into_any_element()
}

/// The thumbnail as a raised card the size of the fitted image, so a letterboxed
/// picture gets its frame on the picture and not around the whole square. The size
/// snaps to device pixels, which keeps the ring sharp.
fn thumbnail_card(image: Arc<RenderImage>, edge: f32, chrome: &TileChrome) -> AnyElement {
    let size = image.size(0);
    let (width, height) = (size.width.0 as f32, size.height.0 as f32);
    let picture = img(image).object_fit(ObjectFit::Contain);
    if width <= 0.0 || height <= 0.0 {
        return picture.size_full().into_any_element();
    }
    let fit = (edge / width).min(edge / height);
    let snap = |length: f32| px((length * fit * chrome.scale).round().max(1.0) / chrome.scale);
    picture
        .flex_none()
        .w(snap(width))
        .h(snap(height))
        .rounded(px(CARD_RADIUS))
        .bg(chrome.glass.raised)
        .shadow(chrome.card.clone())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marquee_skips_gutters_and_only_visits_intersecting_columns() {
        use gpui_kit::{Bounds, point, size};
        let layout = GridLayout {
            cols: 5,
            tile: 100.,
            inset: 20.,
        };
        let sweep = |left, width| {
            let at = point(px(left + PADDING + layout.inset), px(PADDING));
            layout
                .intersect(Bounds::new(at, size(px(width), px(1000.))), 12)
                .into_iter()
                .flat_map(|hits| hits.positions(12))
                .collect::<Vec<_>>()
        };
        assert_eq!(sweep(-12., 10.), Vec::<usize>::new());
        assert!(sweep(100. + GAP / 2., 0.).is_empty());
        assert!(sweep(5. * (100. + GAP), 40.).is_empty());
        assert_eq!(sweep(100., GAP), [0, 1, 5, 6, 10, 11]);
        assert_eq!(sweep(2. * (100. + GAP), 1.), [2, 7]);
    }

    #[test]
    fn layout_counts_whole_tiles_inside_the_padding() {
        let density = GridDensity::default();
        let tile = f32::from(density.tile_px());
        let chrome = 2.0 * (BORDER_WIDTH + PADDING);
        let three = chrome + 3.0 * tile + 2.0 * GAP;
        assert_eq!(GridLayout::fit(px(three), density).cols, 3);
        assert_eq!(GridLayout::fit(px(three - 1.0), density).cols, 2);
        assert_eq!(GridLayout::fit(px(0.0), density).cols, 1);
    }

    #[test]
    fn leftover_width_splits_evenly_and_never_goes_negative() {
        let density = GridDensity::default();
        let tile = f32::from(density.tile_px());
        let chrome = 2.0 * (BORDER_WIDTH + PADDING);
        let three = GridLayout::fit(px(chrome + 3.0 * tile + 2.0 * GAP + 41.0), density);
        assert_eq!((three.cols, three.inset), (3, 20.0));
        assert_eq!(GridLayout::fit(px(0.0), density).inset, 0.0);
    }

    #[gpui_kit::test]
    fn rows_are_centered_and_a_short_last_row_keeps_the_columns(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{VisualTestContext, size};

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        // A prime count leaves a short last row at any column count from 2 to 10.
        let count = 11;
        for index in 0..count {
            std::fs::write(root.path().join(format!("f{index:02}.txt")), "x").expect("write");
        }
        let (_, cx) = cx.add_window_view(|window, cx| {
            crate::Workspace::new(root.path().to_path_buf(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        let bounds = |cx: &mut VisualTestContext, selector: String| {
            let selector: &'static str = selector.leak();
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is not rendered"))
        };
        cx.simulate_keystrokes("ctrl-2");
        for width in [700.0, 960.0, 1333.0, 1500.0] {
            cx.simulate_resize(size(px(width), px(900.0)));
            cx.run_until_parked();
            let body = bounds(cx, "file-list-body".into());
            let tiles: Vec<_> = (0..count)
                .map(|index| bounds(cx, format!("grid-tile-f{index:02}.txt")))
                .collect();
            let cols = tiles.iter().filter(|t| t.top() == tiles[0].top()).count();
            assert!((2..count).contains(&cols), "{cols} columns at {width}px");
            let left = tiles[0].left() - body.left();
            let right = body.right() - tiles[cols - 1].right();
            assert!(
                (left - right).abs() <= px(1.0),
                "{left:?} left vs {right:?} right at {width}px"
            );
            let last_row = (count - 1) / cols * cols;
            assert_eq!(tiles[last_row].left(), tiles[0].left());
        }
    }

    #[test]
    fn only_listed_image_files_get_thumbnail_keys() {
        let metadata = file_explorer_core::Metadata {
            size: 10,
            modified: None,
        };
        let mut image = Entry::new("photo.JPG", EntryKind::File);
        assert!(thumbnail_key("photo.JPG".into(), &image, 64).is_none());
        image.metadata = Some(metadata);
        assert!(thumbnail_key("photo.JPG".into(), &image, 64).is_some());
        let mut text = Entry::new("notes.txt", EntryKind::File);
        text.metadata = Some(metadata);
        assert!(thumbnail_key("notes.txt".into(), &text, 64).is_none());
        let mut link = Entry::new("link.png", EntryKind::Symlink);
        link.metadata = Some(metadata);
        assert!(thumbnail_key("link.png".into(), &link, 64).is_none());
    }
}
