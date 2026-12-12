#!/usr/bin/env bash
# Include tracked build inputs from the worktree, including staged additions.
set -euo pipefail
cd "$(dirname "$0")/.."
release=1
source_only=false
output=target/arch
while (($#)); do
    case "$1" in
        --pkgrel) release=${2:?positive package release required}; shift 2 ;;
        --output) output=${2:?output path required}; shift 2 ;;
        --offline) export CARGO_NET_OFFLINE=true; shift ;;
        --source-only) source_only=true; shift ;;
        *) echo "Usage: $0 [--pkgrel N] [--output DIRECTORY] [--offline] [--source-only]" >&2; exit 2 ;;
    esac
done
[[ $EUID -ne 0 && $release =~ ^[1-9][0-9]*$ ]] || { echo 'Build as a normal user with a positive pkgrel' >&2; exit 2; }
version=$(awk -F '"' '/^version = "/ { print $2; exit }' crates/app/Cargo.toml)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
version+=.r$(git rev-list --count HEAD).g$(git rev-parse --short=10 HEAD)
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
export LC_ALL=C
output=$(realpath -m -- "$output")
trees=(crates/app crates/core crates/fs crates/drag-icon vendor/gpui-pre-linux)
for tree in "${trees[@]}"; do
    path=$(realpath -e -- "$tree")
    [[ $output != "$path" && $output != "$path/"* ]] || {
        echo "Package output cannot be inside $tree" >&2
        exit 2
    }
done
mkdir -p -- "$output"
name=file-explorer-$version
out="$output/$name-$release"
mkdir "$out" || { echo "Use a new --pkgrel or clean output directory. Keeping $out" >&2; exit 1; }
# Include build inputs, installed docs and their benchmark. Never include target,
# screenshots, Git state, unrelated platform work, or home-directory settings.
{
    git ls-files --cached -z -- "${trees[@]}" ':(exclude,glob)**/target/**' |
        while IFS= read -r -d '' path; do
            if [[ -e $path || -L $path ]]; then printf '%s\0' "$path"; fi
        done
    printf '%s\0' Cargo.toml Cargo.lock README.md docs/{cosmic,release,performance,backlog}.md \
        packaging/arch/LICENSE-MIT scripts/install-cosmic.sh scripts/bench-wayland.sh \
        packaging/linux/{file-explorer.desktop,dev.file-explorer.desktop,dev.file-explorer.Service.desktop,dev.file-explorer.svg,cosmic-portals.conf.example,fileexplorer.portal,org.freedesktop.impl.portal.desktop.fileexplorer.service.in}
} | sort -zu > "$out/inputs"
while IFS= read -r -d '' path; do
    [[ -f $path && ! -L $path ]] || { echo "Invalid build input $path" >&2; exit 1; }
done < "$out/inputs"
tar --null --no-recursion --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
    --transform="s,^,$name/," -T "$out/inputs" -cf - | zstd -q -T2 -o "$out/$name.tar.zst"
digest=$(sha256sum < "$out/$name.tar.zst")
sed -e "s/@VERSION@/$version/g" -e "s/@RELEASE@/$release/g" -e "s/@SHA256@/${digest%% *}/g" \
    packaging/arch/PKGBUILD.in > "$out/PKGBUILD"
cd "$out"
export PKGDEST="$out" SRCDEST="$out" SRCPKGDEST="$out" BUILDDIR="$out"
makepkg --printsrcinfo > .SRCINFO
makepkg --verifysource --nocolor
printf 'Source and PKGBUILD in %s\n' "$out"
if ! "$source_only"; then
    makepkg --nocolor --nosign --clean --check
    makepkg --packagelist
fi
