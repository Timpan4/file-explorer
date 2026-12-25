# Building and upgrading the Arch package

This project builds local x86-64 packages for Arch and CachyOS. It does not publish binaries or install a repository. The binary uses the host's makepkg compiler flags. A package built with a machine-specific CPU target belongs on that machine.

## Build from a checkout

Install the tools in the [development workflow](development-workflow.md), Arch's base-devel group, Rust 1.100 or later, Git, desktop-file-utils and the dependencies in the [recipe](../packaging/arch/PKGBUILD.in). Build as an ordinary user with unprivileged user namespaces available. Package checks start an isolated session bus and exercise actual video, audio and PDF decoding. They require dbus, bubblewrap, ffmpeg and poppler. These remain optional at runtime. These commands do not call sudo.

```sh
bash scripts/build-arch.sh --pkgrel 1
bash scripts/build-arch.sh --pkgrel 2 --offline
```

The script generates a source archive, a checksummed PKGBUILD, .SRCINFO and the package under `target/arch/file-explorer-<version>-<release>/`. The app version, Git commit count and abbreviated HEAD identify the base. The archive includes tracked build inputs with current edits and staged additions, the root Cargo.lock, the vendored GPUI patch, desktop files, the user installer and installed documentation. Stage new source files and assets before building. Keep the output directory outside the selected source trees. Use a new pkgrel for revised snapshots of one base. The script gives every build a separate target directory because normalized archive timestamps cannot tell Cargo which files changed. Keep the previous package for rollback. The output directory must be new.

Use `--source-only` to prepare a source archive and recipe for inspection. Run makepkg in that directory to build independently of the checkout. The prepare step fetches locked host dependencies. With a populated registry cache, `--offline` keeps that step offline too. Compilation and workspace tests always use Cargo's frozen mode. Checks include desktop entry validation. The recipe follows [PKGBUILD](https://man.archlinux.org/man/PKGBUILD.5.en) and [makepkg](https://man.archlinux.org/man/makepkg.8.en).

## Verify both packages

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
bash scripts/test-arch.sh /path/to/older.pkg.tar.zst /path/to/newer.pkg.tar.zst
```

Do not run `cargo test --workspace`, the media tests, `test-desktop.sh` or `test-portal.sh` separately on the same tree. `build-arch.sh` already ran both test commands before it produced the package, and `test-arch.sh` runs both harnesses on the packaged binary. Run `test-install.sh` and `test-clipboard.sh` separately, because the package checks do not cover them.

Use the [COSMIC verification dependencies](cosmic.md#isolated-verification) plus fakeroot, pacman-contrib, bubblewrap with read-only overlays, Mesa and vulkan-swrast. The test runs normal pacman transactions against a temporary filesystem and a private copy of the host package database with Explorer removed. A separate empty root starts the installed CLI with only shared libraries from the declared dependencies. This verifies initial linking on the host distribution. It does not exercise dynamically loaded graphics drivers from a fresh Arch installation. It compares both installed binaries to the archives and checks the upgrade log. The upgraded package is overlaid on /usr in a private namespace for desktop, picker, drag, multi-window and user migration tests. Finally the test downgrades and removes the package in the disposable root. No desktop service or package manager on the running desktop is restarted.

Before distributing any build, also check [performance](performance.md), run the [manual smoke tests](development-workflow.md#manual-smoke-areas) and review unresolved work in [the backlog](backlog.md). Test drives, portal clients and the target compositor on real hardware. Windows packaging is a separate project.

## Install, upgrade and roll back

Inspect the package with `pacman -Qip` and `pacman -Qlp`. Install or upgrade the chosen local archive with [pacman](https://man.archlinux.org/man/pacman.8.en).

```sh
sudo pacman -U /path/to/file-explorer.pkg.tar.zst
bash /usr/share/file-explorer/install-cosmic.sh --package
```

For an existing home-directory install, use `--package --migrate` in the second command. Run it as the desktop user. The helper backs up and retires local files that would shadow pacman's copies. It refuses to retire an unrecognized local binary. It sets only this user's directory handler, COSMIC autostart and file chooser preference. Subsequent upgrades need only the pacman step. No install hook changes user defaults or restarts services. Finish transfers and restart Explorer and its helpers or log out and back in to pick up a new binary. See the [COSMIC guide](cosmic.md).

To return to an earlier package, pass its archive to `sudo pacman -U`. To undo the desktop switch, run the following command before uninstalling. Supply the backup directory printed at adoption.

```sh
bash /usr/share/file-explorer/install-cosmic.sh --restore /absolute/path/to/before.XXXXXXXX
```

Install and restore share one per-user lock. The installer records original and planned file hashes and permission modes before the first change. The installer renders preferences from the backup, puts Explorer first in the existing picker and folder handler lists, preserves existing MIME permissions and checks each file again before changing it. Existing files are exchanged using GNU `mv --exchange --no-copy` on a filesystem that supports atomic exchange. The installer refuses a failed exchange. An edit during installation stops the switch and rolls back earlier changes without replacing the edit. If a restore is interrupted, rerun it with the same backup. It skips files that already match the original and refuses later edits before any replacement. Review later edits and merge them manually if needed. Session, bookmark and preference backups are kept separately from that restore. Remove the system package with `sudo pacman -R file-explorer` when no user depends on it. Keep COSMIC Files for the desktop applet.
