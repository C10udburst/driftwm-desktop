#!/usr/bin/env bash
# debug.sh — develop driftwm-desktop against a real compositor with no monitor attached.
#
# Stack:  weston (headless)  ←  driftwm (nested winit backend)  ←  driftwm-desktop
# Screenshots come from weston, so they capture whatever driftwm painted — including the
# canvas, the icons and the widget rule effects.
#
#   ./debug.sh up          start weston + driftwm; write debug/run/env
#   ./debug.sh app         start driftwm-desktop inside the stack (fixture dir debug/desktop)
#   ./debug.sh shot NAME   capture the whole canvas to debug/shots/NAME.png
#   ./debug.sh shotw ID    one window's own surface (driftwm writes to CWD; moved here)
#   ./debug.sh state       `driftwm msg state --json` from the debug instance
#   ./debug.sh msg ARGS    any `driftwm msg` command against the debug instance
#   ./debug.sh menu        ask the running instance to open the desktop context menu
#   ./debug.sh dialogs     drive the dialogs' buttons; check each answers and closes
#   ./debug.sh menuclick   click every menu row, submenu pages included; report dead rows
#   ./debug.sh apps        print what GIO sees, per MIME type
#   ./debug.sh shell       interactive shell with the stack's environment loaded
#   ./debug.sh smoke       up + app + settle + state + shot, then down (KEEP=1 to leave up)
#   ./debug.sh down        tear down      clean  remove the whole sandbox
#
# Two Wayland displays exist and mixing them up is the one real trap here:
#   $WESTON_DISPLAY   (headless-0)  — weston itself; used by weston-screenshooter
#   $WAYLAND_DISPLAY  (wayland-N)   — driftwm, chosen by driftwm at boot; used by our app,
#                                     our windows, the widget rule, and `driftwm msg`.
# `up` reads both from the logs and writes them to debug/run/env, so nothing is guessed.

set -euo pipefail

REPO="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
DEBUG_DIR="${DEBUG_DIR:-$REPO/debug}"

# Defaults from the authoring sandbox; override by env, e.g. `DRIFTWM=./result/bin/driftwm`.
#
# DRIFTWM must accept `widget = "movable"` (driftwm PR #349). The released 0.21.1 binary does
# not — it fails --check-config with `invalid type: string "movable", expected a boolean` —
# and `up` refuses to continue on that instead of debugging drags against a compositor that
# can never move a widget.
WESTON="${WESTON:-/nix/store/85b3zg4cl4r7pxy714d6mb5avjb88wyr-weston-15.0.1/bin/}"
DRIFTWM="${DRIFTWM:-/nix/store/i1dl0kkgzfnx89lrkh9achsxvqb93hli-driftwm-0.21.1/bin/driftwm}"
DESKTOP_BIN="${DESKTOP_BIN:-}"             # empty → `cargo run` from this source tree
SOCKET_NAME="${SOCKET_NAME:-headless-0}"   # weston's socket name
WIDTH="${WIDTH:-1024}"
HEIGHT="${HEIGHT:-768}"
# weston's pixman renderer cannot mmap the dmabuf buffers a nested GL compositor presents
# ("dmabuf import failed to mmap"), so the renderer is a knob: RENDERER=gl for a machine
# whose mesa can do it, pixman where only CPU buffers exist.
RENDERER="${RENDERER:-pixman}"

RUN="$DEBUG_DIR/run"                        # private XDG_RUNTIME_DIR for the stack
LOGS="$DEBUG_DIR/logs"
SHOTS="$DEBUG_DIR/shots"
FIXTURE="$DEBUG_DIR/desktop"
ENV_FILE="$RUN/env"

log()  { printf '\033[36m[debug]\033[0m %s\n' "$*" >&2; }
warn() { printf '\033[33m[debug]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[31m[debug]\033[0m %s\n' "$*" >&2; exit 1; }

# --------------------------------------------------------------------------- helpers

need_dirs() {
  mkdir -p "$RUN" "$LOGS" "$SHOTS" "$FIXTURE"
  # weston refuses a runtime dir it does not own exclusively, and says so only as a warning.
  chmod 700 "$RUN" 2>/dev/null || true
}

