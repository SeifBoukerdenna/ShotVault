#!/bin/bash
# Takes the README screenshots, against a staged vault rather than your own.
#
#   ./scripts/shots.sh              # gallery, palette, preferences
#   ./scripts/shots.sh menu         # the status item menu, which needs one click
#
# Everything lands in assets/screenshots/ at 2880×1800, which is large enough
# to stay sharp on a retina display when the README scales it down.
set -euo pipefail

cd "$(dirname "$0")/.."

OUT="assets/screenshots"
DEMO="/tmp/shotvault-demo"
# The window is smaller than any accepted size, so it is padded onto a canvas
# rather than stretched onto one. Near the app's own window ground, so the
# padding reads as a backdrop instead of a border.
CANVAS_W=2880
CANVAS_H=1800
CANVAS_COLOR=16181D
# How much of the canvas width a window should span, as a percentage.
FILL=76

mkdir -p "$OUT"

step() { printf '\n\033[1m==> %s\033[0m\n' "$1"; }

# ---------------------------------------------------------------- demo vault
# SHOTVAULT_HOME redirects every part of the app, so none of this touches the
# real vault. It matters: the gallery, the palette and the menu all show actual
# screenshots, and these images get published.
stage() {
    if [ ! -f "$DEMO/index.jsonl" ]; then
        step "staging a demo vault in $DEMO"
        rm -rf "$DEMO"
        SHOTVAULT_HOME="$DEMO" cargo run --quiet --example demodata
    fi
}

# Waits for a window to belong to $1, then captures it to $2.
#
# `screencapture -l` asks the window server for one window, so nothing behind it
# is in the frame — no desktop, no other app, nothing of yours.
capture() {
    local pid="$1" destination="$2" surface="${3:-window}" attempt=0 window=""

    while [ "$attempt" -lt 40 ]; do
        window="$(./target/debug/examples/winlist "$pid" 2>/dev/null | head -1 | cut -d' ' -f1 || true)"
        [ -n "$window" ] && break
        attempt=$(( attempt + 1 ))
        /bin/sleep 0.25
    done

    [ -n "$window" ] || { echo "  no window appeared for pid $pid" >&2; return 1; }

    # A beat for the first frame to be composited — a window can exist before it
    # has drawn, and an empty capture is worse than a slow one.
    /bin/sleep 1.2

    # `screencapture -l` refuses a window the server is not ready to hand over,
    # and says so by writing nothing rather than by failing. Retry rather than
    # leaving a zero-byte PNG behind that only surfaces at upload time.
    rm -f "$destination"
    for attempt in 1 2 3 4; do
        window="$(./target/debug/examples/winlist "$pid" 2>/dev/null | head -1 | cut -d' ' -f1 || true)"
        [ -n "$window" ] && screencapture -o -x -l"$window" "$destination" 2>/dev/null || true
        [ -s "$destination" ] && break
        /bin/sleep 1
    done

    [ -s "$destination" ] || { echo "  the window server would not hand over $surface" >&2; return 1; }

    fit "$destination"
    sips -p "$CANVAS_H" "$CANVAS_W" --padColor "$CANVAS_COLOR" "$destination" >/dev/null 2>&1
    printf '  %-44s %s\n' "$destination" "$(dimensions "$destination")"
}

dimensions() {
    sips -g pixelWidth -g pixelHeight "$1" \
        | /usr/bin/awk '/pixelWidth/ {w=$2} /pixelHeight/ {h=$2} END {print w "×" h}'
}

# Scales a captured window up towards $FILL of the canvas width before it is
# padded onto one.
#
# The palette is 680pt wide and the preferences panel narrower still. Dropped
# onto a 2880-wide canvas at their captured size they read as a small window
# lost in a large frame, next to a gallery shot that fills it. Upscaling is
# capped at 1.6× — past that a 2× capture visibly softens, and a soft screenshot
# is worse than a small one.
fit() {
    local file="$1" width target ceiling
    width="$(sips -g pixelWidth "$file" | /usr/bin/awk '/pixelWidth/ {print $2}')"

    target=$(( CANVAS_W * FILL / 100 ))
    ceiling=$(( width * 16 / 10 ))
    [ "$target" -gt "$ceiling" ] && target="$ceiling"

    if [ "$target" -gt "$width" ]; then
        sips --resampleWidth "$target" "$file" >/dev/null 2>&1
    fi
}

# Opens one surface, photographs it, and closes it again.
shoot() {
    local surface="$1" destination="$2"
    shift 2

    SHOTVAULT_HOME="$DEMO" ./target/debug/examples/surface "$surface" "$@" \
        >/dev/null 2>&1 &
    local pid=$!

    capture "$pid" "$destination" "$surface" || true

    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}

# ----------------------------------------------------------------- the menu
# The status item's menu cannot be opened from outside the app: it drops from a
# click on the menu bar, and synthesising that click needs an Accessibility
# grant this script should not be asking for. So the one thing a human does is
# open it; the shutter is still automatic.
shoot_menu() {
    stage
    cargo build --quiet --example winlist

    step "the menu"
    SHOTVAULT_HOME="$DEMO" ./target/release/shotvault-menubar >/dev/null 2>&1 &
    local pid=$!
    /bin/sleep 2

    cat <<PROMPT

  A second ShotVault icon has appeared in the menu bar, showing the demo vault.

  Click it now and leave the menu open.
  Capturing in 8 seconds…

PROMPT

    for remaining in 8 7 6 5 4 3 2 1; do
        printf '\r  %d ' "$remaining"
        /bin/sleep 1
    done
    printf '\r     \r'

    # The menu is a window of its own and, while open, the largest one this
    # process owns — which is what `winlist` sorts by.
    local window
    window="$(./target/debug/examples/winlist "$pid" 2>/dev/null | head -1 | cut -d' ' -f1 || true)"

    if [ -n "$window" ]; then
        screencapture -o -x -l"$window" "$OUT/04-menu.png"
        fit "$OUT/04-menu.png"
        sips -p "$CANVAS_H" "$CANVAS_W" --padColor "$CANVAS_COLOR" "$OUT/04-menu.png" >/dev/null 2>&1
        printf '  %-44s %s\n' "$OUT/04-menu.png" "$(dimensions "$OUT/04-menu.png")"
    else
        echo "  no menu was open — run this again and click the icon" >&2
    fi

    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}

# -------------------------------------------------------------------- drive
if [ "${1:-}" = "menu" ]; then
    shoot_menu
    exit 0
fi

stage
cargo build --quiet --example surface --example winlist --example demodata

step "the gallery"
shoot gallery "$OUT/01-gallery.png"

step "the search palette"
shoot palette "$OUT/02-palette.png" "note"

step "preferences"
shoot preferences "$OUT/03-preferences.png"

printf '\n  done. The menu needs one click:  ./scripts/shots.sh menu\n\n'
