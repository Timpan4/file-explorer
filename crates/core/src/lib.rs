//! Pure explorer model. No IO lives here: `file-explorer-fs` produces entries and
//! the GPUI app renders the view this crate computes.

pub mod batch_rename;
pub mod clipboard_formats;
mod entry;
pub mod file_ops;
pub mod file_type;
mod fuzzy;
mod goto;
mod history;
pub mod layout;
pub mod menu;
mod natural;
mod projection;
pub mod search;
mod selection;
pub mod state;
pub mod view_mode;

pub use entry::{DirSize, Entry, EntryKind, Metadata};
pub use file_ops::{
    ConflictChoice, ConflictPolicy, ConflictResolution, ItemOutcome, ItemReport, TransferKind,
    TransferProgress, TransferRequest, TransferSummary, keep_both_name,
};
pub use file_type::{TypeLabel, describe_entry_type, type_label};
pub use fuzzy::{fuzzy_rank, fuzzy_score};
pub use goto::{
    PathQuery, RecentFolders, accept_completion, display_path, parse_path_query, rank_completions,
    typeable_path,
};
pub use history::History;
pub use natural::natural_cmp;
pub use projection::{SortDirection, SortField, SortSpec, View, project};
pub use search::{SearchCandidate, SearchHit, SearchQuery, rank_hits};
pub use selection::Selection;
pub use state::{
    Bookmark, PanelSnapshot, SavedViewMode, SessionSnapshot, TabSnapshot, add_bookmark,
    move_bookmark, remove_bookmark,
};
pub use view_mode::{GridDensity, GridDirection, ViewMode, grid_columns, grid_move};
