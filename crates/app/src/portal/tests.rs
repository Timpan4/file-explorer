use super::bus::{Reply, Request};
use super::options::{Dict, Filter, Mode, Options};
use super::picker::Picker;
use file_explorer_core::clipboard_formats::file_uri;
use futures::channel::oneshot;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, base::Root};
use std::fs;
use std::path::Path;
use zbus::{OwnedVariant, Variant};

struct Running {
    picker: Entity<Picker>,
    cancel: async_channel::Sender<()>,
    receiver: oneshot::Receiver<Reply>,
}

fn present<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    mode: Mode,
    mut options: Dict,
) -> (Running, &'a mut VisualTestContext) {
    let mut folder = dir.as_os_str().as_encoded_bytes().to_vec();
    folder.push(0);
    options.insert(
        "current_folder".into(),
        OwnedVariant::try_from(Variant::from(folder)).unwrap(),
    );
    let options = Options::parse(
        mode,
        "org.test".into(),
        String::new(),
        "Choose".into(),
        options,
    )
    .unwrap();
    let (reply, receiver) = oneshot::channel();
    let (sender, cancel) = async_channel::bounded(1);
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::actions::bind_picker(cx);
    });
    let mut picker = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            Picker::new(
                Request {
                    options,
                    cancel,
                    ready: oneshot::channel().0,
                    closed: Default::default(),
                    reply,
                },
                window,
                cx,
            )
        });
        picker = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    (
        Running {
            picker: picker.unwrap(),
            receiver,
            cancel: sender,
        },
        cx,
    )
}

#[gpui_kit::test]
async fn open_multiple_exact_filter_choices_and_access(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("subfolder")).unwrap();
    for file in ["a.txt", "b c.txt", "a.png", ".hidden.txt"] {
        fs::write(dir.join(file), "x").unwrap();
    }
    let mut options = Dict::new();
    options.insert("multiple".into(), true.into());
    let selected: Filter = ("Text".into(), vec![(0, "*.txt".into())]);
    let filters = vec![
        ("Images".to_owned(), vec![(1u32, "image/*".to_owned())]),
        selected.clone(),
    ];
    options.insert(
        "filters".into(),
        OwnedVariant::try_from(Variant::from(filters)).unwrap(),
    );
    options.insert(
        "current_filter".into(),
        OwnedVariant::try_from(Variant::from(selected.clone())).unwrap(),
    );
    let choices = vec![("toggle", "Extra", Vec::<(&str, &str)>::new(), "false")];
    options.insert(
        "choices".into(),
        OwnedVariant::try_from(Variant::from(choices)).unwrap(),
    );
    let (mut run, cx) = present(cx, dir, Mode::Open, options);
    cx.update(|_, cx| assert_eq!(run.picker.read(cx).rows.len(), 3));
    cx.update(|_, cx| run.picker.update(cx, |p, _| p.validating = true));
    let previous = cx.update(|_, cx| run.picker.read(cx).options.writable);
    cx.simulate_keystrokes("alt-f alt-w alt-c down ctrl-a");
    cx.update(|_, cx| {
        run.picker.update(cx, |p, _| {
            assert_eq!(p.options.writable, previous);
            assert!(p.selection.is_empty());
            assert_eq!(p.options.selected_filter, 1);
            p.validating = false;
        })
    });
    cx.simulate_keystrokes("ctrl-a alt-c alt-w enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().expect("a reply");
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        vec![
            file_uri(&dir.join("a.txt")).unwrap(),
            file_uri(&dir.join("b c.txt")).unwrap()
        ]
    );
    assert_eq!(
        Filter::try_from(result.remove("current_filter").unwrap()).unwrap(),
        selected
    );
    assert_eq!(
        Vec::<(String, String)>::try_from(result.remove("choices").unwrap()).unwrap(),
        vec![("toggle".into(), "true".into())]
    );
    assert!(bool::try_from(result.remove("writable").unwrap()).unwrap());
}

