# ShotVault

A screenshot manager for macOS. Screenshots get filed automatically, and you find
them again by searching **the text inside them** — not by scrolling a folder of
`Screenshot 2026-08-20 at 12.03.07 AM.png`.

Sibling to ClipVault: same shape (CLI + menu bar app over one core), same
distribution pipeline.

## Core behavior (watch mode)

Watch the screenshot folder for new files (macOS writes them wherever
`defaults read com.apple.screencapture location` says, default `~/Desktop`)

For each new screenshot:
- Record which app was frontmost when it was taken
- Rename it to something readable — `Xcode-2026-08-20-0003.png`
- Move it into a dated folder
- Run OCR over it and keep the recognised text
- Append an index entry

Ignore anything that isn't a screenshot. Never move a file that's still being
written.

## Storage

`~/.shotvault/index.jsonl` — append-only, one JSON entry per line

Each entry: id, timestamp, original name, current path, source app + bundle id,
OCR text.

Images move to `~/Pictures/Screenshots/YYYY-MM/`. The index points at them; the
index is disposable and can be rebuilt by re-scanning.

## Commands

- `watch` (default) — the loop, prints each capture as it lands
- `list -n N` — last N, with timestamp, app, and a text preview
- `search <term>` — fuzzy match across OCR text, app name, and filename
- `open <index>` / `reveal <index>` — open the image, or show it in Finder

## Menu bar app

- Status item with the recent screenshots, thumbnails on each row
- Global hotkey opens a live fuzzy palette over the OCR text
- Pick a result to copy the image, open it, or reveal it in Finder
- Preferences: watch folder, destination, hotkey, retention

## Edge cases worth handling

- FSEvents fires while the file is still being written — wait for the size to
  settle before touching it
- Duplicate/coalesced events for the same file
- OCR finds nothing (a screenshot of a photo) — still index it, just with no text
- OCR failure shouldn't drop the file or kill the loop
- Screenshot folder configured somewhere unusual, or changed while running
- Huge images — cap the work per file
- A screenshot the user is mid-drag on; don't yank it out from under them
- Two instances watching the same folder (reuse ClipVault's lock)

## Reused from ClipVault

`fuzzy.rs`, the search palette, `config.rs`, `lock.rs`, `display::preview`, the
menu bar scaffolding, and `scripts/release.sh`. The frontmost-app lookup in
`source.rs` works unchanged.

## New ground

- `notify` — file watching over FSEvents
- `objc2-vision` — `VNRecognizeTextRequest` for OCR
- Thumbnails on menu items

## Build order

1. Watch, rename, move. No OCR. Useful on its own.
2. OCR on arrival, write the index.
3. Fuzzy palette over the OCR text — the payoff.
4. Menu bar thumbnails, retention rules, per-app rules.

## Stretch

- Auto-compress PNGs on arrival
- Auto-expire after N days
- Per-app rules (screenshots from Xcode go somewhere else)
- Drop files onto the app to stash them alongside screenshots
