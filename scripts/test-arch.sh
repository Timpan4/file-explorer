#!/usr/bin/env bash
# The package database, installed files, HOME, buses, compositor and migration
# all live in disposable roots. Seed dependency information from the local database.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} == --inside ]]; then
    [[ $HOME == /tmp/explorer-arch-test && $XDG_RUNTIME_DIR == "$HOME" && -e /usr/bin/file-explorer ]]
    [[ ! -v DBUS_SYSTEM_BUS_ADDRESS && ! -S /run/dbus/system_bus_socket ]]
    for file in bin/file-explorer share/file-explorer/install-cosmic.sh \
            share/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service \
            share/applications/dev.file-explorer.desktop share/xdg-desktop-portal/portals/fileexplorer.portal; do
        cmp "/tmp/package-expected/$file" "/usr/$file"
    done
    echo 'Verified candidate files inside the desktop overlay'
    mkdir -m700 "$HOME"
    mkdir -m1777 /tmp/.X11-unix
    # The disposable namespace has no hardware devices. Use Mesa software rendering.
    export __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json
    export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
    test -r "$VK_DRIVER_FILES"
    export XDG_CONFIG_HOME=$HOME/.config XDG_STATE_HOME=$HOME/.local/state
    export XDG_DATA_HOME=$HOME/.local/share XDG_CACHE_HOME=$HOME/.cache CARGO_HOME=$HOME/.cargo
    export XDG_CURRENT_DESKTOP=COSMIC XDG_CONFIG_DIRS=/etc/xdg XDG_DATA_DIRS=/usr/local/share:/usr/share
    unset DBUS_SESSION_BUS_ADDRESS DISPLAY WAYLAND_SOCKET WAYLAND_DISPLAY XDG_ACTIVATION_TOKEN
    bun_dir=$(dirname "$(command -v bun)")
    export PATH="$CARGO_HOME/bin:/usr/bin:$bun_dir"
    installer=/usr/share/file-explorer/install-cosmic.sh
    test "$(command -v file-explorer)" = /usr/bin/file-explorer
    mkdir "$HOME/state"
    mkdir -p "$HOME/.local"
    ln -s "$HOME/state" "$XDG_STATE_HOME"
    mkdir -p "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_STATE_HOME/file-explorer"
    portal=$XDG_CONFIG_HOME/xdg-desktop-portal/cosmic-portals.conf
    printf '[preferred]\ndefault=cosmic;gtk;\norg.freedesktop.impl.portal.Secret=custom;\n' > "$portal"
    printf 'preserve\n' > "$XDG_STATE_HOME/file-explorer/session.json"
    mkdir "$HOME/alias"
    ln -s /usr/share/applications "$HOME/alias/applications"
    for shared in /usr/share "$HOME/alias"; do
        if XDG_DATA_HOME="$shared" bash "$installer" --package --migrate > "$HOME/refusal" 2>&1; then exit 1; fi
        grep -Fq 'aliases a packaged file' "$HOME/refusal"
        test -f /usr/share/applications/dev.file-explorer.desktop
        test -z "$(find "$XDG_STATE_HOME/file-explorer" -name 'before.*' -print -quit)"
    done
    EXPLORER_BIN=/usr/bin/file-explorer bash scripts/install-cosmic.sh --install
    hash -r
    test "$(command -v file-explorer)" = "$CARGO_HOME/bin/file-explorer"
    if bash "$installer" --package 2>"$HOME/refusal";then exit 1;fi
    grep -Fq 'Existing user file' "$HOME/refusal"
    # A launcher cannot authorize removing an executable the user replaced.
    cp /usr/bin/true "$CARGO_HOME/bin/file-explorer"
    if bash "$installer" --package --migrate 2>"$HOME/refusal"; then exit 1; fi
    grep -Fq 'Unrecognized user binary' "$HOME/refusal"
    cmp /usr/bin/true "$CARGO_HOME/bin/file-explorer"
    cp /usr/bin/file-explorer "$CARGO_HOME/bin/file-explorer"
    snapshot(){
        local file
        for file in "$CARGO_HOME/bin/file-explorer" "$XDG_DATA_HOME/applications/"{dev.file-explorer,file-explorer}.desktop \
                "$XDG_DATA_HOME/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service" \
                "$XDG_DATA_HOME/xdg-desktop-portal/portals/fileexplorer.portal" "$XDG_DATA_HOME/icons/hicolor/scalable/apps/dev.file-explorer.svg" \
                "$portal" "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop" "$XDG_CONFIG_HOME/"{mimeapps,cosmic-mimeapps}.list; do
            if [[ -f $file && ! -L $file ]]; then
                stat -c '%a %n' -- "$file"
                sha256sum -- "$file"
            else
                [[ ! -e $file && ! -L $file ]] || return 1
                echo "absent $file"
            fi
        done
    }
    snapshot > "$HOME/before-migration"
    mkdir "$HOME/fail"
    # Retire an entry that changes inside the rename, after the last check.
    cat > "$HOME/fail/mv" <<'STUB'
