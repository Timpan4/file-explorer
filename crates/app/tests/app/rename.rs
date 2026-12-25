//! Inline rename driven through real key and pointer events in a headless window:
//! F2, typing, Enter, Escape, clicks, focus loss, and Ctrl+Shift+N, with the result
//! checked on disk.

use file_explorer::Workspace;
use file_explorer::pane::{LiveRefresh, Pane, PaneEvent};
use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Focusable as _, MouseButton, Point,
    TestAppContext, Window, WindowBounds, WindowOptions, point, px, size,
};

/// Height of one list row (`file_list::ROW_HEIGHT`).
const ROW_HEIGHT: f32 = 26.0;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    dir: PathBuf,
    window: AnyWindowHandle,
    pane: Entity<Pane>,
    failures: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext, files: &[&str], folders: &[&str]) -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = temp.path().canonicalize().expect("canonical temp dir");
        for name in files {
            fs::write(dir.join(name), name).expect("write fixture file");
        }
        for name in folders {
            fs::create_dir(dir.join(name)).expect("create fixture folder");
        }

        cx.update(|cx| {
            file_explorer::init(cx);
            cx.set_global(LiveRefresh(false));
        });
        let start = dir.clone();
        let open_task = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(960.), px(600.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Workspace::new(start, window, cx))
            })
        });
        let (window, workspace) = cx
            .foreground_executor()
            .block_test(open_task)
            .expect("open test window");
        // GPUI reports blur only for an active window.
        cx.update_window(window, |_, window, _| window.activate_window())
            .expect("test window open");
        cx.run_until_parked();

        let failures = Rc::new(RefCell::new(Vec::new()));
        let pane = cx.update(|cx| {
            let pane = workspace.read(cx).active_pane(cx);
            let sink = failures.clone();
            cx.subscribe(&pane, move |_, event, _| {
                if let PaneEvent::Failed(message) = event {
                    sink.borrow_mut().push(message.clone());
                }
            })
            .detach();
            pane
        });
        Self {
            _temp: temp,
            dir,
            window,
            pane,
            failures,
        }
    }

    fn act<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&Entity<Pane>, &mut Window, &mut App) -> R,
    ) -> R {
        let result = cx
            .update_window(self.window, |_, window, cx| f(&self.pane, window, cx))
            .expect("test window open");
        cx.run_until_parked();
        result
    }

    fn names_on_disk(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.dir)
            .expect("read fixture dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into()
            })
            .collect();
        names.sort();
        names
    }
}

fn put_cursor_on(pane: &Entity<Pane>, name: &str, cx: &mut App) {
    pane.update(cx, |pane, cx| {
        let position = pane
            .rows()
            .iter()
            .position(|&entry| pane.entries()[entry as usize].name == name)
            .expect("entry is listed");
        pane.move_cursor_to(position, false, cx);
    });
}

fn editor_state(pane: &Entity<Pane>, cx: &App) -> Option<(String, std::ops::Range<usize>)> {
    let pane = pane.read(cx);
    let input = pane.rename_input(pane.renaming()?)?.read(cx);
    Some((input.value().to_string(), input.selected_range()))
}

fn cursor_name(pane: &Entity<Pane>, cx: &App) -> Option<String> {
    let pane = pane.read(cx);
    let entry = pane.selection().cursor()?;
    Some(pane.entries()[entry as usize].name.clone())
}

fn dir_of(pane: &Entity<Pane>, cx: &App) -> PathBuf {
    pane.read(cx).dir().to_path_buf()
}

#[gpui_kit::test]
fn f2_typing_and_enter_renames_the_file_keeping_its_extension(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        assert_eq!(
            editor_state(pane, cx),
            Some(("notes.txt".into(), 0..5)),
            "F2 opens the editor with the stem selected"
        );
        window.input("todo", cx);
        window.press("enter", cx);
    });

    assert_eq!(fixture.names_on_disk(), ["todo.txt"]);
    fixture.act(cx, |pane, window, cx| {
        assert_eq!(pane.read(cx).renaming(), None);
        assert_eq!(cursor_name(pane, cx).as_deref(), Some("todo.txt"));
        assert!(pane.read(cx).focus.is_focused(window), "the list has focus");
    });
    assert!(fixture.failures.borrow().is_empty());
}

