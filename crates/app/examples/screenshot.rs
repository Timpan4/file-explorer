//! Renders the workspace offscreen and writes a PNG, so the UI can be reviewed without
//! capturing the desktop.
//!
//! cargo run -p file-explorer --example screenshot -- <dir> <out.png> [options]
//!   --size WxH       window size in logical pixels (default 960x720)
//!   --scale F        device scale factor (default 1)
//!   --light          light theme (default dark)
//!   --select N       select N rows starting at the second row
//!   --filter TEXT    type TEXT into the filter
//!   --split          open a second panel
//!   --rename         start renaming the cursor row (the second row when nothing is selected)
//!   --batch-rename TEMPLATE  preview a batch rename (selects three rows from the
//!                            first by default, or N rows from the first with --select N)
//!   --batch-find TEXT        set the batch find value
//!   --batch-replace TEXT     set the batch replacement
//!   --batch-regex            interpret the batch find value as a regular expression
//!                            (each --batch-* flag opens the preview; without
//!                            --batch-rename it uses the {name} template)
//!   --visit DIR      navigate to DIR before the shot, so it lands in recent
//!                    folders (repeatable; the last visit stays open)
//!   --palette        open the command palette
//!   --query TEXT     type TEXT into the command palette
//!   --goto TEXT      open the GoTo bar with TEXT typed ("" shows recent folders)
//!   --inspector      show the inspector dock for the cursor row
//!   --grid           show the active panel as a grid, waiting for thumbnails to load
//!   --folder-sizes   show computed folder sizes in Details
//!   --folder-sizes-pending show Details before the folder size pass runs
//!   --column-widths M,T,S  set Details widths for Modified, Type, and Size
//!   --hover-at X,Y    move the offscreen pointer to logical pixel coordinates
//!   --search TEXT    open the recursive folder search and type TEXT into it, waiting
//!                    for the walk and ranking to settle
//!   --lock           lock the active tab, as Ctrl+Shift+L does
//!   --context-menu   open the context menu on the cursor row
//!   --menu-query TEXT
//!                    open the menu and type TEXT into its search field
//!   --menu-pin ID    pin the action with ID before opening the menu
//!   --glass          render as the live window does over a compositor without blur:
//!                    a translucent sheet over light and dark desktop quadrants

use file_explorer::Workspace;
use file_explorer::glass::{self, Backdrop};
use file_explorer::workspace::titlebar::SimulatedDecorations;
use file_explorer_core::state::ColumnWidths;
use file_explorer_core::{GridDensity, ViewMode, batch_rename::Rule};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Decorations, Entity, HeadlessAppContext, IntoElement,
    Keystroke, Modifiers, ParentElement as _, Render, Styled as _, Tiling, Window, base::Root,
    black, div, point, px, size, white,
};
use std::path::PathBuf;
use std::sync::Arc;

struct Options {
    dir: PathBuf,
    out: PathBuf,
    width: f32,
    height: f32,
    scale: f32,
    mode: ThemeMode,
    select: usize,
    filter: Option<String>,
    split: bool,
    rename: bool,
    batch_rename: Option<Rule>,
    visit: Vec<PathBuf>,
    palette: Option<String>,
    goto: Option<String>,
    inspector: bool,
    search: Option<String>,
    grid: bool,
    folder_sizes: Option<FolderSizes>,
    column_widths: Option<ColumnWidths>,
    hover_at: Option<(f32, f32)>,
    lock: bool,
    glass: bool,
    context_menu: Option<String>,
    menu_pin: Option<String>,
}

enum FolderSizes {
    Computed,
    Pending,
}

/// Stands in for the desktop behind a translucent window. The quadrants alternate
/// white and black, so the sidebar, the top band and a right-hand dock each cross
/// both, which is the hardest backdrop the sheet has to stay readable over.
struct Desktop {
    workspace: Entity<Workspace>,
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = |left, right| {
            div()
                .flex()
                .flex_1()
                .child(div().flex_1().bg(left))
                .child(div().flex_1().bg(right))
        };
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .child(row(white(), black()))
                    .child(row(black(), white())),
            )
            .child(self.workspace.clone())
    }
}

