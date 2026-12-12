#!/usr/bin/env bash
# Exercise the exact --install path without writing to the signed-in user's home.
set -euo pipefail
cd "$(dirname "$0")/.."
export EXPLORER_BIN
EXPLORER_BIN=$(realpath "${1:-target/release/file-explorer}")
fixture=$(mktemp -d /tmp/explorer-install.XXXXXXXX)
trap 'rm -rf -- "$fixture"' EXIT
export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_CURRENT_DESKTOP=COSMIC
export XDG_CONFIG_HOME="$HOME/.config" XDG_STATE_HOME="$HOME/.local/state"
export XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache" CARGO_HOME="$HOME/.cargo"
unset DISPLAY WAYLAND_SOCKET WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
mkdir -p "$HOME/.local" "$HOME/state-store"
ln -s "$HOME/state-store" "$XDG_STATE_HOME"
mkdir -p "$CARGO_HOME/bin" "$XDG_DATA_HOME/applications" "$XDG_STATE_HOME/file-explorer" \
    "$XDG_CONFIG_HOME/xdg-desktop-portal"
if XDG_CONFIG_HOME="$HOME/../${HOME##*/}/.config" bash scripts/install-cosmic.sh --install 2>"$fixture/error"; then exit 1; fi
grep -Fq 'Parent components' "$fixture/error"
if XDG_CURRENT_DESKTOP=GNOME:COSMIC bash scripts/install-cosmic.sh --install 2>"$fixture/error"; then exit 1; fi
grep -Fq 'COSMIC first' "$fixture/error"
if env -u XDG_CURRENT_DESKTOP bash scripts/install-cosmic.sh --install 2>"$fixture/error"; then exit 1; fi
grep -Fq 'COSMIC first' "$fixture/error"
if XDG_CURRENT_DESKTOP='' bash scripts/install-cosmic.sh --package 2>"$fixture/error"; then exit 1; fi
grep -Fq 'COSMIC first' "$fixture/error"
test ! -e "$XDG_STATE_HOME/file-explorer/installations"
test ! -e "$CARGO_HOME/bin/file-explorer"
echo 'Rejected ambiguous paths and higher-priority desktop defaults before installation'
portal="$XDG_CONFIG_HOME/xdg-desktop-portal/cosmic-portals.conf"
previous="$XDG_DATA_HOME/applications/file-explorer.desktop"
executable="$CARGO_HOME/bin/file-explorer"
cp /usr/bin/true "$executable"
printf 'original session\n' > "$XDG_STATE_HOME/file-explorer/session.json"
printf '[preferred]\ndefault=cosmic;gtk;\norg.freedesktop.impl.portal.FileChooser=custom;fileexplorer;cosmic;*;fileexplorer;\norg.freedesktop.impl.portal.Secret=custom;\n' > "$portal"
printf '[Desktop Entry]\nType=Application\nName=Old\nExec=%s %%F\nMimeType=inode/directory;\n' "$executable" > "$previous"
printf '[Default Applications]\ninode/directory=file-explorer.desktop;dev.file-explorer.desktop;other.desktop;\ntext/plain=untouched.desktop\n' > "$XDG_CONFIG_HOME/mimeapps.list"
specific=$XDG_CONFIG_HOME/cosmic-mimeapps.list
printf '[Default Applications]\ninode/directory=file-explorer.desktop\ntext/plain=cosmic.desktop\n' > "$specific"
chmod 600 "$specific"
chmod 640 "$XDG_CONFIG_HOME/mimeapps.list"
test "$(xdg-mime query default inode/directory)" = file-explorer.desktop
bash scripts/install-cosmic.sh --install
backups=("$XDG_STATE_HOME"/file-explorer/installations/before.*)
test "${#backups[@]}" = 1
backup=${backups[0]}
cmp /usr/bin/true "$backup$executable"
grep -Fxq 'inode/directory=dev.file-explorer.desktop;file-explorer.desktop' "$specific"
grep -Fxq 'text/plain=cosmic.desktop' "$specific"
grep -Fxq 'inode/directory=file-explorer.desktop' "$backup$specific"
cmp "$EXPLORER_BIN" "$executable"
cmp "$XDG_STATE_HOME/file-explorer/session.json" "$backup$XDG_STATE_HOME/file-explorer/session.json"
grep -qx 'Name=Old' "$backup$previous"
grep -qx 'file-explorer.desktop' "$backup/previous-handler"
grep -Fxq "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop" "$backup/created"
grep -Fxq 'org.freedesktop.impl.portal.FileChooser=custom;fileexplorer;cosmic;*;fileexplorer;' "$backup$portal"
grep -Fxq 'org.freedesktop.impl.portal.FileChooser=fileexplorer;custom;cosmic;*;' "$portal"
test "$(grep -c '^org.freedesktop.impl.portal.FileChooser=' "$portal")" = 1
grep -Fxq 'org.freedesktop.impl.portal.Secret=custom;' "$portal"
test "$(stat -c %a "$XDG_CONFIG_HOME/mimeapps.list")" = 640
grep -Fxq 'inode/directory=dev.file-explorer.desktop;file-explorer.desktop;other.desktop' "$XDG_CONFIG_HOME/mimeapps.list"
grep -Fxq 'text/plain=untouched.desktop' "$XDG_CONFIG_HOME/mimeapps.list"
test "$(xdg-mime query default inode/directory)" = dev.file-explorer.desktop
gio mime inode/directory | sed -n '1p' | grep -q dev.file-explorer.desktop
desktop-file-validate "$XDG_DATA_HOME/applications/"*.desktop "$XDG_CONFIG_HOME/autostart/"*.desktop
generator=/usr/lib/systemd/user-generators/systemd-xdg-autostart-generator
if [[ -x $generator ]]; then
    mkdir "$HOME"/{normal,early,late}
    XDG_CONFIG_DIRS="$HOME/empty" "$generator" "$HOME/normal" "$HOME/early" "$HOME/late"
    grep -rFq "$executable --desktop-service" "$HOME"/{normal,early,late}
