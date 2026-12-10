#!/bin/sh
# Install an extracted Voidview archive for the current user.
set -eu
umask 077

usage() {
    cat <<'HELP'
Usage: ./install-release.sh [install|rollback|uninstall] [--prefix DIR] [--version VERSION] [--autostart]
Install defaults to $XDG_DATA_HOME/voidview (or ~/.local/share/voidview).
--autostart explicitly enables the managed user systemd unit on install.
Rollback swaps the current and previous releases. Uninstall preserves profile data.
HELP
}
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
command=install
prefix=${XDG_DATA_HOME:-"$HOME/.local/share"}/voidview
# A script in a managed release can find its installation, including a custom prefix.
case $source_dir in
    */releases/*)
        installed_prefix=${source_dir%/releases/*}
        installed_version=${source_dir##*/}
        if [ -f "$source_dir/.voidview-release" ] && [ ! -L "$source_dir/.voidview-release" ] && printf '%s\n' "$installed_version" | cmp -s - "$source_dir/.voidview-release"; then
            prefix=$installed_prefix
        fi ;;
esac
version=
autostart=no
expected_current=
while [ "$#" -gt 0 ]; do
    case $1 in
        install|rollback|uninstall) command=$1 ;;
        --prefix) [ "$#" -ge 2 ] || { usage >&2; exit 2; }; prefix=$2; shift ;;
        --version) [ "$#" -ge 2 ] || { usage >&2; exit 2; }; version=$2; shift ;;
        --autostart) autostart=yes ;;
        --expected-current) [ "$#" -ge 2 ] || { usage >&2; exit 2; }; expected_current=$2; shift ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done
