//! Pure explorer model. No IO lives here: `file-explorer-fs` produces entries and
//! the GPUI app renders the view this crate computes.

mod entry;
mod history;
mod natural;
mod projection;
mod selection;

pub use entry::{Entry, EntryKind, Metadata};
pub use history::History;
pub use natural::natural_cmp;
pub use projection::{SortDirection, SortField, SortSpec, project};
pub use selection::Selection;
