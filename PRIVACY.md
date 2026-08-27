# Privacy Policy — ShotVault

**Last updated: 27 August 2026**

ShotVault does not collect, transmit, or share any data.

## What ShotVault does with your screenshots

ShotVault watches the folder macOS saves screenshots to. When a new screenshot
appears it renames the file, moves it into a dated folder, reads any text in the
image so you can search for it later, and records an entry describing it.

All of this happens on your Mac. Nothing is uploaded anywhere.

## Where things are stored

| | |
|---|---|
| Screenshots | `~/Pictures/Screenshots/YYYY-MM/` |
| Index, settings, lock | `~/.shotvault/` |

The index holds the file's location, the time it was taken, the application that
was frontmost when you took it, any text read from the image, and any tags or
pins you add. It is a plain JSON-lines file with owner-only permissions — not
encrypted, and this policy does not claim otherwise.

Screenshots stay in `~/Pictures` rather than inside the app, so Finder, Photos,
Preview and everything else can still open them, and so nothing is trapped if
you remove ShotVault.

## Text recognition happens on your device

Text is read using **Apple's Vision framework**, which runs entirely on your
Mac. Images are never sent to a server, to Apple, or to anyone else, and no
third-party recognition service is used.

## What ShotVault does not do

ShotVault has no network functionality of any kind. It does not:

- create an account or ask you to sign in
- sync anything to any server
- use analytics, telemetry, or crash reporting
- contain advertising or third-party SDKs
- upload your screenshots or the text inside them

There is no networking dependency anywhere in the project, which you can verify
in the source.

## Folder access

ShotVault reads one folder and writes one folder:

- the screenshot folder **you** choose, through the standard macOS folder
  picker — it is never assumed, and never one you did not pick
- `~/Pictures/Screenshots/`, to file screenshots where you can find them

ShotVault remembers your choice as a security-scoped bookmark so it does not
have to ask again. It reads nothing else on your disk.

## When something does leave your Mac

Only when you send it. The menu's **Share** item hands one screenshot to the
macOS share sheet, and the gallery's **Copy** puts the image on the clipboard.
Both act on the screenshot you picked, at the moment you pick it, and what
happens next belongs to whichever app you chose. ShotVault itself sends nothing,
anywhere, ever.

## Your control

- **Delete one screenshot and its entry** — `shotvault delete <n>`, from the
  menu, or ⌘⌫ in the gallery, which moves it to the Trash so the Finder can put
  it back
- **Stop recording** — quit ShotVault; it does nothing while not running
- **Automatic clean-up** — set a retention period in Preferences; older
  screenshots are removed, and anything you pin is kept regardless
- **Remove everything** — delete the app, then delete `~/.shotvault/` and
  `~/Pictures/Screenshots/`

## Children

ShotVault is not directed at children and collects no data from anyone.

## Changes

Any change to this policy will be published in this file with the date above
updated. The file's history is public in the repository.

## Contact

**seif.bouk.dev@gmail.com**