case $prefix in /*) ;; *) echo 'Prefix must be an absolute path' >&2; exit 2 ;; esac
if printf '%s' "$prefix" | LC_ALL=C grep -q '[[:cntrl:]]'; then echo 'Control character in prefix is unsupported' >&2; exit 2; fi
[ "$command" = install ] || [ "$autostart" = no ] || { echo '--autostart requires install' >&2; exit 2; }
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
case $data in /*) ;; *) echo 'XDG_DATA_HOME must be absolute' >&2; exit 2 ;; esac
config=${XDG_CONFIG_HOME:-"$HOME/.config"}
case $config in /*) ;; *) echo 'XDG_CONFIG_HOME must be absolute' >&2; exit 2 ;; esac
mkdir -p "$prefix"
prefix=$(CDPATH= cd -- "$prefix" && pwd -P)
# Do not redirect into a symlink or truncate an existing lock file.
[ ! -L "$prefix/.install.lock" ] || { echo 'Install lock is a symlink' >&2; exit 1; }
[ ! -e "$prefix/.install.lock" ] || [ -f "$prefix/.install.lock" ] || { echo 'Install lock is not a regular file' >&2; exit 1; }
exec 9>>"$prefix/.install.lock"
[ ! -L "$prefix/.install.lock" ] && [ -f "$prefix/.install.lock" ] && [ "$(stat -Lc '%d:%i' "$prefix/.install.lock")" = "$(stat -Lc '%d:%i' /proc/self/fd/9)" ] || { echo 'Install lock changed while opening' >&2; exit 1; }
if [ -n "$expected_current" ]; then
    flock -x -w 30 9 || { echo 'Timed out waiting for the install lock' >&2; exit 1; }
else
    flock -x 9
fi
[ ! -L "$prefix/releases" ] || { echo 'releases is a symlink' >&2; exit 1; }
mkdir -p "$prefix/releases"
entry=$data/applications/io.github.xadips.voidview.desktop
icon=$data/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg
icon_target=$prefix/current/share/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg
source_icon=$source_dir/share/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg
unit=$config/systemd/user/io.github.xadips.voidview.service
marker='# Managed by Voidview archive installer'
# Desktop Exec values have both desktop-file and command-line escaping layers.
escaped=$(printf '%s' "$prefix/current/bin/voidview" | sed 's/\\/\\\\\\\\/g; s/"/\\\\"/g; s/`/\\\\`/g; s/\$/\\\\$/g; s/%/%%/g')
legacy_exec=$(printf 'Exec="%s"' "$escaped")
expected_exec=$legacy_exec
# GLib checks argv[0] before expanding desktop field codes.
case $prefix in *%*) expected_exec=$(printf 'Exec=/usr/bin/env -- "%s"' "$escaped") ;; esac
managed_exec() {
    grep -Fx -- "$expected_exec" "$entry" >/dev/null || grep -Fx -- "$legacy_exec" "$entry" >/dev/null
}
unit_escaped=$(printf '%s' "$prefix/current/bin/voidview" | sed 's/\\/\\\\/g; s/"/\\"/g; s/%/%%/g')
expected_unit_exec=$(printf 'ExecStart="%s"' "$unit_escaped")
link_target() { [ -L "$1" ] && readlink "$1" || :; }
valid_release() {
    case $1 in releases/*) v=${1#releases/} ;; *) return 1 ;; esac
    case $v in ''|.|..|*[!A-Za-z0-9._+-]*) return 1 ;; esac
    [ -d "$prefix/$1" ] && [ ! -L "$prefix/$1" ] && [ -f "$prefix/$1/.voidview-release" ] && [ ! -L "$prefix/$1/.voidview-release" ] && printf '%s\n' "$v" | cmp -s - "$prefix/$1/.voidview-release"
}
replace_link() {
    name=$1 target=$2
    tmp=$prefix/."$name".$$
    rm -f "$tmp"
    ln -s "$target" "$tmp"
    mv -Tf "$tmp" "$prefix/$name"
}
current=$(link_target "$prefix/current")
previous=$(link_target "$prefix/previous")
[ ! -e "$prefix/current" ] || [ -L "$prefix/current" ] || { echo 'current is not a symlink' >&2; exit 1; }
[ ! -e "$prefix/previous" ] || [ -L "$prefix/previous" ] || { echo 'previous is not a symlink' >&2; exit 1; }
[ -z "$current" ] || valid_release "$current" || { echo 'current does not point to a managed release' >&2; exit 1; }
[ -z "$previous" ] || valid_release "$previous" || { echo 'previous does not point to a managed release' >&2; exit 1; }
if [ -n "$expected_current" ] && [ "$current" != "releases/$expected_current" ]; then
    echo 'Current release changed during the update' >&2; exit 1
fi
case $command in
rollback)
    [ -n "$current" ] && [ -n "$previous" ] || { echo 'No previous release to roll back to' >&2; exit 1; }
    replace_link current "$previous"
    if ! replace_link previous "$current"; then replace_link current "$current"; exit 1; fi
    echo "Voidview now uses $previous"
    exit 0 ;;
uninstall)
    if [ -f "$unit" ] && [ ! -L "$unit" ] && [ "$(sed -n '1p' "$unit")" = '# Managed by Voidview desktop integration' ] && grep -Fx -- "$expected_unit_exec" "$unit" >/dev/null; then
        # A rollback may select an older binary without installer support. Try the
        # script's companion first, then the managed current and previous releases.
        disabled=no
        for binary in "$source_dir/bin/voidview" "$prefix/current/bin/voidview" "$prefix/previous/bin/voidview"; do
            if [ -x "$binary" ] && "$binary" --installer-autostart disable --installed-executable "$prefix/current/bin/voidview"; then
                disabled=yes
                break
            fi
        done
        [ "$disabled" = yes ] || { echo 'Cannot disable managed autostart' >&2; exit 1; }
    fi
    if [ -f "$entry" ] && [ ! -L "$entry" ] && [ "$(sed -n '1p' "$entry")" = "$marker" ] && managed_exec; then rm -f "$entry"; fi
    if [ "$(link_target "$icon")" = "$icon_target" ]; then rm -f "$icon"; fi
    [ -z "$current" ] || rm -f "$prefix/current"
    [ -z "$previous" ] || rm -f "$prefix/previous"
    for dir in "$prefix"/releases/*; do
        valid_release "releases/${dir##*/}" || continue
        rm -rf -- "$dir"
    done
    rmdir "$prefix/releases" 2>/dev/null || :
    echo 'Voidview removed; profile data was preserved.'
    exit 0 ;;