#[gpui_kit::test]
async fn saving_needs_an_explicit_replace_and_leaves_the_file_alone(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("existing");
    fs::write(&path, "old").unwrap();
    let mut options = Dict::new();
    options.insert(
        "current_name".into(),
        OwnedVariant::try_from(Variant::from("existing")).unwrap(),
    );
    let (mut run, cx) = present(cx, temp.path(), Mode::Save, options);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(run.receiver.try_recv().unwrap().is_none());
    cx.update(|_, cx| {
        let p = run.picker.read(cx);
        assert_eq!(p.name.read(cx).value().as_str(), "existing");
        assert_eq!(
            p.confirm.as_ref().map(|o| o.path.clone()),
            Some(path.clone()),
            "pending {} loading {} status {}",
            p.validating,
            p.loading,
            p.message
        );
    });
    fs::rename(&path, temp.path().join("first")).unwrap();
    fs::write(&path, b"replacement").unwrap();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        run.receiver.try_recv().unwrap().is_none(),
        "approval cannot transfer to another file"
    );
    cx.update(|_, cx| assert!(run.picker.read(cx).confirm.is_some()));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        vec![file_uri(&path).unwrap()]
    );
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    assert_eq!(fs::read(temp.path().join("first")).unwrap(), b"old");
}

#[gpui_kit::test]
async fn cancellation_closes_the_picker(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (mut run, cx) = present(cx, temp.path(), Mode::Open, Dict::new());
    run.cancel.try_send(()).unwrap();
    cx.run_until_parked();
    let (status, result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 1);
    assert!(result.is_empty());
}

#[gpui_kit::test]
async fn save_many_in_a_selected_folder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a.txt"), "old").unwrap();
    let files = vec![b"a.txt\0".to_vec(), b"b\0".to_vec()];
    let mut options = Dict::new();
    options.insert(
        "files".into(),
        OwnedVariant::try_from(Variant::from(files)).unwrap(),
    );
    let (mut run, cx) = present(cx, temp.path(), Mode::SaveMany, options);
    cx.simulate_keystrokes("down ctrl-enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        vec![
            file_uri(&folder.join("a (1).txt")).unwrap(),
            file_uri(&folder.join("b")).unwrap()
        ]
    );
}

#[gpui_kit::test]
async fn open_by_typing_a_full_path_in_the_location_field(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("typed.txt");
    fs::write(&path, "example").unwrap();
    let (mut run, cx) = present(cx, temp.path(), Mode::Open, Dict::new());
    cx.simulate_keystrokes("ctrl-l");
    cx.simulate_input(path.to_str().unwrap());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        vec![file_uri(&path).unwrap()]
    );
}

#[gpui_kit::test]
async fn location_cannot_accept_a_file_during_folder_creation(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("existing.txt");
    fs::write(&path, "same").unwrap();
    let (mut run, cx) = present(cx, dir.path(), Mode::Open, Dict::new());
    cx.simulate_keystrokes("ctrl-shift-n ctrl-l");
    cx.run_until_parked();
    cx.update(|w, cx| {
        run.picker.update(cx, |p, cx| {
            assert!(p.creating && !p.address.focus_handle(cx).is_focused(w));
            p.address.update(cx, |input, cx| {
                input.set_value(path.display().to_string(), w, cx);
                input.focus(w, cx);
            });
            p.submit_input(w, cx);
            assert!(!p.validating);
        })
    });
    cx.run_until_parked();
    assert!(run.receiver.try_recv().unwrap().is_none());
    assert_eq!(fs::read(path).unwrap(), b"same");
    run.cancel.try_send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(run.receiver.try_recv().unwrap().unwrap().0, 1);
}

