#!/usr/bin/env bash
# Stage a private install, install a release for this user, or opt in to an Arch package.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
mode=${1:-}
template=packaging/linux
migrate=false
case "$mode" in
    --stage)
        [[ $# == 2 && -n $2 ]] || { echo "Supply an unused staging directory" >&2; exit 2; }
        mkdir -- "$2"
        home=$(realpath "$2")
        data=$home/.local/share
        config=$home/.config
        state=$home/.local/state
        bin=$home/.cargo/bin
        ;;
    --install|--package|--restore)
        [[ $EUID != 0 ]] || { echo "Run as your desktop user" >&2; exit 2; }
        if [[ $mode == --package && $# == 2 && $2 == --migrate ]]; then
            migrate=true
        elif [[ $mode == --restore ]]; then
            [[ $# == 2 ]] || { echo "Supply the original backup directory" >&2; exit 2; }
        elif [[ $# != 1 ]]; then
            echo "Unexpected arguments" >&2; exit 2
        fi
        home=$HOME
        data=${XDG_DATA_HOME:-$HOME/.local/share}
        config=${XDG_CONFIG_HOME:-$HOME/.config}
        state=${XDG_STATE_HOME:-$HOME/.local/state}
        bin=${CARGO_HOME:-$HOME/.cargo}/bin
        command -v xdg-mime >/dev/null
        ;;
    *)
        echo "Usage: $0 --stage NEW_DIRECTORY | --install | --package [--migrate] | --restore BACKUP" >&2
        exit 2
        ;;
esac
for path in "$home" "$bin" "$data" "$config" "$state"; do
    [[ $path == /* && $path != *$'\n'* && $path != *$'\t'* ]] || { echo "Expected absolute XDG paths" >&2; exit 2; }
done
local_exe="$bin/file-explorer"
exe=$local_exe
apps=$data/applications
portal=$config/xdg-desktop-portal/cosmic-portals.conf
autostart=$config/autostart/dev.file-explorer.Service.desktop
service=org.freedesktop.impl.portal.desktop.fileexplorer.service
# Only these per-user artifacts could shadow the system package.
local_files=(
    "$local_exe" "$apps/dev.file-explorer.desktop" "$apps/file-explorer.desktop"
    "$data/icons/hicolor/scalable/apps/dev.file-explorer.svg"
    "$data/xdg-desktop-portal/portals/fileexplorer.portal"
    "$data/dbus-1/services/$service"
)
allowed=("${local_files[@]}" "$autostart" "$portal" "$config/mimeapps.list")
installs=$state/file-explorer/installations
pending=''
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"; if [[ -n $pending ]];then rm -f -- "$pending";fi' EXIT

update_entries(){
    if [[ -d $apps ]] && command -v update-desktop-database >/dev/null;then
        update-desktop-database "$apps"
    fi
}
fingerprint(){
    if [[ ! -e $1 && ! -L $1 ]];then
        echo absent
    elif [[ -f $1 && ! -L $1 ]];then
        sha256sum < "$1" | cut -d' ' -f1
    else
        echo "Not a regular file: $1" >&2
        return 1
    fi
}
restore_files(){
    local file old
    for file in "${changed[@]}"; do
        old=$backup$file
        if [[ -f $old ]];then
            mkdir -p -- "$(dirname "$file")"
            pending=$(mktemp "$(dirname "$file")/.explorer-restore.XXXXXXXX")
            cp -p -- "$old" "$pending"
            mv -T -- "$pending" "$file"
            pending=''
        elif grep -Fxq -- "$file" "$backup/created"; then
            rm -f -- "$file"
        else
            echo "Missing backup for $file" >&2
            return 1
        fi
    done
    update_entries
}
if [[ $mode == --restore ]];then
    backup=$(realpath -e -- "$2")
    [[ $(dirname "$backup") == "$(realpath -e -- "$installs")" && -O $backup && -s $backup/after ]] || {
        echo 'Expected a completed backup from this installer and user' >&2; exit 1;
    }
    changed=()
    while IFS=$'\t' read -r digest file; do
        found=false
        for candidate in "${allowed[@]}"; do
            if [[ $file == "$candidate" ]];then found=true;break;fi
        done
        if ! "$found" || [[ $(fingerprint "$file") != "$digest" ]];then
            echo "Changed since install, refusing to overwrite $file" >&2; exit 1
        fi
        if [[ ! -f $backup$file || -L $backup$file ]];then
            grep -Fxq -- "$file" "$backup/created" || { echo "Missing original $file" >&2; exit 1; }
        fi
        changed+=("$file")
    done < "$backup/after"
    restore_files
    echo 'Restored desktop integration. Session data, settings and bookmarks were left in place.'
    exit 0
fi
retire=()
if [[ $mode == --package ]];then
    exe=/usr/bin/file-explorer
    template=/usr/share/file-explorer
    for required in "$exe" "$template/dev.file-explorer.Service.desktop" \
            /usr/share/applications/dev.file-explorer.desktop /usr/share/dbus-1/services/"$service" \
            /usr/share/xdg-desktop-portal/portals/fileexplorer.portal;do
        [[ -f $required ]] || { echo "Missing packaged file $required" >&2; exit 1; }
    done
    [[ -x $exe ]]
    for file in "${local_files[@]}"; do
        if [[ -e $file || -L $file ]]; then
            "$migrate" || { echo "Existing user file $file. Use --package --migrate to back up and retire it." >&2; exit 1; }
            retire+=("$file")
        fi
    done
    if [[ -e $local_exe ]] && ! grep -Fxq "Exec=$local_exe -- %F" "$apps/dev.file-explorer.desktop"; then
        echo "Unrecognized user binary $local_exe. Leaving it in place." >&2
        exit 1
    fi
else
    binary=$(realpath "${EXPLORER_BIN:-target/release/file-explorer}")
    test -x "$binary" || { echo "Build the release binary first" >&2; exit 1; }
    if [[ ! $exe =~ ^/[a-zA-Z0-9._+/-]+$ ]];then
        echo "Use a simple CARGO_HOME path without spaces or shell characters" >&2
        exit 2
    fi
fi
sources=()
destinations=()
modes=()

add_file(){
    sources+=("$1")
    destinations+=("$2")
    modes+=("${3:-644}")
}
make_launcher(){
    awk -v file="$exe" '/^Exec=file-explorer /{sub(/^Exec=file-explorer /,"Exec=" file " ")}{print}' \
        "$template/$1" > "$scratch/$1"
    if command -v desktop-file-validate >/dev/null;then desktop-file-validate "$scratch/$1";fi
    add_file "$scratch/$1" "$2"
}

if [[ $mode == --package ]];then
    add_file "$template/dev.file-explorer.Service.desktop" "$autostart"
else
    add_file "$binary" "$exe" 755
    make_launcher dev.file-explorer.desktop "$apps/dev.file-explorer.desktop"
    # Keep the old MIME handler usable without listing the application twice.
    make_launcher file-explorer.desktop "$apps/file-explorer.desktop"
    make_launcher dev.file-explorer.Service.desktop "$config/autostart/dev.file-explorer.Service.desktop"
    add_file "$template/dev.file-explorer.svg" "$data/icons/hicolor/scalable/apps/dev.file-explorer.svg"
    add_file "$template/fileexplorer.portal" "$data/xdg-desktop-portal/portals/fileexplorer.portal"
    awk -v file="$exe" '/^Exec=/{print "Exec=\"" file "\" --portal";next}{print}' "$template/$service.in" > "$scratch/$service"
    add_file "$scratch/$service" "$data/dbus-1/services/$service"
fi

# A per-user portals.conf replaces the system file. Preserve every unrelated choice.
base="$template/cosmic-portals.conf.example"
for candidate in "$portal" "$config/xdg-desktop-portal/portals.conf" /etc/xdg/xdg-desktop-portal/cosmic-portals.conf /usr/share/xdg-desktop-portal/cosmic-portals.conf; do
    if [[ -f $candidate ]];then base=$candidate;break;fi
done
awk '
  /^[[:space:]]*\[preferred\][[:space:]]*$/ {
    print
    print "org.freedesktop.impl.portal.FileChooser=fileexplorer;cosmic;gtk;"
    preferred=1
    next
  }
  /^[[:space:]]*org\.freedesktop\.impl\.portal\.FileChooser[[:space:]]*=/ {next}
  {print}
  END { if (!preferred) exit 1 }
' "$base" > "$scratch/portals.conf" || { echo "Invalid portal preference file $base" >&2;exit 1; }
add_file "$scratch/portals.conf" "$portal" 600

if [[ $mode != --stage ]];then
    mkdir -p "$state/file-explorer/installations"
    backup=$(mktemp -d "$state/file-explorer/installations/before.XXXXXXXX")
    echo "Backup: $backup"
    changed=("${destinations[@]}" "${retire[@]}" "$config/mimeapps.list")
    : > "$backup/created"
    for file in "${changed[@]}"; do
        if [[ -L $file || -e $file && ! -f $file ]];then
            echo "Will not replace non-regular file $file" >&2
            exit 1
        fi
        if [[ -f $file ]];then
            mkdir -p "$backup$(dirname "$file")"
            cp -p -- "$file" "$backup$file"
        else
            printf '%s\n' "$file" >> "$backup/created"
        fi
    done
    # Older builds need to be able to read their pre-upgrade session again.
    # Keep a copy without changing any Explorer state during installation.
    for file in "$state/file-explorer/session.json" "$config/file-explorer/settings.json" "$config/file-explorer/bookmarks.json"; do
        if [[ -f $file && ! -L $file ]]; then
            mkdir -p "$backup$(dirname "$file")"
            cp -p -- "$file" "$backup$file"
        fi
    done
    xdg-mime query default inode/directory > "$backup/previous-handler" || true
    trap 'trap - ERR; echo "Install failed. Restoring desktop files." >&2; restore_files; exit 1' ERR
    for file in "${retire[@]}"; do
        cmp -- "$file" "$backup$file"
        rm -- "$file"
    done
fi
for i in "${!sources[@]}"; do
    file=${destinations[i]}
    mkdir -p -- "$(dirname "$file")"
    pending=$(mktemp "$(dirname "$file")/.explorer-install.XXXXXXXX")
    install -m "${modes[i]}" "${sources[i]}" "$pending"
    mv -T -- "$pending" "$file"
    pending=''
done
update_entries
if [[ $mode == --stage ]];then
    mkdir -p "$config"
    printf '[Default Applications]\ninode/directory=dev.file-explorer.desktop\n' > "$config/mimeapps.list"
    printf 'Staged in %s\n' "$home"
else
    xdg-mime default dev.file-explorer.desktop inode/directory
    test "$(xdg-mime query default inode/directory)" = dev.file-explorer.desktop
    for file in "${changed[@]}"; do
        digest=$(fingerprint "$file")
        printf '%s\t%s\n' "$digest" "$file" >> "$backup/after.tmp"
    done
    mv -T "$backup/after.tmp" "$backup/after"
    trap - ERR
    echo 'Installed for the next desktop login. No running applications or services were stopped.'
fi