fi
echo 'User install, backups, autostart, desktop entries, portal choices and MIME associations passed'

# A changed preference must block the whole restore, before replacing the binary.
cp "$portal" "$fixture/configured"
printf '# user edit\n' >> "$portal"
if bash scripts/install-cosmic.sh --restore "$backup" 2>"$fixture/refused";then exit 1;fi
grep -Fq 'Changed since install' "$fixture/refused"
cmp "$EXPLORER_BIN" "$executable"
cp "$fixture/configured" "$portal"
printf 'current session\n' > "$XDG_STATE_HOME/file-explorer/session.json"
# A chmod alone is a later user edit. Refuse before touching any other file.
chmod 640 "$specific"
if bash scripts/install-cosmic.sh --restore "$backup" 2>"$fixture/refused";then exit 1;fi
grep -Fq 'Changed since install' "$fixture/refused"
cmp "$EXPLORER_BIN" "$executable"
chmod 600 "$specific"
# Another installer must be refused even before restore validation.
if flock -x "$(dirname "$backup")" bash scripts/install-cosmic.sh --restore "$backup" 2>"$fixture/locked"; then exit 1;fi
grep -Fq 'Another Explorer install' "$fixture/locked"
mkdir "$fixture/fail"
cat > "$fixture/fail/mv" <<'STUB'
#!/usr/bin/env bash
if [[ ${!#} == "$XDG_DATA_HOME/applications/file-explorer.desktop" ]]; then exit 18; fi
exec /usr/bin/mv "$@"
STUB
chmod +x "$fixture/fail/mv"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --restore "$backup"; then exit 1;fi
cmp /usr/bin/true "$executable"
grep -Fxq 'inode/directory=dev.file-explorer.desktop;file-explorer.desktop' "$specific"
rm "$fixture/fail/mv"
bash scripts/install-cosmic.sh --restore "$backup"
cmp /usr/bin/true "$executable"
cmp "$specific" "$backup$specific"
grep -Fxq 'current session' "$XDG_STATE_HOME/file-explorer/session.json"
grep -Fxq 'org.freedesktop.impl.portal.FileChooser=custom;fileexplorer;cosmic;*;fileexplorer;' "$portal"
test ! -e "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop"
test "$(xdg-mime query default inode/directory)" = file-explorer.desktop
echo 'Rollback restored the original files and preserved later user changes'

# The editor and installer do not share a lock. Inject a later preference
# write after other files have been published, just before the MIME rename.
cat > "$fixture/fail/install" <<'STUB'
#!/usr/bin/env bash
/usr/bin/install "$@" || exit 1
if [[ $3 == */mimeapps.list ]]; then
    printf '# concurrent user choice\n' >> "$XDG_CONFIG_HOME/mimeapps.list"
fi
STUB
chmod +x "$fixture/fail/install"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/race" 2>"$fixture/race-error"; then exit 1;fi
grep -Fq 'Changed during desktop update' "$fixture/race-error"
grep -Fxq '# concurrent user choice' "$XDG_CONFIG_HOME/mimeapps.list"
cmp /usr/bin/true "$executable"
cmp "$portal" "$backup$portal"
cmp "$previous" "$backup$previous"
test ! -e "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop"
rm "$fixture/fail/install"
echo 'Concurrent preference change survived, earlier replacements rolled back'

# Change the prepared copy between manifest generation and publication.
cat > "$fixture/fail/install" <<'STUB'
#!/usr/bin/env bash
/usr/bin/install "$@" || exit 1
printf 'changed build\n' >> "${!#}"
STUB
chmod +x "$fixture/fail/install"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/plan" 2>&1; then exit 1; fi
grep -Fq 'do not match the installation plan' "$fixture/plan"
cmp /usr/bin/true "$executable"
rm "$fixture/fail/install"

# The editor replaces the file inside mv, after the last preflight check.
cat > "$fixture/fail/mv" <<'STUB'
#!/usr/bin/env bash
if [[ ${!#} == "$XDG_CONFIG_HOME/mimeapps.list" && ! -e $HOME/late-edit ]]; then
    touch "$HOME/late-edit"
    printf '# last moment edit\n' >> "${!#}"
fi
exec /usr/bin/mv "$@"
STUB
chmod +x "$fixture/fail/mv"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/late-log" 2>&1; then exit 1; fi
grep -Fq 'Kept a concurrent change' "$fixture/late-log"
grep -Fxq '# last moment edit' "$XDG_CONFIG_HOME/mimeapps.list"
cmp /usr/bin/true "$executable"
cmp "$portal" "$backup$portal"
rm "$fixture/fail/mv"
echo 'Verified prepared contents and preserved a change during publication'

# Identical bytes with different permissions are still a change to undo.
cp "$EXPLORER_BIN" "$executable"
chmod 700 "$executable"
cp "$specific" "$fixture/original-specific"
printf '[Default Applications]\ninode/directory=dev.file-explorer.desktop\ntext/plain=cosmic.desktop\n' > "$specific"
chmod 644 "$specific"
bash scripts/install-cosmic.sh --install > "$fixture/reinstalled"
same=$(sed -n 's/^Backup: //p' "$fixture/reinstalled")
cmp "$specific" "$same$specific"
cmp "$executable" "$same$executable"
test "$(stat -c %a "$specific")" = 644
test "$(stat -c %a "$executable")" = 755
bash scripts/install-cosmic.sh --restore "$same"
test "$(stat -c %a "$specific")" = 644
test "$(stat -c %a "$executable")" = 700
cp "$fixture/original-specific" "$specific"
cp /usr/bin/true "$executable"
chmod 755 "$executable"
echo 'Restore checked later chmod and recovered original file modes'

# Enforce rollback after a helper fails inside a shell function.
printf '#!/bin/sh\nexit 19\n' > "$fixture/fail/update-desktop-database"
chmod +x "$fixture/fail/update-desktop-database"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/attempt" 2>"$fixture/error"; then exit 1; fi
grep -q 'Install failed. Restoring' "$fixture/error"
failed=$(sed -n 's/^Backup: //p' "$fixture/attempt")
test -s "$failed/after"
cmp /usr/bin/true "$executable"
cmp "$specific" "$backup$specific"
cmp "$portal" "$backup$portal"
test ! -e "$XDG_DATA_HOME/applications/dev.file-explorer.desktop"
bash scripts/install-cosmic.sh --restore "$failed"
echo 'Exclusive lock, resumable restore and rollback after database failure passed'

# Simulate a user edit after rollback has checked its whole manifest. It
# must keep the edit and still restore the MIME settings later in the list.
cat > "$fixture/fail/mv" <<'STUB'
#!/usr/bin/env bash
src=${@: -2:1}
if [[ $src == */.explorer-restore.* && ! -e $HOME/raced ]]; then
    touch "$HOME/raced"
    printf '# edited during rollback\n' >> "$XDG_CONFIG_HOME/xdg-desktop-portal/cosmic-portals.conf"
fi
exec /usr/bin/mv "$@"
STUB
chmod +x "$fixture/fail/mv"
mime="$XDG_CONFIG_HOME/mimeapps.list"
cp -p "$mime" "$fixture/mime-original"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/racing" 2>"$fixture/racing-error"; then exit 1; fi
test -f "$fixture/raced"
grep -Fq "Changed during desktop update, leaving $portal in place" "$fixture/racing-error"
grep -Fxq '# edited during rollback' "$portal"
cmp "$fixture/mime-original" "$mime"
cmp "$specific" "$backup$specific"
cmp /usr/bin/true "$executable"
test -z "$(find "$fixture" -name '.explorer-restore.*' -print -quit)"
cp -p "$backup$portal" "$portal"
echo 'Rollback skipped an intervening edit and restored later defaults'

# Rendering invalid preferences must not advertise an unusable backup.
printf '[invalid]\n' > "$portal"
installs="$XDG_STATE_HOME/file-explorer/installations"
find "$installs" -maxdepth 1 -name 'before.*' | sort > "$fixture/before"
if bash scripts/install-cosmic.sh --install > "$fixture/bad" 2>&1; then exit 1; fi
grep -q 'Invalid portal preference file' "$fixture/bad"
if grep -q '^Backup: ' "$fixture/bad"; then exit 1; fi
find "$installs" -maxdepth 1 -name 'before.*' | sort | cmp "$fixture/before" -
cp -p "$backup$portal" "$portal"

# Rollback must clean temporary files even if its own rename fails.
cat > "$fixture/fail/mv" <<'STUB'
#!/usr/bin/env bash
src=${@: -2:1}
if [[ $src == */.explorer-restore.* && ${!#} == "$CARGO_HOME/bin/file-explorer" ]]; then
    test -f "$src" || exit 17
    printf '%s\n' "$src" > "$HOME/failed-rename"
    exit 18
fi
exec /usr/bin/mv "$@"
STUB
chmod +x "$fixture/fail/mv"
if PATH="$fixture/fail:$PATH" bash scripts/install-cosmic.sh --install > "$fixture/attempt2" 2>"$fixture/error2"; then exit 1; fi
grep -Fq 'Retry --restore' "$fixture/error2"
test -s "$fixture/failed-rename"
read -r restore_tmp < "$fixture/failed-rename"
[[ $restore_tmp == "$fixture"/*/.explorer-restore.* && ! -e $restore_tmp ]]
cmp "$EXPLORER_BIN" "$executable"
cmp "$fixture/mime-original" "$mime"
cmp "$specific" "$backup$specific"
cmp "$portal" "$backup$portal"
test ! -e "$XDG_CONFIG_HOME/autostart/dev.file-explorer.Service.desktop"
test ! -e "$XDG_DATA_HOME/applications/dev.file-explorer.desktop"
test -z "$(find "$fixture" -name '.explorer-restore.*' -print -quit)"
failed=$(sed -n 's/^Backup: //p' "$fixture/attempt2")
bash scripts/install-cosmic.sh --restore "$failed"
cmp /usr/bin/true "$executable"
# Prefer a generic file in an earlier directory over a desktop-specific one later.
export XDG_CONFIG_DIRS="$fixture/system1:$fixture/system2"
export XDG_DATA_DIRS="$fixture/data1:/usr/share"
for dir in system1 system2 data1; do mkdir -p "$fixture/$dir/xdg-desktop-portal"; done
for pair in system1/portals.conf system2/cosmic-portals.conf data1/cosmic-portals.conf; do
    printf '[preferred]\ndefault=%s;\n' "${pair%/*}" > "$fixture/${pair%/*}/xdg-desktop-portal/${pair#*/}"
done
printf '[preferred]\ndefault=gnome;\n' > "$fixture/system1/xdg-desktop-portal/gnome-portals.conf"
export XDG_CURRENT_DESKTOP=GNOME:COSMIC
for expected in system1 system2 data1; do
    runner=()
    if [[ $expected == data1 && -d /etc/xdg-desktop-portal ]]; then
        runner=(bwrap --ro-bind / / --bind "$fixture" "$fixture" --tmpfs /etc/xdg-desktop-portal --)
    fi
    "${runner[@]}" bash scripts/install-cosmic.sh --stage "$fixture/stage-$expected"
    grep -Fxq "default=$expected;" "$fixture/stage-$expected/.config/xdg-desktop-portal/cosmic-portals.conf"
    rm -f -- "$fixture/$expected/xdg-desktop-portal/"*portals.conf
done
echo 'Desktop portal preference search in custom XDG directories passed'