esac
if [ -z "$version" ]; then
    base=${source_dir##*/}
    case $base in voidview-*-x86_64-unknown-linux-gnu) version=${base#voidview-}; version=${version%-x86_64-unknown-linux-gnu} ;; esac
fi
case $version in ''|.|..|*[!A-Za-z0-9._+-]*) echo 'Supply a valid --version' >&2; exit 2 ;; esac
case $prefix/ in "$source_dir/"*) echo 'Installation prefix must not be inside the source archive' >&2; exit 1 ;; esac
[ -x "$source_dir/bin/voidview" ] && [ -f "$source_icon" ] || { echo 'Incomplete extracted archive' >&2; exit 1; }
reuse_previous=no
if [ -e "$prefix/releases/$version" ] || [ -L "$prefix/releases/$version" ]; then
    if [ "$previous" = "releases/$version" ] && valid_release "$previous"; then
        reuse_previous=yes
    else
        echo 'Release version already exists' >&2; exit 1
    fi
fi
if [ -e "$entry" ] || [ -L "$entry" ]; then
    [ -f "$entry" ] && [ ! -L "$entry" ] && [ "$(sed -n '1p' "$entry")" = "$marker" ] || { echo "Desktop entry belongs to another installation: $entry" >&2; exit 1; }
    # A managed entry from a different prefix must not be silently taken over.
    [ -n "$current" ] && managed_exec || { echo "Desktop entry belongs to another installation: $entry" >&2; exit 1; }
fi
icon_copy=no
if [ -e "$icon" ] || [ -L "$icon" ]; then
    if [ "$(link_target "$icon")" = "$icon_target" ]; then
        :
    # A source checkout's desktop installer copies this same icon.
    elif [ -f "$icon" ] && [ ! -L "$icon" ] && cmp -s -- "$icon" "$source_icon"; then
        icon_copy=yes
    else
        echo "Icon belongs to another installation: $icon" >&2; exit 1
    fi
fi
stage=$prefix/releases/.install-$$
backup=$prefix/releases/.previous-$$
backup_new=no
entry_new=no
entry_upgraded=no
entry_backup=
entry_tmp=
icon_new=no
icon_backup=
icon_tmp_dir=
activated=no
release_new=no
stage_new=no
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        if [ "$activated" = yes ]; then
            if [ -n "$current" ]; then replace_link current "$current"; else rm -f "$prefix/current"; fi
            if [ -n "$previous" ]; then replace_link previous "$previous"; else rm -f "$prefix/previous"; fi
        fi
        [ "$entry_upgraded" = no ] || mv -f -- "$entry_backup" "$entry"
        [ "$entry_new" = no ] || rm -f "$entry"
        if [ "$(link_target "$icon")" = "$icon_target" ]; then
            if [ -n "$icon_backup" ]; then mv -f -- "$icon_backup" "$icon"
            elif [ "$icon_new" = yes ]; then rm -f "$icon"; fi
        fi
        [ "$release_new" = no ] || rm -rf -- "$prefix/releases/$version"
        if [ "$backup_new" = yes ] && [ -d "$backup" ]; then mv -T -- "$backup" "$prefix/releases/$version"; fi
    fi
    [ "$stage_new" = no ] || rm -rf -- "$stage"
    [ -z "$entry_backup" ] || rm -f -- "$entry_backup"
    [ -z "$entry_tmp" ] || rm -f -- "$entry_tmp"
    [ -z "$icon_backup" ] || rm -f -- "$icon_backup"
    [ -z "$icon_tmp_dir" ] || rm -rf -- "$icon_tmp_dir"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$stage"
