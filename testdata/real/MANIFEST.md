# testdata/real: manifest

Real camera footage lives in this directory **on the machine that uses it**, never in git (brief §2.9, §6). Git tracks only this manifest and checksum files (`SHA256SUMS`, `*.sha256`); `.gitignore` excludes everything else here and `scripts/check-hygiene.sh` fails CI if anything else is tracked.

Footage is supplied by Caleb and is cleared for use by this project. Do not copy it anywhere else, and do not name the venue, facility or organisation in this file or anywhere in git.

## How to add a clip

1. Copy the clip into `testdata/real/` (for example `cam1-wide-001.mov`).
2. Add a row below. Describe the shot, not the place.
3. Record its checksum: `shasum -a 256 testdata/real/<file> >> testdata/real/SHA256SUMS` (Linux: `sha256sum`).
4. Commit only `MANIFEST.md` and `SHA256SUMS`. Check with `git status` that the clip itself is not staged.

Verify a local copy: `cd testdata/real && shasum -a 256 -c SHA256SUMS`.

## Clips

| File | Camera (generic id) | Format | Duration | Shot content (wide/tight, pan, end, logo, day/night/shadow) | Annotated frames | Added |
|---|---|---|---|---|---|---|

No clips yet.
