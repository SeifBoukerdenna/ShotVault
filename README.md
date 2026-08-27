<h1 align="center">ShotVault</h1>

<p align="center">
  <strong>Screenshots that file themselves — and stay findable by the words inside them.</strong>
</p>

<p align="center">
  <a href="#"><img alt="CI" src="https://img.shields.io/badge/CI-macOS%20%C2%B7%20fmt%20%C2%B7%20clippy%20%C2%B7%20test-brightgreen"></a>
  <img alt="Tests" src="https://img.shields.io/badge/tests-214%20passing-brightgreen">
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024%20edition-orange">
  <img alt="Platform" src="https://img.shields.io/badge/platform-macOS%2011%2B%20%C2%B7%20universal-lightgrey">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-blue">
</p>

---

Your Desktop has forty files called `Screenshot 2026-08-27 at 00.07.14.png`. One of
them is the error message you need. ShotVault fixes that at the moment you press
⇧⌘4:

- **Filed automatically** — renamed after the app that was frontmost, moved into
  `~/Pictures/Screenshots/YYYY-MM/`.
- **Read on arrival** — Apple's Vision framework OCRs every capture, on-device.
- **Searchable by content** — find a screenshot by a word that appears *in the
  picture*, not in its filename.

Nothing leaves the machine. There is no account, no network code, and no
telemetry — the app links no networking library at all.

```console
$ shotvault search "connection refused"
 3. 2026-08-27 11:53  Terminal        Error: connection refused (os error 61) at db.rs:88
 7. 2026-08-26 09:12  Google Chrome   502 Bad Gateway · connection refused upstream
```

<p align="center">
  <img src="assets/gallery.png" alt="The ShotVault gallery: a grid of screenshots grouped by day, with a search field, pin badges and keyboard hints" width="100%">
</p>

<p align="center"><em>The gallery — grouped by day, searchable by the text inside each picture.<br>
Rendered from staged demo data with <code>cargo run --example demodata</code>; no real screenshots involved.</em></p>

## Install

Download `ShotVault.zip` from the [latest release][releases], unzip it, and drag
`ShotVault.app` into `/Applications`.

The build is not signed with a paid Apple Developer certificate, so the first
launch needs one extra step: **right-click the app → Open**, then confirm. macOS
remembers the choice. If Gatekeeper refuses outright:

```sh
xattr -dr com.apple.quarantine /Applications/ShotVault.app
```

On first run ShotVault asks you to pick the folder your screenshots land in —
that is the grant, and it is remembered. Requires macOS 11 or later; universal
(Apple Silicon and Intel).

[releases]: https://github.com/SeifBoukerdenna/ShotVault/releases/latest

<p align="center">
  <img src="assets/screenshots/02-palette.png" alt="The ShotVault search palette: a query box over ranked results, each showing the app it came from and the text matched inside the picture" width="49%">
  <img src="assets/screenshots/03-preferences.png" alt="ShotVault preferences: the watched folder, the vault location, retention and per-app rules" width="49%">
</p>

<p align="center"><em>The palette and preferences. Both shot against staged demo data.</em></p>

## Two front ends, one core

A menu bar app and a CLI are both thin shells over one library. Neither knows the
other exists.

```mermaid
flowchart LR
    FS["macOS screenshot<br/>lands on Desktop"] --> W

    subgraph core["shotvault (lib) — 29 modules, 214 tests"]
        direction TB
        W["watch<br/>FSEvents loop"] --> V["vault<br/>settle · rename · move"]
        V --> O["ocr<br/>Vision, on-device"]
        O --> R["rules<br/>per-app tags"]
        R --> IDX[("index.jsonl<br/>append-only")]
        IDX --> Q["query + fuzzy<br/>ranked search"]
    end

    Q --> CLI["shotvault<br/>(CLI)"]
    Q --> BAR["shotvault-menubar<br/>status item · palette · gallery"]
```

The split is what makes the project testable: `query`, `fuzzy`, `rules`,
`export`, `retention` and `cli` are pure functions over data, so the parts that
can silently corrupt a vault are covered without a GUI, a screenshot, or a
running daemon.