# Known-content desktop dir, so grid placement, icons and menus are reproducible.
fixture_contents() {
  touch "$FIXTURE/notes.txt" "$FIXTURE/todo.md" "$FIXTURE/photo.jpg" 2>/dev/null || true
  mkdir -p "$FIXTURE/projects" "$FIXTURE/.hidden-dir"
  cat > "$FIXTURE/url.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=DriftWM Docs
Icon=text-html
Exec=xdg-open https://github.com/malbiruk/driftwm
Actions=Issues;Discussions;

[Desktop Action Issues]
Name=Issues
Exec=xdg-open https://github.com/malbiruk/driftwm/issues

[Desktop Action Discussions]
Name=Discussions
Exec=xdg-open https://github.com/malbiruk/driftwm/discussions
EOF
}

# First Wayland socket file in the runtime dir (weston names it from --socket, driftwm
# names its own wayland-N), printed as the display name.
detect_display() {
  local f
  for f in "$RUN/$SOCKET_NAME" "$RUN"/wayland-*; do
    [ -S "$f" ] && { basename -- "$f"; return 0; }
  done
  return 1
}

wait_for() { # wait_for <seconds> <description> <test-cmd...>
  local deadline=$(( SECONDS + ${1%%.*} )) desc="$2"; shift 2
  until "$@" >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$deadline" ] || die "timed out waiting for $desc"
    sleep 0.2
  done
}

# Log line driftwm prints once it has its own display, e.g. "Listening on WAYLAND_DISPLAY=wayland-1".
driftwm_display() { sed -n 's/.*Listening on WAYLAND_DISPLAY=\([A-Za-z0-9._-]*\).*/\1/p' "$LOGS/driftwm.log" 2>/dev/null | head -1; }

pid_of() { [ -f "$RUN/$1.pid" ] && kill -0 "$(cat "$RUN/$1.pid")" 2>/dev/null; }

# --------------------------------------------------------------------------- env file

# A private session bus: portals (Open With…, Properties) and our own
# org.driftwm.Desktop IPC need one, and a headless sandbox usually has none.
# A private session bus, always, unless SHARE_BUS=1. On the caller's bus our desktop has to
# win `org.driftwm.Desktop`, and if a real driftwm-desktop is running in the session that
# debugging this one is — the usual case, since the bug being chased is on that desktop — the
# debug instance exits at once and every experiment below quietly measures someone else's
# process. A private bus also makes portal behaviour deterministic (absent, so the fallback
# path is the one exercised).
start_bus() {
  if [ "${SHARE_BUS:-0}" = "1" ] && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    printf '%s\n' "$DBUS_SESSION_BUS_ADDRESS" > "$RUN/bus.addr"
    warn "reusing the caller's session bus (SHARE_BUS=1): org.driftwm.Desktop may be taken"
    return 0
  fi
  command -v dbus-daemon >/dev/null 2>&1 || { warn "no dbus-daemon: portals and org.driftwm.Desktop will be unavailable"; return 1; }
  rm -f "$RUN/bus.addr"
  dbus-daemon --session --print-address=3 3>"$RUN/bus.addr" >"$LOGS/dbus.log" 2>&1 &
  echo $! > "$RUN/dbus.pid"
  wait_for 10 "private session bus" test -s "$RUN/bus.addr"
  log "private session bus: $(cat "$RUN/bus.addr")"
}

