//! Run one test with a private HOME before the Trash library caches its paths.
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn child(test: &str) -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "--exact" || args.next()? != test {
        return None;
    }
    // A caller's environment alone must never select the destructive branch.
    let stdin = Path::new("/proc/self/fd/0");
    if !stdin.is_dir() {
        return None;
    }
    let root = stdin.canonicalize().unwrap();
    let env_path = |key| {
        PathBuf::from(std::env::var_os(key).unwrap())
            .canonicalize()
            .unwrap()
    };
    assert_eq!(std::env::current_dir().unwrap(), root);
    assert_eq!(env_path("HOME"), root);
    assert_eq!(root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let data = env_path("XDG_DATA_HOME");
    assert!(data == root || data == root.join("data"));
    Some(root)
}

pub fn command(test: &str, root: &Path) -> Command {
    let root = root.canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", test, "--nocapture"])
        .current_dir(&root)
        .stdin(File::open(&root).unwrap())
        .env("XDG_DATA_HOME", &root)
        .env("HOME", &root);
    child
}

pub fn run(child: &mut Command) {
    let output = child.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
