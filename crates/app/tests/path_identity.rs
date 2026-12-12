//! Two Linux filenames that display the same: one with an invalid UTF-8 byte, one with
//! a literal U+FFFD. Selection, refresh, target paths, and rename must each reach the
//! exact entry picked, never its look-alike.
#![cfg(unix)]

use file_explorer::Workspace;
use file_explorer::pane::{LiveRefresh, Pane, PaneEvent};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, TestAppContext, Window,
    WindowBounds, WindowOptions, px, size,
};
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt as _;
use std::path::PathBuf;
use std::rc::Rc;
use tempfile::TempDir;

fn invalid_name() -> OsString {
    OsString::from_vec(b"bad\xff.txt".to_vec())
}

fn replacement_name() -> OsString {
    OsString::from("bad\u{FFFD}.txt")
}

struct Fixture {
    _temp: TempDir,
    dir: PathBuf,
    window: AnyWindowHandle,
    pane: Entity<Pane>,
    failures: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = temp.path().canonicalize().expect("canonical temp dir");
        fs::write(dir.join(invalid_name()), "invalid").expect("write invalid-UTF-8 file");
        fs::write(dir.join(replacement_name()), "replacement").expect("write U+FFFD file");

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

    fn read_on_disk(&self, name: &OsStr) -> Option<String> {
        fs::read_to_string(self.dir.join(name)).ok()
    }
}

fn put_cursor_on(pane: &Entity<Pane>, raw_name: &OsStr, cx: &mut App) {
    pane.update(cx, |pane, cx| {
        let position = pane
            .rows()
            .iter()
            .position(|&entry| pane.entries()[entry as usize].raw_name == raw_name)
            .expect("entry is listed");
        pane.move_cursor_to(position, false, cx);
    });
}

/// Selects `target`, refreshes, then renames it, checking every step reaches only
/// `target` and leaves `other` alone.
fn actions_reach_only(target: OsString, other: OsString, cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    let target_path = fixture.dir.join(&target);
    let target_contents = fixture.read_on_disk(&target).expect("target exists");
    let other_contents = fixture.read_on_disk(&other).expect("other exists");

    fixture.act(cx, |pane, _, cx| {
        let entries = pane.read(cx).entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, entries[1].name, "the names display alike");

        let before = pane.read(cx).revision();
        put_cursor_on(pane, &target, cx);
        let pane = pane.read(cx);
        assert!(pane.revision() > before, "selecting bumps the revision");
        assert_eq!(pane.selected_paths(), std::slice::from_ref(&target_path));
        assert_eq!(pane.active_target_path(), Some(target_path.clone()));
    });

    fixture.act(cx, |pane, _, cx| {
        pane.update(cx, |pane, cx| pane.refresh(cx))
    });
    fixture.act(cx, |pane, _, cx| {
        let pane = pane.read(cx);
        assert_eq!(
            pane.selected_paths(),
            std::slice::from_ref(&target_path),
            "after refresh"
        );
        assert_eq!(pane.active_target_path(), Some(target_path.clone()));
    });

    fixture.act(cx, |pane, window, cx| {
        window.press("f2", cx);
        assert!(pane.read(cx).rename_input(&target).is_some());
        assert!(pane.read(cx).rename_input(&other).is_none());
        window.input("renamed", cx);
        window.press("enter", cx);
    });

    assert!(
        fixture.failures.borrow().is_empty(),
        "{:?}",
        fixture.failures
    );
    let renamed = OsString::from("renamed.txt");
    assert_eq!(fixture.read_on_disk(&target), None, "target was renamed");
    assert_eq!(fixture.read_on_disk(&renamed), Some(target_contents));
    assert_eq!(fixture.read_on_disk(&other), Some(other_contents));
    fixture.act(cx, |pane, _, cx| {
        assert_eq!(
            pane.read(cx).active_target_path(),
            Some(fixture.dir.join(&renamed)),
            "the cursor follows the renamed entry"
        );
    });
}

#[gpui_kit::test]
fn actions_reach_only_the_invalid_utf8_file(cx: &mut TestAppContext) {
    actions_reach_only(invalid_name(), replacement_name(), cx);
}

#[gpui_kit::test]
fn actions_reach_only_the_replacement_character_file(cx: &mut TestAppContext) {
    actions_reach_only(replacement_name(), invalid_name(), cx);
}