#[gpui_kit::test]
fn escape_cancels_rename_and_keeps_the_selection(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        window.input("changed", cx);
        window.press("escape", cx);

        assert_eq!(pane.read(cx).renaming(), None);
        // The list's own Escape (clear selection) must not also run.
        assert_eq!(cursor_name(pane, cx).as_deref(), Some("notes.txt"));
        assert!(pane.read(cx).focus.is_focused(window), "the list has focus");
    });
    assert_eq!(fixture.names_on_disk(), ["notes.txt"]);
}

#[gpui_kit::test]
fn escape_after_enter_does_not_hide_the_running_rename(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    // Separate updates without running tasks in between, so Enter's event lands and
    // the filesystem rename is still pending when Escape arrives.
    let press = |cx: &mut TestAppContext, keys: &[&str]| {
        cx.update_window(fixture.window, |_, window, cx| {
            for key in keys {
                window.press(key, cx);
            }
        })
        .expect("test window open");
    };
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        window.input("todo", cx);
    });
    press(cx, &["enter"]);
    press(cx, &["escape"]);
    cx.update(|cx| {
        assert_eq!(
            fixture.pane.read(cx).renaming(),
            Some("notes.txt"),
            "the editor stays while the rename runs"
        );
    });
    cx.run_until_parked();

    assert_eq!(fixture.names_on_disk(), ["todo.txt"]);
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(pane.read(cx).renaming(), None);
        assert_eq!(cursor_name(pane, cx).as_deref(), Some("todo.txt"));
    });
    assert!(fixture.failures.borrow().is_empty());
}

#[gpui_kit::test]
fn enter_in_a_folder_rename_does_not_open_the_folder(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &[], &["photos.2024"]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "photos.2024", cx);
        window.press("f2", cx);
        assert_eq!(
            editor_state(pane, cx),
            Some(("photos.2024".into(), 0..11)),
            "folders select the whole name"
        );
        window.input("pictures", cx);
        window.press("enter", cx);
    });

    assert_eq!(fixture.names_on_disk(), ["pictures"]);
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(dir_of(pane, cx), fixture.dir, "Enter did not navigate");
    });
}

#[gpui_kit::test]
fn backspace_at_the_start_of_the_editor_does_not_go_up(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        window.press("home", cx);
        window.press("backspace", cx);
        window.press("up", cx);
        window.press("f2", cx);
    });
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(dir_of(pane, cx), fixture.dir, "Backspace did not go up");
        assert_eq!(
            editor_state(pane, cx).map(|(value, _)| value).as_deref(),
            Some("notes.txt"),
            "the editor is still open on the same entry"
        );
    });
    assert_eq!(fixture.names_on_disk(), ["notes.txt"]);
}

#[gpui_kit::test]
fn rename_collision_reports_and_keeps_the_editor_open(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["a.txt", "b.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "a.txt", cx);
        window.press("f2", cx);
        window.input("b", cx);
        window.press("enter", cx);
    });

    assert_eq!(fixture.names_on_disk(), ["a.txt", "b.txt"]);
    let failures = fixture.failures.borrow().clone();
    assert_eq!(failures.len(), 1, "one failure reported: {failures:?}");
    assert!(
        failures[0].contains("a.txt") && failures[0].contains("already exists"),
        "the message names the entry and the cause: {}",
        failures[0]
    );
    fixture.act(cx, |pane, window, cx| {
        assert_eq!(pane.read(cx).renaming(), Some("a.txt"));
        assert_eq!(
            editor_state(pane, cx).map(|(value, _)| value).as_deref(),
            Some("b.txt"),
            "the typed text is kept"
        );
        let input = pane.read(cx).rename_input("a.txt").expect("editor").clone();
        assert!(
            input.read(cx).focus_handle(cx).is_focused(window),
            "the editor keeps focus"
        );
    });
}