fn parse_options() -> Options {
    let mut args = std::env::args().skip(1);
    let usage = "usage: screenshot <dir> <out.png> [--size WxH] [--scale F] [--light] [--select N] [--filter TEXT] [--split] [--rename] [--batch-rename TEMPLATE] [--batch-find TEXT] [--batch-replace TEXT] [--batch-regex] [--visit DIR]... [--palette] [--query TEXT] [--goto TEXT] [--inspector] [--search TEXT] [--grid] [--folder-sizes|--folder-sizes-pending] [--lock] [--glass] [--context-menu] [--menu-query TEXT] [--menu-pin ID] [--column-widths M,T,S] [--hover-at X,Y]";
    let dir = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let mut options = Options {
        dir,
        out,
        width: 960.0,
        height: 720.0,
        scale: 1.0,
        mode: ThemeMode::Dark,
        select: 0,
        filter: None,
        split: false,
        rename: false,
        batch_rename: None,
        visit: Vec::new(),
        palette: None,
        goto: None,
        inspector: false,
        search: None,
        grid: false,
        folder_sizes: None,
        column_widths: None,
        hover_at: None,
        lock: false,
        glass: false,
        context_menu: None,
        menu_pin: None,
    };
    while let Some(flag) = args.next() {
        let mut value = || args.next().expect(usage);
        match flag.as_str() {
            "--size" => {
                let size = value();
                let (width, height) = size.split_once('x').expect(usage);
                options.width = width.parse().expect(usage);
                options.height = height.parse().expect(usage);
            }
            "--scale" => options.scale = value().parse().expect(usage),
            "--light" => options.mode = ThemeMode::Light,
            "--select" => options.select = value().parse().expect(usage),
            "--filter" => options.filter = Some(value()),
            "--split" => options.split = true,
            "--rename" => options.rename = true,
            "--batch-rename" => {
                options
                    .batch_rename
                    .get_or_insert_with(Rule::default)
                    .template = value()
            }
            "--batch-find" => options.batch_rename.get_or_insert_with(Rule::default).find = value(),
            "--batch-replace" => {
                options
                    .batch_rename
                    .get_or_insert_with(Rule::default)
                    .replace = value()
            }
            "--batch-regex" => options.batch_rename.get_or_insert_with(Rule::default).regex = true,
            "--visit" => options.visit.push(PathBuf::from(value())),
            "--palette" => options.palette = Some(options.palette.unwrap_or_default()),
            "--query" => options.palette = Some(value()),
            "--goto" => options.goto = Some(value()),
            "--inspector" => options.inspector = true,
            "--search" => options.search = Some(value()),
            "--grid" => options.grid = true,
            "--folder-sizes" => options.folder_sizes = Some(FolderSizes::Computed),
            "--folder-sizes-pending" => options.folder_sizes = Some(FolderSizes::Pending),
            "--column-widths" => {
                let columns = value();
                let parts: Vec<_> = columns.split(',').collect();
                let [modified, kind, size] = parts.as_slice() else {
                    panic!("{usage}");
                };
                options.column_widths = Some(ColumnWidths::new(
                    modified.parse().expect(usage),
                    kind.parse().expect(usage),
                    size.parse().expect(usage),
                ));
            }
            "--hover-at" => {
                let coordinates = value();
                let (x, y) = coordinates.split_once(',').expect(usage);
                let (x, y): (f32, f32) = (x.parse().expect(usage), y.parse().expect(usage));
                assert!(x.is_finite() && y.is_finite(), "{usage}");
                options.hover_at = Some((x, y));
            }
            "--lock" => options.lock = true,
            "--glass" => options.glass = true,
            "--context-menu" => {
                options.context_menu = Some(options.context_menu.unwrap_or_default())
            }
            "--menu-query" => options.context_menu = Some(value()),
            "--menu-pin" => {
                options.menu_pin = Some(value());
                options.context_menu = Some(options.context_menu.unwrap_or_default());
            }
            _ => panic!("{usage}"),
        }
    }
    options
}

/// Types `text` the way the keyboard does: one key press per character, carrying
/// the character as its text.
fn type_text(window: &mut Window, text: &str, cx: &mut App) {
    for ch in text.chars() {
        let key = ch.to_string();
        window.dispatch_keystroke(
            Keystroke {
                modifiers: Modifiers::default(),
                key: key.clone(),
                key_char: Some(key),
            },
            cx,
        );
    }
}