## Engineering notes

The parts that were actually hard, and what they cost.

### Reaching the folder screenshots land in

Two things stand between the app and the folder it exists to watch, and neither
is solved by asking nicely at launch.

**The folder is not a constant.** Where `screencapture` writes is user
configurable, so `~/Desktop` is a fallback and never an assumption:

```console
$ defaults read com.apple.screencapture location
```

**macOS gates it.** Desktop and Documents are behind a consent prompt, so the
folder can exist and still be unreadable — which is why `shotvault doctor`
reports "missing" and "DENIED" as different things. A prompt answered once is
also not enough: the grant has to survive relaunch.

| Need | Mechanism |
|---|---|
| Get access at all | The user picks the folder in an `NSOpenPanel`. Picking *is* the grant — no prompt to talk them through, and no folder they did not choose |
| Survive relaunch | A **security-scoped bookmark**, created while access is held, stored in config, resolved on every launch (`src/bookmark.rs`) |
| Find the folder to suggest | `defaults read com.apple.screencapture location`, falling back to `~/Desktop` |
| Write the vault | `~/Pictures/Screenshots/YYYY-MM/`, so filed screenshots stay where Finder and Photos can see them |

Access is held by a `ScopedAccess` guard whose `Drop` calls
`stopAccessingSecurityScopedResource`. Starts and stops are counted, and a leaked
one pins a kernel resource for the life of the process — so it is a guard type,
not a pair of functions someone has to remember to pair up.

### Races that eat your screenshots

FSEvents is not a queue of tidy facts. Three concurrency bugs were real, and each
has a named mechanism and a test:

- **The file is still being written.** FSEvents fires on create, long before the
  PNG is complete. `screenshot::wait_for_settled_size` blocks until the size stops
  growing — which is why filing runs on a worker thread and not in the event loop.
- **Cumulative event flags.** Once a path has been created, every later event for
  it *keeps* the created bit, so one slow write arrives as dozens of identical
  events. A `paths_in_flight` set claims a path on the event thread and releases
  it in one place, at the single exit of `file_screenshot`.
- **Two workers, one filename.** Two screenshots finishing in the same second
  compute the same name, and both see it as free before either renames onto it —
  silently destroying one. A `name_lock` turnstile holds "find a free name, then
  take it" as one indivisible step.

### An index that survives being written to twice

`index.jsonl` is append-only, one JSON object per line. Each append builds the
line *and its newline* into one buffer and issues a single `write_all`:

- the `Mutex` serialises appends between threads in this process;
- `O_APPEND` makes each individual write atomically seek to the end, so
  concurrent writers cannot overwrite each other's bytes — but it will **not**
  fuse two writes into one indivisible unit.

One write per line is therefore what makes a *second process* watching the same
folder safe. No in-process lock can reach across processes; the syscall boundary
can. Rewrites (`update`, `remove`, `rebuild`) go through a temp file and an atomic
`rename`, so a crash mid-write leaves the old index intact rather than a truncated
one.

The index is also **disposable on purpose**. The images are the durable artifact;
`shotvault rebuild` re-derives every entry by re-scanning the vault and re-running
OCR. That is what makes the format safe to change.

### Making it feel like a Mac app

The difference between an app that works and one that belongs on the system is
mostly a list of small things, each cheap and each noticed only by its absence:

- **Vibrancy and semantic colours** throughout, so the window follows the
  appearance instead of hard-coding a palette that is wrong in one of the two.
- **Multi-select that matches Finder**, down to ⌘⇧-click being a toggle rather
  than an extend — because muscle memory that *almost* works is worse than none.
- **The system share sheet**, rather than a hand-rolled list of destinations that
  would be a staler copy of one macOS already maintains.
- **SF Symbols as template images** for the menu bar icon and the pin badge. An
  emoji was there first, and it ignored the accent colour, the appearance and the
  caption weight — because it is drawn by the emoji font, not the system's.