#[gpui_kit::test]
async fn closing_a_queued_create_waits_for_the_worker_and_skips_the_folder(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{Decorations, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Tiling};
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        cx.set_global(crate::workspace::titlebar::SimulatedDecorations(
            Decorations::Client {
                tiling: Tiling::default(),
            },
        ))
    });
    let (mut run, cx) = present(cx, dir.path(), Mode::Open, Dict::new());
    cx.simulate_keystrokes("ctrl-shift-n");
    cx.simulate_input("cancel-me");
    cx.run_until_parked();
    let position = cx
        .debug_bounds("window-close")
        .expect("client close button")
        .center();
    cx.update(|window, cx| {
        run.picker.update(cx, |picker, cx| {
            assert!(picker.creating);
            picker.accept(false, window, cx);
            assert!(picker.validating);
        });
        let button = MouseButton::Left;
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        assert!(run.receiver.try_recv().unwrap().is_none());
    });
    cx.run_until_parked();
    assert_eq!(run.receiver.try_recv().unwrap().unwrap().0, 1);
    assert!(!dir.path().join("cancel-me").exists());
}

#[gpui_kit::test]
async fn saving_an_unchanged_native_name_preserves_its_bytes(cx: &mut TestAppContext) {
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp
        .path()
        .join(std::ffi::OsStr::from_bytes(b"part-\xff.txt"));
    let mut name = path.as_os_str().as_bytes().to_vec();
    name.push(0);
    let mut options = Dict::new();
    options.insert(
        "current_file".into(),
        OwnedVariant::try_from(Variant::from(name)).unwrap(),
    );
    let (mut run, cx) = present(cx, temp.path(), Mode::Save, options);
    cx.update(|_, cx| {
        assert_eq!(
            run.picker.read(cx).name.read(cx).value().as_str(),
            "part-�.txt"
        )
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        [file_uri(&path).unwrap()]
    );
    assert!(!path.exists());
}

#[gpui_kit::test]
async fn a_changed_name_cannot_accept_a_stale_replace_check(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("old"), b"keep").unwrap();
    let mut options = Dict::new();
    options.insert(
        "current_name".into(),
        OwnedVariant::try_from(Variant::from("old")).unwrap(),
    );
    let (mut run, cx) = present(cx, dir.path(), Mode::Save, options);
    cx.update(|w, cx| {
        run.picker.update(cx, |p, cx| {
            p.accept(false, w, cx);
            assert!(p.validating);
            p.name
                .update(cx, |name, cx| name.set_value("edited", w, cx));
        });
    });
    cx.run_until_parked();
    assert!(run.receiver.try_recv().unwrap().is_none());
    cx.update(|_, cx| assert!(run.picker.read(cx).confirm.is_none()));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        [file_uri(&dir.path().join("edited")).unwrap()]
    );
    assert_eq!(fs::read(dir.path().join("old")).unwrap(), b"keep");
}

#[test]
fn closing_after_creation_commits_reports_dismissal_instead_of_cancellation() {
    let lifetime = super::bus::Lifetime::default();
    let dir = tempfile::tempdir().unwrap();
    assert!(lifetime.begin_create());
    lifetime.close();
    assert!(file_explorer_fs::chooser::new_folder(dir.path(), "committed".as_ref()).is_ok());
    assert_eq!(lifetime.finish_validation(), Some(2));
    assert!(dir.path().join("committed").is_dir());
    assert!(!lifetime.begin_create());
    let early = super::bus::Lifetime::default();
    early.close();
    assert!(!early.begin_create());
    assert_eq!(early.finish_validation(), Some(1));
}

#[gpui_kit::test]
async fn a_changed_name_cannot_accept_a_stale_new_file_result(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = Dict::new();
    options.insert(
        "current_name".into(),
        OwnedVariant::try_from(Variant::from("old")).unwrap(),
    );
    let (mut run, cx) = present(cx, dir.path(), Mode::Save, options);
    cx.update(|w, cx| {
        run.picker.update(cx, |p, cx| {
            p.accept(false, w, cx);
            assert!(p.validating);
            p.name
                .update(cx, |name, cx| name.set_value("edited", w, cx));
        });
    });
    cx.run_until_parked();
    assert!(run.receiver.try_recv().unwrap().is_none());
    cx.update(|_, cx| assert!(run.picker.read(cx).confirm.is_none()));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (status, mut result) = run.receiver.try_recv().unwrap().unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        Vec::<String>::try_from(result.remove("uris").unwrap()).unwrap(),
        [file_uri(&dir.path().join("edited")).unwrap()]
    );
    assert!(!dir.path().join("old").exists());
}