#!/usr/bin/env bash
if [[ ${@: -2:1} == "$CARGO_HOME/bin/file-explorer" && ! -e $HOME/arrived ]]; then
    touch "$HOME/arrived"
    cp /usr/bin/true "$CARGO_HOME/bin/file-explorer"
fi
exec /usr/bin/mv "$@"
STUB
    chmod +x "$HOME/fail/mv"
    if PATH="$HOME/fail:$PATH" bash "$installer" --package --migrate > "$HOME/retire" 2>&1; then exit 1; fi
    grep -Fq 'Kept a concurrent change' "$HOME/retire"
    cmp /usr/bin/true "$CARGO_HOME/bin/file-explorer"
    rm "$HOME/fail/mv"
    cp /usr/bin/file-explorer "$CARGO_HOME/bin/file-explorer"
    printf '#!/bin/sh\nexit 20\n' > "$HOME/fail/update-desktop-database"
    chmod +x "$HOME/fail/update-desktop-database"
    if PATH="$HOME/fail:$PATH" bash "$installer" --package --migrate > "$HOME/failed" 2>&1; then exit 1; fi
    grep -Fq "Restoring desktop files" "$HOME/failed"
    cmp /usr/bin/file-explorer "$CARGO_HOME/bin/file-explorer"
    test -e "$XDG_DATA_HOME/applications/dev.file-explorer.desktop"
    snapshot > "$HOME/after-failure"
    cmp "$HOME/before-migration" "$HOME/after-failure"
    bash "$installer" --restore "$(sed -n 's/^Backup: //p' "$HOME/failed")"
    bash "$installer" --package --migrate > "$HOME/migration"
    backup=$(sed -n 's/^Backup: //p' "$HOME/migration")
    [[ -d $backup && -s $backup/after ]]
    cmp /usr/bin/file-explorer "$backup$CARGO_HOME/bin/file-explorer"
    hash -r
    test "$(command -v file-explorer)" = /usr/bin/file-explorer
    test ! -e "$XDG_DATA_HOME/applications/dev.file-explorer.desktop"
    test ! -e "$XDG_DATA_HOME/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service"
    grep -Fxq 'org.freedesktop.impl.portal.Secret=custom;' "$portal"
    grep -Fxq 'Exec=/usr/bin/file-explorer --desktop-service' "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop"
    grep -Fxq 'preserve' "$XDG_STATE_HOME/file-explorer/session.json"
    test "$(xdg-mime query default inode/directory)" = dev.file-explorer.desktop
    bash "$installer" --restore "$backup"
    cmp /usr/bin/file-explorer "$CARGO_HOME/bin/file-explorer"
    grep -Fxq "Exec=$CARGO_HOME/bin/file-explorer -- %F" "$XDG_DATA_HOME/applications/dev.file-explorer.desktop"
    echo 'Package adoption, explicit migration and user rollback passed'
    timeout -k 6 85 bash scripts/test-desktop.sh --package
    timeout -k 6 230 bash scripts/test-portal.sh --package
    echo 'System launchers, FileManager1, picker, drag and restored windows passed'
    exit