- **Haptics and system sounds** on the actions that commit something.
- **A window that reopens where you left it**, via `setFrameAutosaveName`.
- **Accessibility labels**, because views built in code inherit none, and without
  them VoiceOver reads the gallery as a stack of unnamed groups.
- **The status item reacts when a capture lands** — the icon fills for a moment,
  driven by a counter the watcher bumps and the main thread reads.

### Shortcuts that worked only sometimes

The global shortcuts were unreliable in a way that looked random. The cause was
one line:

```rust
NSTimer::scheduledTimerWithTimeInterval_repeats_block(TICK, true, &tick);
```

`scheduledTimer…` installs a timer in `NSDefaultRunLoopMode` **alone**. The run
loop leaves that mode for the entire time a menu is being tracked, a modal panel
is up, or a window is being scrolled, dragged or resized — and a default-mode
timer does not fire once during any of it. Since that tick is the only thing
draining the global-hotkey queue, every shortcut pressed during those windows did
nothing, and then all of them fired at once when the mode ended.

Measured rather than guessed — `cargo run --example tickmode` drives the run loop
in each mode and counts:

```text
modal panel      default-mode timer fired   0   common-modes timer fired  31
event tracking   default-mode timer fired   0   common-modes timer fired  33

scheduled (the old way)    shortcuts acted on while the menu was open: 0 of 3
common modes (fixed)       shortcuts acted on while the menu was open: 3 of 3
```

The fix is `addTimer:forMode:` with `NSRunLoopCommonModes`, plus the three things
that only became reachable once the tick genuinely fired during modals: a
re-entrancy guard so a second press cannot stack a second modal, queues drained
even while one is up so nothing bursts out when it closes, and no borrow of the
app held across `performClick` — which does not return until the menu closes, and
would have turned opening the menu into an abort.

Then a second bug, which the first one had been hiding. The tick holds `RefCell`
borrows of the app across calls — `app.borrow()` is live across `Gallery::poll`.
Once the timer genuinely fired inside nested run loops, a re-entrant pass reaching
`borrow_mut` panicked, and a panic unwinding into an Objective-C callback aborts
the process. The app simply vanished from the menu bar mid-session, which looks
exactly like unreliable shortcuts.

ClipVault guards its whole tick — `if let Ok(mut state) = state.try_borrow_mut()`
— and ShotVault had no equivalent at all. It got away with it only because its
timer never fired in those modes; the two bugs were cancelling out. There is now
a whole-tick guard, cleared by a `Drop` guard so an early return or a panic cannot
leave it stuck on, which would leave the app running, visible and completely
inert.

The last of it was honesty about the keys. The menu advertised ⌘F and ⌘L, but a
*menu* accelerator only fires while its menu is open, so a key learned from the
menu did nothing anywhere else. The global shortcuts are now **⌘⇧F** for search
and **⌘⇧L** for the gallery — F for find and L for library, the letters the rest
of the system uses — and the shortcut opens the search window rather than the
status menu, so it takes one keystroke to start typing instead of two.

Verified by driving the real app rather than reasoning about it: `winlist` reports
the window the window server actually has on screen, and both shortcuts open theirs
5 times out of 5 with the app surviving.

### A cast that would have deleted the vault

Retention converted a `u64` day count with `as i64`. Above `i64::MAX` that wraps
*negative*, which moves the cutoff into the **future** and marks every screenshot
in the vault expired — on the one command that deletes files. Found by a test
written for the same pattern in the new `--since` filter; both now go through
`i64::try_from` + `Duration::try_days`, where a value that cannot be represented
means "keep everything" instead of "delete everything".

## Features

