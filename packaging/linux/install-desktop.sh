#!/bin/sh
set -eu

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
data_dir=${XDG_DATA_HOME:-"$HOME/.local/share"}

install -Dm644 "$repo_dir/packaging/linux/io.github.xadips.voidview.desktop" \
    "$data_dir/applications/io.github.xadips.voidview.desktop"
install -Dm644 "$repo_dir/crates/ui/assets/voidview-dock-icon.svg" \
    "$data_dir/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg"