write_env() { # write_env <weston_display> <driftwm_display>
  local wdisp="$1" ddisp="$2" bus=""
  [ -s "$RUN/bus.addr" ] && bus="$(cat "$RUN/bus.addr")"
  cat > "$ENV_FILE" <<EOF
# generated by debug.sh — eval "\$(./debug.sh --print-env)" to join the stack
export XDG_RUNTIME_DIR="$RUN"
export WESTON_DISPLAY="$wdisp"
export WAYLAND_DISPLAY="$ddisp"                      # driftwm: our app, our windows, msg
export DRIFTWM_SOCKET="$RUN/driftwm/ipc-$ddisp.sock"
export DBUS_SESSION_BUS_ADDRESS="$bus"
export XDG_CONFIG_HOME="\$HOME/.config"
export XDG_STATE_HOME="$RUN/state"
export XDG_DATA_HOME="$RUN/data"
# The caller's data dirs, kept: without them the nested session sees no hicolor icons, no
# shared-mime-info and no installed applications, and every screenshot taken here shows
# placeholder pixmaps and an empty "Open With" — facts about the harness, not about the app.
export XDG_DATA_DIRS="${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export QT_QPA_PLATFORM=wayland
export QT_WAYLAND_DISABLE_WINDOWDECORATION=1
export WAYLAND_DEBUG="\${WAYLAND_DEBUG:-}"
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe NO_AT_BRIDGE=1
export DRIFTWM_DESKTOP_DEBUG=1
EOF
}

load_env() { [ -f "$ENV_FILE" ] || die "stack is not up; run ./debug.sh up first"; source "$ENV_FILE"; }

# --------------------------------------------------------------------------- stack

cmd_up() {
  need_dirs; fixture_contents
  [ -x "${WESTON}weston" ] || die "weston not found at ${WESTON}weston (set WESTON=...)"
  [ -x "$DRIFTWM" ]        || die "driftwm not found at $DRIFTWM (set DRIFTWM=...)"
  local cfg="$DEBUG_DIR/driftwm.toml"
  [ -f "$cfg" ]            || die "missing $cfg (it ships in the repo)"

  if pid_of driftwm; then log "stack already up"; return 0; fi

  mkdir -p "$RUN/state" "$RUN/data"
  rm -f "$RUN"/wayland-* "$RUN/$SOCKET_NAME" 2>/dev/null || true
  start_bus || true

  # Say which renderer is actually going to be used: a log line that claims pixman while
  # the command line says gl is the kind of lie that wastes an afternoon on a capture bug.
  log "weston: headless/$RENDERER ${WIDTH}x${HEIGHT} socket=$SOCKET_NAME"
  XDG_RUNTIME_DIR="$RUN" "${WESTON}weston" \
      --debug --backend=headless --renderer="$RENDERER" \
      --width="$WIDTH" --height="$HEIGHT" --socket="$SOCKET_NAME" --idle-time=0 \
      > "$LOGS/weston.log" 2>&1 &
  echo $! > "$RUN/weston.pid"
  wait_for 15 "weston wayland socket" detect_display
  local wdisp; wdisp="$(detect_display)"
  log "weston up: $wdisp"

  # The harness config is the config we ship as documentation — same rules, same code path.
  if ! "$DRIFTWM" --check-config --config "$cfg" > "$LOGS/check-config.log" 2>&1; then
    cat "$LOGS/check-config.log" >&2
    die "this driftwm rejects \`widget = \"movable\"\` (PR #349) — point DRIFTWM= at a newer build"
  fi

  log "driftwm: nested winit backend"
  ( XDG_RUNTIME_DIR="$RUN" WAYLAND_DISPLAY="$wdisp" exec "$DRIFTWM" --backend winit --config "$cfg" ) \
      > "$LOGS/driftwm.log" 2>&1 &
  echo $! > "$RUN/driftwm.pid"

  # driftwm picks its own display name (wayland-N); read it from the log, never guess it.
  local ddisp="" deadline=$(( SECONDS + 20 ))
  while :; do
    ddisp="$(driftwm_display)"
    [ -n "$ddisp" ] && break
    pid_of driftwm || { tail -20 "$LOGS/driftwm.log" >&2; die "driftwm exited (see $LOGS/driftwm.log)"; }
    [ "$SECONDS" -lt "$deadline" ] || die "driftwm never reported a display"
    sleep 0.2
  done
  write_env "$wdisp" "$ddisp"
  load_env
  wait_for 20 "driftwm IPC socket" test -S "$DRIFTWM_SOCKET"

  log "driftwm up: WAYLAND_DISPLAY=$WAYLAND_DISPLAY  DRIFTWM_SOCKET=$DRIFTWM_SOCKET"
  log "join it with:  eval \"$REPO/debug.sh --print-env\"   or $0 shell"
}