| | |
|---|---|
| **Auto-filing** | Renamed after the source app, moved into a dated folder, indexed |
| **On-device OCR** | Vision `VNRecognizeTextRequest`; a screenshot with no text is still indexed, never dropped |
| **Fuzzy search** | Ranked across OCR text, app name, filename and tags |
| **Menu bar app** | Recents with thumbnails, global-hotkey search palette, grid gallery |
| **Multi-select** | ⌘-click, ⇧-click, ⇧-arrow and ⌘A, then copy, pin, share or trash the lot |
| **Share sheet** | The system `NSSharingServicePicker` — AirDrop, Messages, Mail, and any share extension installed |
| **Per-app rules** | `{"app": "com.apple.", "tags": ["system"], "pin": true}` — auto-tag and auto-pin as screenshots land |
| **Retention** | Off by default; `prune --dry-run` shows exactly what would go before anything does |
| **Pins & tags** | A pin outranks retention. Tags are searched alongside OCR text |
| **Export** | JSON, CSV or Markdown, to a file or to stdout — your vault is yours to leave with |
| **Stats** | Counts by app and day, disk usage, as a terminal table or an HTML report |
| **`doctor`** | Reports what the app can actually see — sandboxed or not, folder readable, bookmark present |

## Using it

```console
$ shotvault                          # watch (the default)
$ shotvault list -n 20               # the 20 most recent
$ shotvault search "invoice"         # fuzzy, across text · app · filename · tags
$ shotvault list --app Xcode --since 7
$ shotvault open 3                   # by the number in any listing
$ shotvault export --csv -o shots.csv
$ shotvault prune --dry-run          # what retention would delete
$ shotvault doctor                   # what can I actually see from here?
```

Listing numbers are recency ranks over the whole index, not positions in what was
printed — so `open 3` means the same screenshot whether the `3` came from `list`,
`list 5`, or `search chrome`.

## Build

```console
$ cargo test                         # 214 tests
$ cargo clippy --all-targets         # clean
$ ./scripts/bundle.sh                # → dist/ShotVault.app (universal)
$ ./scripts/release.sh               # → dist/ShotVault.zip, ready to publish
$ ./scripts/release.sh --notarize <profile>   # …notarized and stapled
```

The app icon is generated from code (`cargo run --example icongen`), not a
checked-in blob.

`SHOTVAULT_HOME` points the data directory somewhere else, so demo data and
scratch runs never touch a real vault. That is what the screenshot above is made
with, and the generator refuses to run without it:

```console
$ SHOTVAULT_HOME=/tmp/demo cargo run --example demodata   # 12 invented screenshots
$ SHOTVAULT_HOME=/tmp/demo cargo run --example gallery -- shot.png
```

## Project layout

```
src/
  lib.rs          the shared core; both binaries are shells over it
  watch.rs        FSEvents loop — one screenshot in, one worker out
  vault.rs        settle, rename, move, describe
  screenshot.rs   is this event a screenshot, and has it finished being written
  ocr.rs          Vision text recognition
  index.rs        append-only JSONL, atomic rewrites
  query.rs        listing, ranked search, --app/--since filters
  fuzzy.rs        subsequence scoring
  rules.rs        per-app tag/pin rules
  retention.rs    age-out, pins excluded
  export.rs       JSON · CSV · Markdown
  stats.rs        counts and histograms over the index
  bookmark.rs     security-scoped bookmarks (the folder-access story)
  native.rs       share sheet, haptics, sounds, frame memory, accessibility
  doctor.rs       what can I actually see from here
  cli.rs          argument parsing, zero I/O
  commands.rs     where a parsed command meets the filesystem
  palette.rs      the search window
  preferences.rs  the settings window

  menubar/        the status item and its menu
    mod.rs          run loop, timer, status item
    app.rs          menu state, rebuilt wholesale from the index
    actions.rs      what a click or hotkey sets off
    icons.rs        status glyph and row thumbnails
    rows.rs         the text of a row

  gallery/        the grid window
    mod.rs          the window and its state
    layout.rs       grid arithmetic — pure, and tested
    selection.rs    what is selected, and what a key does to it
    text.rs         captions, day headings, footer counts
    views.rs        one-shot AppKit construction
    input.rs        the single event monitor
```

## Status

Feature-complete and shipping as a direct download: universal binary, bundled
and zipped by `scripts/release.sh`, published from a tag by the release
workflow. CI runs fmt, clippy and the tests on every push, and assembles the
bundle to prove it still links.

Sibling project to **ClipVault**, a clipboard manager in the same shape.

## License

MIT — see [LICENSE](LICENSE).
