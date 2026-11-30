# testdata/real: manifest

Real camera footage never goes in git (brief §2.9, §6; D-004). Git tracks only this manifest and `SHA256SUMS` here; `.gitignore` excludes everything else under `testdata/real/`, and `scripts/check-hygiene.sh` fails CI if anything else is tracked.

Footage is supplied by Caleb and is cleared for use by this project. Do not copy it anywhere else, and do not name the venue, facility, organisation, people or machines in this file or anywhere in git. Describe the shot, not the place.

## Where the clips live (D-029)

On each machine that uses them, in one **footage directory**: `$NOTELE_DATA/real/` by default, which every worktree and tool can reach (for example `contact-sheet matte --clips "$NOTELE_DATA/real"`). Without `$NOTELE_DATA`, `testdata/real/` in a checkout works too. `$NOTELE_REAL` or `--footage <dir>` overrides both. Annotations go to `ann/` beside the clips (D-028).

## How to add a clip

1. Get the clip into the footage directory, named `<camera>-<shot>-<NNN>.mov` (for example `cam1-wide-001.mov`; letters, digits, `.`, `_`, `-`).
   - From an NDI® source: `notele-tools record-ndi` (docs/RUNBOOK.md, "Recording a clip from an NDI source"). It prints the `SHA256SUMS` line and a row for the table below.
   - From a camera recording: copy it in, then `shasum -a 256 <file>` (Linux: `sha256sum`).
2. Add the checksum line to `SHA256SUMS` (`<64 hex>  <file>`, two spaces) and a row to the table, with every column filled in:
   - **Source**: `camera recording`, `NDI, 8-bit` or `NDI, 10-bit`. A clip recorded from NDI is labelled so and is never read as evidence about a 10-bit SDI input (D-017).
   - **Camera**: a generic id (`cam1`, `cam2`, `endzone1`), `[a-z0-9-]` only.
   - **Lens**: focal range and any extender, generic (`24-70 mm zoom`, `2x extender`).
   - **Format**: as received, for example `1920x1080p59.94 ProRes 422 HQ 10-bit`.
   - **Frames** and **Duration**: from the recorder's output or `ffprobe`.
   - **Lighting**: `day`, `night`, `shadow` or `mixed` (the keyer preset conditions, SPEC §10.2).
   - **Shot content**: wide or tight; static, slow pan, fast pan or whip; which end, or the midfield logo; segments that must gate off (crowd, tight with no markings).
   - **Annotated frames**: `-` until `notele-tools annotate` has been run on it, then the frame list.
   - **Added**: `YYYY-MM-DD`.
3. Check: `bash scripts/check-testdata.sh`. It checks the manifest format and, with the clips present, their checksums, raster, rate and frame count.
4. Commit only `MANIFEST.md` and `SHA256SUMS`. `git status` must not show the clip.

## Clips

| File | Source | Camera | Lens | Format | Frames | Duration | Lighting | Shot content | Annotated frames | Added |
|---|---|---|---|---|---|---|---|---|---|---|

No clips yet.