#[gpui_kit::test]
fn focus_loss_commits_the_rename(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        window.input("draft", cx);
    });
    // A separate update: the editor's blur listener activates after the update that
    // created it, as it would between two user events.
    fixture.act(cx, |pane, window, cx| {
        let list = pane.read(cx).focus.clone();
        window.focus(&list, cx);
        // Blur is detected when the next frame is drawn.
        window.render_frame(cx);
    });
    assert_eq!(fixture.names_on_disk(), ["draft.txt"]);
    fixture.act(cx, |pane, _, cx| assert_eq!(pane.read(cx).renaming(), None));
}

#[gpui_kit::test]
fn unchanged_or_empty_names_cancel(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "notes.txt", cx);
        window.press("f2", cx);
        window.press("enter", cx);
    });
    // Input events reach the pane once the window update ends.
    fixture.act(cx, |pane, window, cx| {
        assert_eq!(pane.read(cx).renaming(), None, "unchanged name closes");
        assert!(pane.read(cx).focus.is_focused(window), "the list has focus");
        window.press("f2", cx);
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
    });
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(pane.read(cx).renaming(), None, "empty name closes");
    });
    assert_eq!(fixture.names_on_disk(), ["notes.txt"]);
    assert!(fixture.failures.borrow().is_empty());
}

#[gpui_kit::test]
fn new_folder_starts_rename_on_the_created_folder(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["notes.txt"], &[]);
    fixture.act(cx, |_, window, cx| window.press("ctrl-shift-n", cx));
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(pane.read(cx).renaming(), Some("New folder"));
        assert_eq!(
            editor_state(pane, cx),
            Some(("New folder".into(), 0..10)),
            "the whole folder name is selected"
        );
    });
    fixture.act(cx, |_, window, cx| {
        window.input("Projects", cx);
        window.press("enter", cx);
    });
    assert_eq!(fixture.names_on_disk(), ["Projects", "notes.txt"]);
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(cursor_name(pane, cx).as_deref(), Some("Projects"));
        assert_eq!(dir_of(pane, cx), fixture.dir);
    });
}

#[gpui_kit::test]
fn clicking_another_row_commits_and_keeps_the_click(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &["a.txt", "b.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "a.txt", cx);
        window.press("f2", cx);
        window.input("c", cx);
    });
    fixture.act(cx, |_, window, cx| {
        // The b.txt row sits directly below the editor on the a.txt row.
        let below = window.find("rename-input").bounds().center() + point(px(0.), px(ROW_HEIGHT));
        window.pointer_down(below, MouseButton::Left, cx);
        window.pointer_up(below, MouseButton::Left, cx);
    });

    assert_eq!(fixture.names_on_disk(), ["b.txt", "c.txt"]);
    fixture.act(cx, |pane, window, cx| {
        assert_eq!(pane.read(cx).renaming(), None);
        assert_eq!(
            cursor_name(pane, cx).as_deref(),
            Some("b.txt"),
            "the clicked row stays selected"
        );
        assert!(pane.read(cx).focus.is_focused(window), "the list has focus");
    });
}

#[gpui_kit::test]
fn double_click_inside_the_editor_does_not_open_the_folder(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &[], &["photos"]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, "photos", cx);
        window.press("f2", cx);
    });
    fixture.act(cx, |_, window, cx| window.double_click("rename-input", cx));
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(dir_of(pane, cx), fixture.dir, "the folder did not open");
        assert_eq!(pane.read(cx).renaming(), Some("photos"));
    });
    assert_eq!(fixture.names_on_disk(), ["photos"]);
}

#[gpui_kit::test]
fn edge_whitespace_in_an_existing_name_is_not_a_change(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, &[" padded.txt"], &[]);
    fixture.act(cx, |pane, window, cx| {
        put_cursor_on(pane, " padded.txt", cx);
        window.press("f2", cx);
        window.press("enter", cx);
    });
    assert_eq!(fixture.names_on_disk(), [" padded.txt"]);
    fixture.act(cx, |pane, _, cx| assert_eq!(pane.read(cx).renaming(), None));
    assert!(fixture.failures.borrow().is_empty());
}
