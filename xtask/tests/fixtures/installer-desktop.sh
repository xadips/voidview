#!/bin/sh
set -eu
if [ "$#" = 0 ]; then printf 'launched' > "$LAUNCH_LOG"; exit 0; fi
[ "$1" = '--installer-autostart' ] && [ "$3" = '--installed-executable' ] || exit 2
if [ "${FAIL_AUTOSTART:-}" = yes ]; then printf 'failure' > "$LAUNCH_LOG.autostart"; exit 1; fi
if [ "${SIGNAL_INSTALL:-}" = yes ]; then
    printf 'signal' > "$LAUNCH_LOG.autostart"
    kill -TERM "$PPID"
    exit 0
fi
unit=$XDG_CONFIG_HOME/systemd/user/io.github.xadips.voidview.service
mkdir -p "$(dirname "$unit")"
case $2 in
    enable) printf '# Managed by Voidview desktop integration\nExecStart="%s"\n' "$4" > "$unit" ;;
    disable) rm -f "$unit" ;;
    *) exit 2 ;;
esac
