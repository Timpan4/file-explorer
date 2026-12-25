//! All app integration tests, in one binary. Every extra test target links another
//! copy of GPUI, so add a module here instead of a file in `tests/`.
//!
//! Run one module with `cargo test -p file-explorer --test app rename::`.

#[path = "../common/archive_fixture.rs"]
mod archive_fixture;

mod archive;
mod async_reproject;
mod batch_rename;
mod column_resize;
mod columns;
mod context_actions;
mod context_menu_search;
mod drag_drop;
mod e2e_workflow;
mod file_ops;
mod folder_sizes;
mod glass;
mod grid_view;
mod inspector;
mod motion;
mod native_clipboard;
mod overlays;
mod path_identity;
mod persistence;
mod rename;
mod search;
mod toolbar_tabs;
mod ui;
mod workspace_polish;