fi
[[ $# == 2 && $EUID -ne 0 ]] || { echo "Usage: $0 OLDER.pkg.tar.zst NEWER.pkg.tar.zst (as a normal user)" >&2; exit 2; }
older=$(realpath -e -- "$1")
newer=$(realpath -e -- "$2")
read -r name oldver <<< "$(pacman -Qp "$older")"
read -r newname newver <<< "$(pacman -Qp "$newer")"
[[ $name == file-explorer && $newname == "$name" && $(vercmp "$newver" "$oldver") -gt 0 ]]
mapfile -t deps < <(bsdtar -xOf "$newer" .PKGINFO | sed -n 's/^depend = //p')
(( ${#deps[@]} > 0 ))
pacman -T "${deps[@]}"
work=$(mktemp -d /tmp/explorer-pacman.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
root=$work/root
mkdir -p "$root"/{var/lib/pacman,var/cache/pacman/pkg,var/log,etc/pacman.d/hooks,home}
# Match the host's signature policy for local packages, with no configured repos.
{
    printf '[options]\n'
    pacman-conf --verbose Architecture SigLevel LocalFileSigLevel
} > "$work/pacman.conf"
printf 'unrelated\n' > "$root/home/control"
# Keep the real dependency checks, signature policy and scriptlet handling.
# Copy metadata only. The new package must own the first Explorer installation.
db=$root/var/lib/pacman
cp -a --reflink=auto "$(pacman-conf DBPath)/local" "$db/"
if installed=$(pacman -Q "$name" 2>/dev/null); then
    rm -rf -- "$db/local/$name-${installed#* }"
fi
private_pacman() {
    fakeroot pacman --config "$work/pacman.conf" --root "$root" --dbpath "$root/var/lib/pacman" \
        --cachedir "$root/var/cache/pacman/pkg" --logfile "$root/var/log/pacman.log" \
        --noconfirm "$@"
}
for package in "$older" "$newer"; do
    private_pacman -U "$package"
    test "$(private_pacman -Q "$name")" = "$(pacman -Qp "$package")"
    private_pacman -Qk "$name"
    test -x "$root/usr/bin/file-explorer"
    cmp "$root/usr/bin/file-explorer" <(bsdtar -xOf "$package" usr/bin/file-explorer)
    private_pacman -Qlq "$name" > "$work/installed"
    while IFS= read -r entry; do
        [[ $entry == "$root"/usr/* ]] || { echo "Unexpected package path $entry" >&2; exit 1; }
    done < "$work/installed"
    grep -Fxq 'unrelated' "$root/home/control"
done
# Start the executable with only its declared transitive libraries available.
# pactree's graph maps versioned requirements and virtual names to providers.
pactree -b "$db" -g "$name" | awk -F '"' '
    / -> / { deps[$4]=1 }
    /arrowhead=none/ { aliases[$2]=1 }
    END { for (p in deps) if (!(p in aliases)) print p }
' > "$work/runtime-packages"
mapfile -t runtime < "$work/runtime-packages"
(( ${#runtime[@]} > 1 ))
mkdir "$work/libs"
pacman --config "$work/pacman.conf" --dbpath "$db" -Qlq "${runtime[@]}" | grep -E '^/usr/lib/[^/]+\.so(\.[^/]+)?$' |
    sort -u | xargs -d '\n' -r cp -a --reflink=auto -t "$work/libs" --
rc=0
bwrap --unshare-all --clearenv --setenv LD_BIND_NOW 1 --dev /dev --proc /proc \
    --ro-bind "$root/usr/bin" /usr/bin --ro-bind "$work/libs" /usr/lib \
    --symlink usr/lib /lib64 --symlink usr/lib /lib \
    -- /usr/bin/file-explorer https://example.invalid/ 2>"$work/cli" || rc=$?
if [[ $rc != 1 ]] || ! grep -Fxq 'file-explorer: Expected a local file URI' "$work/cli"; then
    cat "$work/cli" >&2
    exit 1
fi
echo 'Startup linkage passed with declared libraries only'
# The overlay includes the host's /usr, so prove these came from the package.
for asset in applications/{dev.file-explorer,file-explorer}.desktop \
    file-explorer/{install-cosmic.sh,dev.file-explorer.Service.desktop,cosmic-portals.conf.example} \
    dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service \
    xdg-desktop-portal/portals/fileexplorer.portal icons/hicolor/scalable/apps/dev.file-explorer.svg; do
    test -s "$root/usr/share/$asset"
    grep -Fxq "$root/usr/share/$asset" "$work/installed"
done
test -x "$root/usr/share/file-explorer/install-cosmic.sh"
test ! -e "$root/etc/xdg/autostart/dev.file-explorer.Service.desktop"
desktop-file-validate "$root/usr/share/applications/"*.desktop "$root/usr/share/file-explorer/"*.desktop
grep -Fxq 'Exec=/usr/bin/file-explorer -- %F' "$root/usr/share/applications/dev.file-explorer.desktop"
grep -Fxq 'Exec=/usr/bin/file-explorer --portal' "$root/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service"
grep -Fq "upgraded file-explorer ($oldver -> $newver)" "$root/var/log/pacman.log"
# The read-only overlay makes the real /usr/bin and /usr/share paths visible
# without writing to the host. Require an isolated /tmp, even on a live install.
bwrap --ro-bind / / --unshare-net --unshare-ipc --unshare-pid --proc /proc --dev /dev \
    --overlay-src /usr --overlay-src "$root/usr" --ro-overlay /usr \
    --tmpfs /tmp --tmpfs /run --unsetenv DBUS_SYSTEM_BUS_ADDRESS \
    --ro-bind "$root/usr" /tmp/package-expected --ro-bind "$PWD" /tmp/explorer-source --chdir /tmp/explorer-source \
    --setenv HOME /tmp/explorer-arch-test --setenv XDG_RUNTIME_DIR /tmp/explorer-arch-test \
    --unsetenv EXPLORER_TEST_SHOTS --unsetenv EXPLORER_WINDOWS_ONLY -- bash scripts/test-arch.sh --inside
private_pacman -U "$older"
test "$(private_pacman -Q "$name")" = "$name $oldver"
private_pacman -R "$name"
test ! -e "$root/usr/bin/file-explorer"
test ! -e "$root/usr/share/applications/dev.file-explorer.desktop"
grep -Fxq 'unrelated' "$root/home/control"
echo "Pacman install, upgrade, downgrade and removal passed ($oldver -> $newver)"