stage_new=yes
cp -a "$source_dir/." "$stage/"
chmod -R go-rwx "$stage"
rm -f "$stage/.voidview-release"
printf '%s\n' "$version" > "$stage/.voidview-release"
if [ "$reuse_previous" = yes ]; then
    [ -z "$(find "$prefix/releases/$version" ! -type d ! -type f -print -quit)" ] || { echo 'Existing release contains an unexpected file type' >&2; exit 1; }
    diff -qr --no-dereference "$stage" "$prefix/releases/$version" >/dev/null || { echo 'Existing release differs from the verified archive' >&2; exit 1; }
    [ ! -e "$backup" ] && [ ! -L "$backup" ] || { echo 'Release backup already exists' >&2; exit 1; }
    backup_new=yes
    mv -T -- "$prefix/releases/$version" "$backup"
fi
release_new=yes
mv -T "$stage" "$prefix/releases/$version"
stage_new=no
mkdir -p "$(dirname "$entry")" "$(dirname "$icon")"
if [ ! -e "$entry" ]; then
    entry_tmp=$(mktemp "$entry.tmp.XXXXXX")
    { printf '%s\n' "$marker" '[Desktop Entry]' 'Type=Application' 'Name=Voidview' 'Comment=Warframe companion'; printf '%s\n' "$expected_exec"; printf '%s\n' 'Icon=io.github.xadips.voidview' 'StartupWMClass=io.github.xadips.voidview' 'Categories=Game;' 'Terminal=false'; } > "$entry_tmp"
    mv -T "$entry_tmp" "$entry"
    entry_new=yes
elif [ "$legacy_exec" != "$expected_exec" ] && grep -Fx -- "$legacy_exec" "$entry" >/dev/null; then
    entry_backup=$(mktemp "$entry.backup.XXXXXX")
    cp -p -- "$entry" "$entry_backup"
    entry_tmp=$(mktemp "$entry.tmp.XXXXXX")
    while IFS= read -r line || [ -n "$line" ]; do
        if [ "$line" = "$legacy_exec" ]; then printf '%s\n' "$expected_exec"; else printf '%s\n' "$line"; fi
    done < "$entry" > "$entry_tmp"
    entry_upgraded=yes
    mv -f -- "$entry_tmp" "$entry"
fi
if [ "$icon_copy" = yes ]; then
    icon_backup=$(mktemp "$icon.backup.XXXXXX")
    cp -p -- "$icon" "$icon_backup"
    icon_tmp_dir=$(mktemp -d "$icon.tmp.XXXXXX")
    ln -s "$icon_target" "$icon_tmp_dir/icon"
    mv -T -- "$icon_tmp_dir/icon" "$icon"
elif [ ! -L "$icon" ]; then
    icon_new=yes
    ln -s "$icon_target" "$icon"
fi
# Set rollback first; a failed activation leaves current unchanged.
activated=yes
if [ -n "$current" ]; then replace_link previous "$current"; else rm -f "$prefix/previous"; fi
replace_link current "releases/$version"
if [ "$autostart" = yes ]; then "$prefix/current/bin/voidview" --installer-autostart enable --installed-executable "$prefix/current/bin/voidview"; fi
trap - EXIT HUP INT TERM
[ "$backup_new" = no ] || rm -rf -- "$backup" || echo 'Warning: could not remove old release backup' >&2
[ -z "$entry_backup" ] || rm -f -- "$entry_backup" || echo 'Warning: could not remove desktop entry backup' >&2
[ -z "$icon_backup" ] || rm -f -- "$icon_backup" || echo 'Warning: could not remove icon backup' >&2
[ -z "$icon_tmp_dir" ] || rm -rf -- "$icon_tmp_dir" || echo 'Warning: could not remove icon staging directory' >&2
echo "Installed Voidview $version in $prefix"
