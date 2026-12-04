//! Presentation mode and navigation over a row-major grid of visible entries.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Details,
    Grid(GridDensity),
}

/// Grid tile width in logical pixels, clamped to the supported slider range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridDensity(u16);

impl GridDensity {
    pub const MIN_TILE_PX: u16 = 88;
    pub const DEFAULT_TILE_PX: u16 = 128;
    pub const MAX_TILE_PX: u16 = 220;

    pub fn from_tile_px(tile_px: u16) -> Self {
        Self(tile_px.clamp(Self::MIN_TILE_PX, Self::MAX_TILE_PX))
    }

    pub fn tile_px(self) -> u16 {
        self.0
    }

    /// Applies a caller-chosen slider or keyboard step in logical pixels.
    pub fn stepped(self, delta_px: i16) -> Self {
        Self::from_tile_px(self.0.saturating_add_signed(delta_px))
    }

    /// Status-bar scale rounded to the nearest percent, with 128 px at 100%.
    pub fn percentage(self) -> u16 {
        (self.0 * 100 + Self::DEFAULT_TILE_PX / 2) / Self::DEFAULT_TILE_PX
    }
}

impl Default for GridDensity {
    fn default() -> Self {
        Self(Self::DEFAULT_TILE_PX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridDirection {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    /// Moves by the caller's visible row count, with a minimum of one row.
    PageUp {
        rows: usize,
    },
    /// Moves by the caller's visible row count, with a minimum of one row.
    PageDown {
        rows: usize,
    },
}

/// Counts whole tiles with gaps only between them. The grid always has at least one column.
pub fn grid_columns(container_width_px: f32, tile_width_px: f32, gap_px: f32) -> usize {
    if !container_width_px.is_finite()
        || !tile_width_px.is_finite()
        || tile_width_px <= 0.0
        || !gap_px.is_finite()
    {
        return 1;
    }
    let width = f64::from(container_width_px.max(0.0));
    let tile = f64::from(tile_width_px);
    let gap = f64::from(gap_px.max(0.0));
    (((width + gap) / (tile + gap)) as usize).max(1)
}

/// Moves a cursor among visible entries. Horizontal moves stay within a row.
/// Vertical moves keep the column where possible and land on the last tile when
/// that column is missing from the destination row. Home and End span the grid.
/// A missing or stale cursor starts at the last tile for backward moves and the
/// first tile for forward moves, matching details navigation.
pub fn grid_move(
    current: Option<usize>,
    len: usize,
    cols: usize,
    dir: GridDirection,
) -> Option<usize> {
    use GridDirection::*;

    let last = len.checked_sub(1)?;
    let current = current.filter(|&index| index < len);
    let cols = cols.max(1);
    let index = current.unwrap_or(0);
    let row = index / cols;
    let col = index % cols;
    let last_row = last / cols;
    let in_row = |row: usize| (row * cols).saturating_add(col).min(last);

    Some(match (dir, current) {
        (Home, _) => 0,
        (End, _) | (Up | Left | PageUp { .. }, None) => last,
        (_, None) => 0,
        (Left, Some(_)) => index - usize::from(col > 0),
        (Right, Some(_)) => index + usize::from(col + 1 < cols && index < last),
        (Up, Some(_)) => in_row(row.saturating_sub(1)),
        (Down, Some(_)) => in_row(row.saturating_add(1).min(last_row)),
        (PageUp { rows }, Some(_)) => in_row(row.saturating_sub(rows.max(1))),
        (PageDown { rows }, Some(_)) => in_row(row.saturating_add(rows.max(1)).min(last_row)),
    })
}

#[cfg(test)]
mod tests {
    use super::{GridDirection::*, *};

    #[test]
    fn columns_fit_whole_tiles_and_interior_gaps() {
        assert_eq!(grid_columns(320.5, 100.0, 10.25), 3);
        assert_eq!(grid_columns(320.0, 100.0, 10.25), 2);
        assert_eq!(grid_columns(300.0, 100.0, 0.0), 3);
        assert_eq!(grid_columns(40.0, 100.0, 10.0), 1);
        assert_eq!(grid_columns(320.0, 0.0, 0.0), 1);
        assert_eq!(grid_columns(f32::NAN, 100.0, 10.0), 1);
    }

    #[test]
    fn arrow_keys_respect_rows_and_clamp_into_a_jagged_row() {
        for (start, dir, target) in [
            (3, Left, 2),
            (4, Left, 4),
            (3, Right, 3),
            (4, Right, 5),
            (9, Right, 9),
            (7, Up, 3),
            (3, Up, 3),
            (4, Down, 8),
            (7, Down, 9),
            (8, Down, 8),
            (9, Up, 5),
        ] {
            assert_eq!(grid_move(Some(start), 10, 4, dir), Some(target), "{dir:?}");
        }
    }

    #[test]
    fn page_keys_move_by_visible_rows_and_home_end_span_the_grid() {
        for (start, dir, target) in [
            (6, PageDown { rows: 2 }, 14),
            (14, PageUp { rows: 2 }, 6),
            (6, PageDown { rows: usize::MAX }, 17),
            (17, PageUp { rows: usize::MAX }, 1),
            (6, PageDown { rows: 0 }, 10),
            (6, Home, 0),
            (6, End, 17),
        ] {
            assert_eq!(grid_move(Some(start), 18, 4, dir), Some(target), "{dir:?}");
        }
    }

    #[test]
    fn empty_single_and_unfocused_grids_navigate_safely() {
        for (dir, first_move) in [
            (Up, 9),
            (Down, 0),
            (Left, 9),
            (Right, 0),
            (Home, 0),
            (End, 9),
            (PageUp { rows: 2 }, 9),
            (PageDown { rows: 2 }, 0),
        ] {
            assert_eq!(grid_move(None, 0, 4, dir), None, "{dir:?}");
            assert_eq!(grid_move(Some(0), 1, 0, dir), Some(0), "{dir:?}");
            assert_eq!(grid_move(None, 10, 4, dir), Some(first_move), "{dir:?}");
        }
        assert_eq!(grid_move(Some(10), 10, 4, Down), Some(0));
    }

    #[test]
    fn density_steps_clamp_and_report_scale_relative_to_default() {
        assert_eq!(ViewMode::default(), ViewMode::Details);
        let density = GridDensity::default();
        assert_eq!(density.tile_px(), 128);
        assert_eq!(density.percentage(), 100);
        assert_eq!(density.stepped(16).tile_px(), 144);
        assert_eq!(density.stepped(-16).percentage(), 88);
        assert_eq!(density.stepped(i16::MIN).tile_px(), 88);
        assert_eq!(density.stepped(i16::MAX).tile_px(), 220);
        assert_eq!(GridDensity::from_tile_px(0).stepped(-1).tile_px(), 88);
        assert_eq!(
            GridDensity::from_tile_px(u16::MAX).stepped(1).tile_px(),
            220
        );
    }
}
