#!/bin/sh
# Screenshots of the app on a virtual screen of a phone's size. Runs inside the build container.
#   shots.sh OUTDIR light|dark PAGE...        MODE="2160x1080 scale 2.25" for the Gemini
set -eu
out=$1 theme=$2; shift 2
mkdir -p "$out"
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export GSK_RENDERER=${GSK_RENDERER:-cairo} ADW_DEBUG_COLOR_SCHEME=prefer-$theme CHECKUP_TIMING=1
mkdir -p "$HOME" && mkdir -p -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$HOME/.config/gtk-4.0" && printf '[Settings]\ngtk-font-name=Inter 11\ngtk-decoration-layout=:\n' > "$HOME/.config/gtk-4.0/settings.ini"
[ -n "${DEMO:-}" ] && python3 /work/src/tools/demo.py
cat > /tmp/sway.conf <<C
output HEADLESS-1 mode ${MODE:-1080x2200 scale 2.75}
default_border none
seat * hide_cursor 1
exec sh -c '/tmp/go.sh; swaymsg exit'
C
cat > /tmp/go.sh <<C
#!/bin/sh
for p in $*; do
  CHECKUP_PAGE=\$p /work/target/debug/checkup-gtk 2>&1 | grep -v -i -E "warning|^$" >&2 &
  sleep ${WAIT:-2}
  # PRESS="Tab space" and so on: keys to send first
  for k in ${PRESS:-}; do wtype -k \$k; sleep 0.2; done
  [ -z "${PRESS:-}" ] || sleep 1.6
  grim "$out/\$p-$theme.png"
  pkill checkup-gtk || kill \$(pidof checkup-gtk) || true
  sleep 0.2
done
C
chmod +x /tmp/go.sh
dbus-run-session -- sway -c /tmp/sway.conf 2>&1 | grep -v -E "wlr|sway" || true