cmd_app() {
  load_env; need_dirs; fixture_contents
  if pid_of desktop; then warn "desktop already running (pid $(cat "$RUN/desktop.pid"))"; return 0; fi
  # Both the directory and the config are scoped to debug/run: a nested run is a test, and a
  # test that writes ~/.config is a test that edits the developer's menus. The first run there
  # creates the file, which is the behaviour under test as much as the icons are.
  local cfg="$RUN/config.toml"
  if [ -n "$DESKTOP_BIN" ]; then
    log "starting $DESKTOP_BIN"
    "$DESKTOP_BIN" --desktop-dir "$FIXTURE" --config "$cfg" > "$LOGS/desktop.log" 2>&1 &
  else
    log "starting driftwm-desktop via cargo run (set DESKTOP_BIN=... to skip the build)"
    ( cd "$REPO" && cargo run -q -- --desktop-dir "$FIXTURE" --config "$cfg" ) > "$LOGS/desktop.log" 2>&1 &
  fi
  echo $! > "$RUN/desktop.pid"
  sleep 2
  if ! pid_of desktop; then
    warn "driftwm-desktop exited immediately; last lines of $LOGS/desktop.log:"
    tail -15 "$LOGS/desktop.log" >&2 || true
    return 1
  fi
  log "desktop pid $(cat "$RUN/desktop.pid"); log: $LOGS/desktop.log"
}

cmd_dialogs() { # GTK4 only activates a button through its click gesture, so the probe emits
  # `clicked` itself; everything past that point is the program's own handler.
  load_env
  cargo build --example dialog_probe --quiet || return 1
  ./target/debug/examples/dialog_probe
}

cmd_menu_click() { # does a row a person clicks tell the desktop? Rows on submenu pages and
  # radio rows (icon size) can only be answered by clicking a real rendered surface.
  load_env
  cargo build --example menu_click_probe --quiet || return 1
  ./target/debug/examples/menu_click_probe "${1:-}"
}

