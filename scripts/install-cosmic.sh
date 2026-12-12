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
    # Backup paths are formed by appending the absolute name to the backup root.
    if [[ $path/ == */../* ]]; then
        echo "Parent components are not supported in installation paths: $path" >&2
        exit 2
    fi
done
if [[ $mode == --install || $mode == --package ]]; then
    desktop=${XDG_CURRENT_DESKTOP:-}
    desktop=${desktop%%:*}
    if [[ ${desktop,,} != cosmic ]]; then
        echo "Install desktop defaults in a session with COSMIC first in XDG_CURRENT_DESKTOP" >&2
        exit 2
    fi
fi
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
allowed=("${local_files[@]}" "$autostart" "$portal" "$config/mimeapps.list" "$config/cosmic-mimeapps.list")
installs=$state/file-explorer/installations
if [[ $mode != --stage ]]; then
    mkdir -p -- "$installs"
    installs=$(realpath -e -- "$installs")
    exec 9< "$installs"
    flock -n 9 || { echo "Another Explorer install or restore is running" >&2; exit 1; }
fi
pending=''
incomplete=''
scratch=$(mktemp -d)
rollback=false
declare -A attempted=() before=() restoring=() planned=()
cleanup(){
    local status=$?
    trap - EXIT
    if "$rollback"; then
        echo "Install failed. Restoring desktop files." >&2
        # Run in a fresh errexit context. Even if the database helper is
        # broken, all files are restored before the cache refresh is retried.
        set +e
        (
            set -e
            pending=''
            trap 'if [[ -n $pending ]];then rm -f -- "$pending";fi' EXIT
            prepare_restore
            restore_files
        )
        if (( $? != 0 )); then
            echo "Rollback or database refresh failed. Retry --restore $backup." >&2
        fi
    fi
    if [[ -n $pending ]]; then rm -f -- "$pending"; fi
    if [[ -n $incomplete ]]; then rm -rf -- "$incomplete"; fi
    rm -rf -- "$scratch"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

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
file_state(){
    local digest permissions
    digest=$(fingerprint "$1") || return 1
    if [[ $digest == absent ]]; then echo absent; return; fi
    if [[ $# == 2 ]]; then permissions=$2; else permissions=$(stat -c %a -- "$1") || return 1; fi
    printf '%s:%s\n' "$digest" "$permissions"
}
unchanged(){
    local actual
    actual=$(file_state "$1") || return 1
    if [[ $actual != "$2" ]]; then
        echo "Changed during desktop update, leaving $1 in place" >&2
        return 1
    fi
}
# New paths must still be free when the rename runs. GNU mv -n can
# report success for a skipped rename, so check the source as well.
move_new(){
    mv -nT -- "$1" "$2" && [[ ! -e $1 && ! -L $1 ]]
}
publish(){
    local file=$1 expected=$2 planned=$3 held directory
    if [[ -n $pending ]] && ! unchanged "$pending" "$planned"; then
        echo "Prepared contents for $file do not match the installation plan" >&2
        return 1
    fi
    unchanged "$file" "$expected" || return 1
    if "$rollback" && [[ ! ${restoring[$file]+yes} ]]; then attempted["$file"]=1; fi
    if [[ $expected == absent ]]; then
        move_new "$pending" "$file" || return 1
        pending=''
        return 0
    fi
    # From the rename onwards the temporary path may contain a user's
    # edited original. Never let the EXIT trap remove it unconditionally.
    if [[ -n $pending ]]; then
        held=$pending
        pending=''
        if ! mv --exchange --no-copy -T -- "$held" "$file"; then
            if unchanged "$held" "$planned"; then rm -f -- "$held"; fi
            return 1
        fi
    else
        directory=$(mktemp -d "$(dirname "$file")/.explorer-retire.XXXXXXXX") || return 1
        held=$directory/original
        if ! move_new "$file" "$held"; then
            rmdir -- "$directory" || echo "Check $directory for $file" >&2
            return 1
        fi
    fi
    if unchanged "$held" "$expected"; then
        rm -- "$held" || return 1
        if [[ -n ${directory:-} ]]; then rmdir -- "$directory" || return 1; fi
        return 0
    fi

    if [[ -n ${directory:-} ]]; then
        if move_new "$held" "$file"; then
            rmdir -- "$directory"
            echo "Kept a concurrent change to $file" >&2
            return 1
        fi
    elif unchanged "$file" "$planned" && mv --exchange --no-copy -T -- "$held" "$file" && unchanged "$held" "$planned"; then
        rm -- "$held"
        echo "Kept a concurrent change to $file" >&2
        return 1
    fi
    echo "Another edit was made to $file. Preserved the displaced entry at $held" >&2
    return 1
}
restore_files(){
    local file old failed=false
    for file in "${changed[@]}"; do
        old=$backup$file
        if [[ -f $old ]];then
            mkdir -p -- "$(dirname "$file")"
            pending=$(mktemp "$(dirname "$file")/.explorer-restore.XXXXXXXX")
            cp -p -- "$old" "$pending"
        elif ! grep -Fxq -- "$file" "$backup/created"; then
            echo "Missing backup for $file" >&2
            return 1
        fi
        if ! publish "$file" "${restoring[$file]}" "${before[$file]}"; then
            if [[ -n $pending ]]; then rm -f -- "$pending"; pending=''; fi
            "$rollback" || return 1
            failed=true
        fi
    done
    update_entries
    [[ $failed == false ]]
}
prepare_restore(){
    local file digest found candidate original current recorded

    [[ $(dirname "$backup") == "$installs" && -O $backup && -s $backup/after ]] || {
        echo 'Expected a completed backup from this installer and user' >&2; exit 1;
    }
    changed=()
    while IFS=$'\t' read -r digest file; do
        found=false
        for candidate in "${allowed[@]}"; do
            if [[ $file == "$candidate" ]];then found=true;break;fi
        done
        "$found" || { echo "Unknown desktop path: $file" >&2; exit 1; }
        if "$rollback" && [[ ! ${attempted[$file]+yes} ]]; then continue; fi
        if [[ -f $backup$file && ! -L $backup$file ]];then
            original=$(file_state "$backup$file")
        elif grep -Fxq -- "$file" "$backup/created"; then
            original=absent
        else
            echo "Missing original $file" >&2; exit 1
        fi
        before["$file"]=$original
        recorded=$original
        # Older backup manifests stored only the content digest.
        if [[ ! -f $backup/format ]];then recorded=${original%%:*};fi
        if [[ -f $backup/before ]] && ! grep -Fxq -- "$recorded"$'\t'"$file" "$backup/before"; then
            echo "Changed backup for $file" >&2; exit 1
        fi
        if ! current=$(file_state "$file"); then
            if "$rollback"; then continue; fi
            exit 1
        fi
        restoring["$file"]=$current
        if [[ $current == "$original" ]]; then continue; fi
        if [[ ! -f $backup/format ]];then current=${current%%:*};fi
        if [[ $current != "$digest" ]];then
            echo "Changed since install, refusing to overwrite $file" >&2
            if "$rollback"; then continue; fi
            exit 1
        fi
        changed+=("$file")
    done < "$backup/after"
}
if [[ $mode == --restore ]];then
    backup=$(realpath -e -- "$2")
    prepare_restore
    restore_files
    echo 'Restored desktop integration. Session data, settings and bookmarks were left in place.'
    exit 0
fi
recognized_executable(){
    local hash record legacy="$apps/file-explorer.desktop"
    [[ -x $local_exe && -f $local_exe && ! -L $local_exe ]] || return 1
    cmp -s -- "$exe" "$local_exe" && return 0
    hash=$(fingerprint "$local_exe") || return 1
    for record in "$installs"/before.*/after; do
        if [[ -f $record ]] && awk -F '\t' -v hash="$hash" -v exe="$local_exe" '
            $2==exe && ($1==hash || index($1,hash ":")==1) { found=1 }
            END { exit !found }
        ' "$record"; then return 0; fi
    done
    # The original README installed through Cargo without a digest record.
    # Check its manifest, legacy desktop entry and application identifiers
    # without running an unknown executable.
    local cargo="$bin/../.crates.toml"
    [[ -f $cargo && -f $legacy ]] &&
        grep -Eq '^"file-explorer [^"]+"[[:space:]]*=[[:space:]]*\["file-explorer"\]' "$cargo" &&
        grep -Fxq 'Exec=file-explorer %F' "$legacy" &&
        grep -Fxq 'StartupWMClass=dev.file-explorer' "$legacy" &&
        LC_ALL=C grep -aFq 'dev.file-explorer' "$local_exe" &&
        LC_ALL=C grep -aFq 'File Explorer' "$local_exe"
}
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
    system_files=(
        "$exe" /usr/share/applications/{dev.file-explorer,file-explorer}.desktop
        /usr/share/icons/hicolor/scalable/apps/dev.file-explorer.svg
        /usr/share/xdg-desktop-portal/portals/fileexplorer.portal
        "/usr/share/dbus-1/services/$service"
    )
    for file in "${local_files[@]}"; do
        if [[ -e $file || -L $file ]]; then
            "$migrate" || { echo "Existing user file $file. Use --package --migrate to back up and retire it." >&2; exit 1; }
            for packaged in "${system_files[@]}"; do
                if [[ $file -ef $packaged ]]; then
                    echo "User path aliases a packaged file: $file" >&2
                    exit 1
                fi
            done
            retire+=("$file")
        fi
    done
    if [[ -e $local_exe ]] && ! recognized_executable; then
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

# Snapshot all managed inputs before deriving replacements from them.
if [[ $mode != --stage ]]; then
    backup=$(mktemp -d "$installs/before.XXXXXXXX")
    incomplete=$backup
    printf '2\n' > "$backup/format"
    changed=("${destinations[@]}" "${retire[@]}" "$portal" "$config/mimeapps.list")
    if [[ -e $config/cosmic-mimeapps.list || -L $config/cosmic-mimeapps.list ]]; then
        changed+=("$config/cosmic-mimeapps.list")
    fi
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
        digest=$(file_state "$backup$file")
        before["$file"]=$digest
        printf '%s\t%s\n' "$digest" "$file" >> "$backup/before"
    done
fi

# A per-user portals.conf replaces the system file. Preserve every unrelated choice.
base="$template/cosmic-portals.conf.example"
IFS=: read -r -a config_dirs <<< "${XDG_CONFIG_DIRS:-/etc/xdg}"
IFS=: read -r -a data_dirs <<< "${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
for dir in "$config" "${config_dirs[@]}" /etc "$data" "${data_dirs[@]}" /usr/share; do
    [[ $dir == /* ]] || continue
    for name in cosmic-portals.conf portals.conf; do
        candidate="$dir/xdg-desktop-portal/$name"
        if [[ $mode != --stage && $candidate == "$portal" ]]; then candidate=$backup$portal; fi
        if [[ -f $candidate ]];then base=$candidate;break 2;fi
    done
done
awk '
  /^[[:space:]]*\[/ { preferred = 0 }
  /^[[:space:]]*\[preferred\][[:space:]]*$/ { preferred = 1; header = NR }
  preferred && /^[[:space:]]*default[[:space:]]*=/ { fallback = substr($0,index($0,"=")+1) }
  preferred && /^[[:space:]]*org\.freedesktop\.impl\.portal\.FileChooser[[:space:]]*=/ {
    chooser = substr($0,index($0,"=")+1)
    next
  }
  { lines[NR]=$0 }
  END {
    if (!header) exit 1
    n=split(chooser != "" ? chooser : (fallback != "" ? fallback : "cosmic;gtk;"), list, ";")
    for (i=1; i<=NR; ++i) {
      if (i in lines) print lines[i]
      if (i != header) continue
      printf "org.freedesktop.impl.portal.FileChooser=fileexplorer;"
      for (j=1; j<=n; ++j) {
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", list[j])
        if (list[j] != "" && list[j] != "fileexplorer") printf "%s;", list[j]
      }
      print ""
    }
  }
' "$base" > "$scratch/portals.conf" || { echo "Invalid portal preference file $base" >&2;exit 1; }
add_file "$scratch/portals.conf" "$portal" 600

if [[ $mode != --stage ]];then
    # Change only the directory default. A desktop-specific file in the
    # same config directory can take precedence over the generic one.
    for name in mimeapps.list cosmic-mimeapps.list; do
        file=$config/$name
        if [[ $name == cosmic-* && ! ${before[$file]+yes} ]]; then continue; fi
        input=/dev/null
        permissions=600
        if [[ -f $backup$file ]]; then
            input=$backup$file
            permissions=$(stat -c %a -- "$input")
        fi
        awk '
            BEGIN { handler="dev.file-explorer.desktop" }
            /^[[:space:]]*\[/ { defaults = 0 }
            /^[[:space:]]*\[Default Applications\][[:space:]]*$/ {
                defaults = 1
                header = NR
            }
            defaults && /^[[:space:]]*inode\/directory[[:space:]]*=/ {
                n=split(substr($0,index($0,"=")+1),list,";")
                for (j=1; j<=n; ++j) {
                    gsub(/^[[:space:]]+|[[:space:]]+$/, "", list[j])
                    if (list[j] != "" && list[j] != handler) fallback=fallback ";" list[j]
                }
                next
            }
            { lines[NR]=$0 }
            END {
                for (i=1; i<=NR; ++i) {
                    if (i in lines) print lines[i]
                    if (i == header) print "inode/directory=" handler fallback
                }
                if (!header) print "[Default Applications]\ninode/directory=" handler
            }
        ' "$input" > "$scratch/$name"
        add_file "$scratch/$name" "$file" "$permissions"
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
    for i in "${!sources[@]}"; do
        digest=$(file_state "${sources[i]}" "${modes[i]}")
        planned["${destinations[i]}"]=$digest
        printf '%s\t%s\n' "$digest" "${destinations[i]}" >> "$backup/after.tmp"
    done
    for file in "${retire[@]}"; do
        printf 'absent\t%s\n' "$file" >> "$backup/after.tmp"
    done
    mv -T "$backup/after.tmp" "$backup/after"
    incomplete=''
    echo "Backup: $backup"
    rollback=true
    for file in "${retire[@]}"; do
        publish "$file" "${before[$file]}" absent
    done
fi
for i in "${!sources[@]}"; do
    file=${destinations[i]}
    mkdir -p -- "$(dirname "$file")"
    pending=$(mktemp "$(dirname "$file")/.explorer-install.XXXXXXXX")
    install -m "${modes[i]}" "${sources[i]}" "$pending"
    if [[ $mode != --stage ]]; then
        publish "$file" "${before[$file]}" "${planned[$file]}"
    else
        move_new "$pending" "$file"
        pending=''
    fi
done
update_entries
if [[ $mode == --stage ]];then
    mkdir -p "$config"
    printf '[Default Applications]\ninode/directory=dev.file-explorer.desktop\n' > "$config/mimeapps.list"
    printf 'Staged in %s\n' "$home"
else
    test "$(XDG_CURRENT_DESKTOP=COSMIC xdg-mime query default inode/directory)" = dev.file-explorer.desktop
    LC_ALL=C XDG_CURRENT_DESKTOP=COSMIC gio mime inode/directory |
        awk 'NR==1 && $NF=="dev.file-explorer.desktop" { ok=1 } END { exit !ok }'
    while IFS=$'\t' read -r digest file; do
        current=$(file_state "$file")
        [[ $current == "$digest" ]] || { echo "Could not verify $file" >&2; exit 1; }
    done < "$backup/after"
    rollback=false
    echo 'Installed for the next desktop login. No running applications or services were stopped.'
fi
