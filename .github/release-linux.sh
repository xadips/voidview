#!/usr/bin/env bash
set -euo pipefail

target=x86_64-unknown-linux-gnu
bin_dir="$CARGO_TARGET_DIR/$target/release"
archives=/work/archives
release_tool="$CARGO_TARGET_DIR/$target/debug/xtask"
installer_tests=(cargo test --locked -p xtask --test install_release --target "$target")

case "$1" in
  build)
    mkdir -p "$HOME" "$archives"
    cargo build --locked -p xtask --target "$target"
    "${installer_tests[@]}" --no-run
    "$release_tool" package build --target "$target" --target-dir "$CARGO_TARGET_DIR"
    binary="$bin_dir/voidview"
    readelf -d "$binary"
    readelf --version-info "$binary" > /work/elf-versions.txt
    glibc=$(sed -nE 's/.*Name: GLIBC_([0-9.]+).*/\1/p' /work/elf-versions.txt | sort -V | tail -1)
    test -n "$glibc"
    test "$(printf '%s\n' "$glibc" 2.35 | sort -V | tail -1)" = 2.35
    ldd "$binary"
    "$release_tool" package archive --target "$target" --bin-dir "$bin_dir" \
      --forbid-path "$CARGO_TARGET_DIR" --output-dir "$archives" \
      --licenses /work/THIRD_PARTY_LICENSES.txt
    "$release_tool" package build-smoke --target "$target" \
      --target-dir "$CARGO_TARGET_DIR" > /work/harness-path
    test -x "$(cat /work/harness-path)"
    if [[ -n "${VOIDVIEW_SCCACHE:-}" ]]; then "$VOIDVIEW_SCCACHE" --show-stats || true; fi
    ;;
  smoke)
    archive=("$archives"/*.tar.gz)
    test "${#archive[@]}" = 1
    export XDG_RUNTIME_DIR
    XDG_RUNTIME_DIR=$(mktemp -d)
    scratch=$(mktemp -d)
    trap 'jobs -pr | xargs -r kill; rm -rf -- "$XDG_RUNTIME_DIR" "$scratch"' EXIT
    extracted="$scratch/Extracted Voidview release"
    "$release_tool" package smoke --archive "${archive[0]}" \
      --harness "$(cat /work/harness-path)" --extract-dir "$extracted"
    packages=("$extracted"/*)
    test "${#packages[@]}" = 1
    VOIDVIEW_REQUIRE_DESKTOP_TOOLS=1 VOIDVIEW_TEST_DESKTOP="${packages[0]}" \
      "${installer_tests[@]}" --offline -- --include-ignored
    executable="${packages[0]}/bin/voidview"
    mkdir "$scratch/Unrelated working directory"
    cd "$scratch/Unrelated working directory"
    unset VOIDVIEW_MODELS_DIR
    printf 'xwayland disable\ndefault_border none\noutput * mode 1280x800 scale 1\n' > "$scratch/sway.conf"
    export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
    export LIBSEAT_BACKEND=noop
    sway --config "$scratch/sway.conf" > "$scratch/sway.log" 2>&1 &
    for attempt in {1..100}; do
      displays=("$XDG_RUNTIME_DIR"/wayland-*)
      sockets=("$XDG_RUNTIME_DIR"/sway-ipc.*.sock)
      if [[ -S "${displays[0]}" && -S "${sockets[0]}" ]]; then break; fi
      sleep 0.1
    done
    if [[ ! -S "${displays[0]}" || ! -S "${sockets[0]}" ]]; then cat "$scratch/sway.log"; exit 1; fi
    export WAYLAND_DISPLAY="${displays[0]##*/}" SWAYSOCK="${sockets[0]}"
    for renderer in femtovg-wgpu software; do
      flags=()
      if [[ "$renderer" == software ]]; then flags=(--renderer software); fi
      profile="$scratch/profile $renderer"
      # Exercise the default wgpu path via Mesa's CPU adapter on a GPU-less runner.
      VOIDVIEW_HOME="$profile" SLINT_WGPU_CPU=1 \
        dbus-run-session -- "$executable" --page collection "${flags[@]}" > "$scratch/app.log" 2>&1 &
      app=$!
      visible=false
      for attempt in {1..150}; do
        if ! kill -0 "$app" 2>/dev/null; then break; fi
        if swaymsg -rt get_tree | jq -e 'any(.. | objects; .app_id == "io.github.xadips.voidview")' >/dev/null; then
          visible=true
          break
        fi
        sleep 0.1
      done
      cat "$scratch/app.log"
      test "$visible" = true
      grep -Eq "renderer selected.*renderer=$renderer([[:space:]]|$)" "$profile"/state/logs/*.log
      swaymsg '[app_id="io.github.xadips.voidview"] kill' > /dev/null
      for attempt in {1..50}; do
        if ! kill -0 "$app" 2>/dev/null; then break; fi
        sleep 0.1
      done
      ! kill -0 "$app" 2>/dev/null
      wait "$app"
      "$release_tool" package smoke-log --archive "${archive[0]}" --profile "$profile"
    done
    ;;
  *) exit 2 ;;
esac