cmd_apps() { # an empty "Open With" is usually a fact about the session, not the app
  load_env
  cargo build --example apps_probe --quiet || return 1
  local f
  f=$(ls -1 "$RUN"/desktop/* 2>/dev/null | head -1)
  ./target/debug/examples/apps_probe ${f:-/dev/null}
}

cmd_shot() { # screenshots are taken from weston, not driftwm
  load_env
  local name="${1:-shot-$(date +%H%M%S)}"
  local out="$SHOTS/$name.png"
  # weston names its own file (wayland-screenshot-<timestamp>.png in 15.x), so take whatever
  # appears rather than hard-coding a name that has changed between weston releases.
  local before produced
  before="$(cd "$SHOTS" && ls -1 2>/dev/null | sort)"
  ( cd "$SHOTS" && WAYLAND_DISPLAY="$WESTON_DISPLAY" "${WESTON}weston-screenshooter" ) >"$LOGS/shot.log" 2>&1
  produced="$(cd "$SHOTS" && ls -1 | sort | comm -13 <(printf '%s\n' "$before") - | grep -m1 '\.png$' || true)"
  [ -n "$produced" ] || { cat "$LOGS/shot.log" >&2; die "no screenshot produced"; }
  mv -f "$SHOTS/$produced" "$out"
  log "wrote $out ($(wc -c < "$out") bytes)"
}

cmd_shot_window() { # `msg screenshot window` captures a window's own surface, chrome and all.
  # driftwm writes it to the current directory, so the capture is moved into debug/shots/.
  [ -n "$1" ] || die "usage: ./debug.sh shotw <window-id>"
  load_env; need_dirs
  local out
  # `--json` pretty-prints, so the path is on its own line with spaces around the colon.
  out=$("$DRIFTWM" msg --json screenshot window --id "$1" | sed -n 's/.*"path"[[:space:]]*:[[:space:]]*"\(.*\)".*/\1/p' | head -1)
  [ -n "$out" ] && [ -f "$out" ] || die "no window $1 (see ./debug.sh state)"
  mv "$out" "$SHOTS/window-$1.png"
  log "wrote $SHOTS/window-$1.png"
}

cmd_state() { load_env; "$DRIFTWM" msg --json state; }
cmd_msg()   { load_env; "$DRIFTWM" msg "$@"; }

# Ask the running instance over its own IPC to open the desktop menu (§9 of PLAN.md).
cmd_menu() {
  load_env
  if [ -n "$DESKTOP_BIN" ]; then "$DESKTOP_BIN" menu
  else ( cd "$REPO" && cargo run -q -- menu ); fi
}

cmd_shell() { load_env; exec bash --norc -i; }

cmd_down() {
  for who in desktop driftwm dbus weston; do
    if pid_of "$who"; then
      log "stopping $who (pid $(cat "$RUN/$who.pid"))"
      kill "$(cat "$RUN/$who.pid")" 2>/dev/null || true
    fi
  done
  sleep 1
  for who in desktop driftwm dbus weston; do
    if pid_of "$who"; then
      warn "force-killing $who"
      kill -9 "$(cat "$RUN/$who.pid")" 2>/dev/null || true
    fi
    rm -f "$RUN/$who.pid"
  done
}

cmd_smoke() {
  cmd_up
  if ! cmd_app; then
    [ "${KEEP:-0}" = "1" ] || cmd_down
    die "smoke aborted: the app did not stay up (build it first, or pass DESKTOP_BIN=...)"
  fi
  load_env
  sleep 3                                    # let placement and the first state save settle
  cmd_state > "$LOGS/state.json" || warn "state dump failed"
  log "widget windows seen by the compositor: $(grep -o '"is_widget": *true' "$LOGS/state.json" | wc -l)"
  cmd_shot smoke
  [ "${KEEP:-0}" = "1" ] || cmd_down
  log "smoke complete — logs: $LOGS, screenshot: $SHOTS/smoke.png"
}

cmd_clean() { cmd_down || true; rm -rf "$RUN" "$LOGS" "$SHOTS" "$FIXTURE"; log "removed the debug sandbox"; }

usage() {
  cat <<'USAGE'
./debug.sh — headless DriftWM stack for developing driftwm-desktop

  up          start weston (headless/pixman) + driftwm, write debug/run/env
  app         start driftwm-desktop in that stack (fixture desktop: debug/desktop)
  shot NAME   capture debug/shots/NAME.png        state  dump `msg state --json`
  shotw ID    one window's own surface -> debug/shots/ (driftwm writes to CWD otherwise)
  dialogs     drive every dialog's buttons and check they answer and close
  apps        print what gio sees: applications, MIME database, one file's type
  msg ARGS    any `driftwm msg` command           menu   open the desktop context menu
  shell       shell with the stack's env loaded
  smoke       up + app + settle + state + shot, then down (KEEP=1 leaves it up)
  down        tear the stack down                 clean  remove the whole sandbox

Overrides: WESTON (weston bin dir), DRIFTWM (binary, needs PR #349), DESKTOP_BIN
(else cargo run), SOCKET_NAME, WIDTH, HEIGHT, DEBUG_DIR, KEEP=1.
Any other tool can join the stack with:  eval "$(./debug.sh --print-env)"
USAGE
}

case "${1:-help}" in
  --print-env) [ -f "$ENV_FILE" ] || die "stack is not up"; cat "$ENV_FILE" ;;
  up)     cmd_up ;;
  app)    cmd_app ;;
  shot)   cmd_shot "${2:-}" ;;
  shotw)  cmd_shot_window "${2:-}" ;;
  dialogs) cmd_dialogs ;;
  menuclick) cmd_menu_click "${2:-}" ;;
  apps)   cmd_apps ;;
  state)  cmd_state ;;
  msg)    shift; cmd_msg "$@" ;;
  menu)   cmd_menu ;;
  shell)  cmd_shell ;;
  down)   cmd_down ;;
  smoke)  cmd_smoke ;;
  clean)  cmd_clean ;;
  help|"") usage ;;
  *)      usage; die "unknown subcommand: $1" ;;
esac