fn main() -> anyhow::Result<()> {
    let options = parse_options();
    let text_system = gpui_kit::platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );

    cx.update(|cx| {
        file_explorer::init(cx);
        // The live window is client-decorated, so its title bar carries the
        // window controls. The headless window cannot negotiate that itself.
        cx.set_global(SimulatedDecorations(Decorations::Client {
            tiling: Tiling::default(),
        }));
        Theme::change(options.mode, None, cx);
        if options.glass {
            glass::set_backdrop(Backdrop::Translucent, cx);
        }
    });

    let dir = options.dir.canonicalize()?;
    let mut workspace = None;
    let window = cx.open_window(size(px(options.width), px(options.height)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(dir, window, cx));
        workspace = Some(view.clone());
        let content: AnyView = if options.glass {
            cx.new(|_| Desktop { workspace: view }).into()
        } else {
            view.into()
        };
        cx.new(|cx| Root::new(content, window, cx))
    })?;
    let workspace = workspace.expect("window built the workspace");
    if options.scale != 1.0 {
        cx.simulate_window_scale_factor_change(window.into(), options.scale);
    }
    cx.run_until_parked();

    for dir in &options.visit {
        let dir = dir.canonicalize()?;
        cx.update(|cx| {
            let pane = workspace.read(cx).active_pane(cx);
            pane.update(cx, |pane, cx| pane.navigate(dir, cx));
        });
        cx.run_until_parked();
    }

    if options.split {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_action(Box::new(file_explorer::actions::ToggleSplit), cx);
        })?;
        cx.run_until_parked();
    }

    cx.update_window(window.into(), |_, window, cx| {
        if let Some(widths) = options.column_widths {
            workspace.update(cx, |workspace, cx| workspace.set_column_widths(widths, cx));
        }
        let panel = workspace.read(cx).active_panel().clone();
        if options.grid {
            panel.update(cx, |panel, cx| {
                panel.set_view_mode(ViewMode::Grid(GridDensity::default()), cx)
            });
        }
        if let Some(filter) = &options.filter {
            panel.update(cx, |panel, cx| panel.set_filter(filter, window, cx));
        }
    })?;
    cx.run_until_parked();
    cx.update(|cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| {
            // Batch rename needs two rows, so its selection starts at the first row.
            if options.batch_rename.is_some() {
                let last = options.select.checked_sub(1).unwrap_or(2);
                pane.move_cursor_to(0, false, cx);
                pane.move_cursor_to(last, true, cx);
            } else if options.select > 0 {
                pane.move_cursor_to(1, false, cx);
                pane.move_cursor_to(options.select, true, cx);
            }
        });
    });
    cx.run_until_parked();

    if options.inspector {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_action(Box::new(file_explorer::actions::ShowInspector), cx);
        })?;
        cx.run_until_parked();
    }

    if options.lock {
        cx.update_window(window.into(), |_, window, cx| {
            // Panel actions reach the panel only from its focus path, so focus its list first.
            let panel = workspace.read(cx).active_panel().clone();
            panel.update(cx, |panel, cx| panel.focus_list(window, cx));
            window.dispatch_action(Box::new(file_explorer::actions::ToggleTabLock), cx);
        })?;
        cx.run_until_parked();
    }

    if options.rename {
        cx.update_window(window.into(), |_, window, cx| {
            // The caret and selection paint only in an active window.
            window.activate_window();
            let pane = workspace.read(cx).active_pane(cx);
            pane.update(cx, |pane, cx| {
                if pane.selection().cursor().is_none() {
                    pane.move_cursor_to(1, false, cx);
                }
                pane.start_rename(window, cx);
            });
        })?;
        cx.run_until_parked();
    }

    if let Some(query) = &options.search {
        cx.update_window(window.into(), |_, window, cx| {
            // Key input reaches the search field only in an active window.
            window.activate_window();
            window.dispatch_action(Box::new(file_explorer::actions::OpenSearch), cx);
        })?;
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            type_text(window, query, cx);
        })?;
        // The walk and the ranks it starts are background tasks; the test
        // dispatcher runs them, and everything they start, before parking.
        cx.run_until_parked();
    }

    if let Some(query) = &options.context_menu {
        cx.update_window(window.into(), |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |workspace, cx| {
                if let Some(id) = &options.menu_pin {
                    workspace.set_pinned_actions(
                        file_explorer_core::menu::PinnedActions::from_ids([id.clone()]),
                        cx,
                    );
                }
                workspace.active_panel().update(cx, |panel, cx| {
                    panel.focus_list(window, cx);
                });
            });
            window.dispatch_action(Box::new(file_explorer::actions::OpenContextMenu), cx);
        })?;
        cx.run_until_parked();
        cx.capture_screenshot(window.into())?;
        cx.update_window(window.into(), |_, window, cx| type_text(window, query, cx))?;
        cx.run_until_parked();
    }

    cx.update_window(window.into(), |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            if let Some(query) = &options.palette {
                workspace.toggle_palette(query, window, cx);
            }
            if let Some(query) = &options.goto {
                workspace.toggle_goto(query, window, cx);
            }
        })
    })?;
    if let Some(rule) = options.batch_rename.clone() {
        cx.update_window(window.into(), |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |workspace, cx| {
                workspace.open_batch_rename(rule, window, cx)
            });
        })?;
        cx.run_until_parked();
    }
    if options.grid {
        // Tiles request their thumbnails while they render, so draw until a frame
        // starts no decode, letting each round of decodes finish in between.
        let panel = cx.update(|cx| workspace.read(cx).active_panel().clone());
        loop {
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?;
            if cx.update(|cx| panel.read(cx).thumbnails().read(cx).pending()) == 0 {
                break;
            }
        }
    }

    // One pass renders the overlay; the next settles reads it started and the
    // layout that depends on its first frame.
    for _ in 0..2 {
        cx.run_until_parked();
        cx.capture_screenshot(window.into())?;
    }

    // Hover settles before folder sizes start, so a pending capture stays pending.
    if let Some((x, y)) = options.hover_at {
        cx.update_window(window.into(), |_, window, cx| {
            window.simulate_mouse_move(point(px(x), px(y)), cx);
        })?;
        cx.run_until_parked();
    }

    if let Some(folder_sizes) = options.folder_sizes {
        cx.update(|cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.set_show_folder_sizes(true, cx)
            })
        });
        match folder_sizes {
            FolderSizes::Computed => cx.run_until_parked(),
            FolderSizes::Pending => {
                cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
            }
        }
    }

    let image = cx.capture_screenshot(window.into())?;
    image.save(&options.out)?;
    println!(
        "wrote {} ({}x{})",
        options.out.display(),
        image.width(),
        image.height()
    );
    Ok(())
}
