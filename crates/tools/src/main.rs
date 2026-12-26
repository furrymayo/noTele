//! `notele-tools`: offline tools and the workspace gates.
//!
//! Implemented (card M1-01): the workspace lints (`lint-crates`,
//! `lint-types`, `lint-sport`, `lint-licences`) and the JSON test-report
//! harness (`report emit`, `report verify`), docs/SPEC.md §16, §17.3, docs/ACCEPTANCE.md §1.
//! Card M1-02: `conv`, the T-CONV maths checks.
//! Card M1-06: `render-check`, the GPU checks (T-CONV GPU part, the
//! supplementary `T-SYNLINE.analytic`) and the field-graphics contact sheet.
//! Card M1-03: `sport check`, the sport-data file gate (docs/SPEC.md §9.3).
//! Card M1-04: `synth`, the synthetic clip generator with ground truth
//! (docs/DECISIONS.md D-022).
//! Card M1-05: `synth suite` / `synth verify` (the `SYN-P1` suite) and
//! `eval synline` (T-SYNLINE, docs/DECISIONS.md D-024).
//! Card M2-02: `annotate`, the annotation tool (docs/DECISIONS.md D-028).
//! Card M2-04: `matte sample` / `matte preset`, `eval matte` (T-MATTE) and
//! `contact-sheet matte` (docs/DECISIONS.md D-027).
//! Card M2-01: `record-ndi`, the NDI recorder for real footage
//! (docs/DECISIONS.md D-029).
//! Card M2-13a: `ingest`, the camera-file classifier and intake.
//! Not implemented yet: the other evaluation tools (docs/PLAN.md M2
//! onward); asking for them exits with status 2.
//!
//! Exit status of every command: 0 = checked and clean (or `not-run` with
//! clean values), 1 = the check found violations or a report failed,
//! 2 = usage or internal error (nothing was judged).

mod annotate;
mod bench_layer;
mod calibrate;
mod composite;
mod conv;
mod eval;
mod fileio;
mod fixedgate;
mod ingest;
mod lint;
mod logo;
mod matte;
mod plate;
mod record_ndi;
mod render;
mod report;
mod rustsrc;
mod sport;
mod synth;
mod workspace;

use std::process::ExitCode;

/// The check ran and found nothing wrong.
const EXIT_OK: u8 = 0;
/// The check ran and found violations.
const EXIT_FAIL: u8 = 1;
/// Usage or internal error: nothing was judged.
const EXIT_ERROR: u8 = 2;

const USAGE: &str = "\
usage: notele-tools <command> [options]

workspace gates (docs/SPEC.md §16, docs/ACCEPTANCE.md):
  lint-crates      dependency direction and notele-core's public types (T-CRATES)
  lint-types       shared geometry types are defined only in notele-core (T-CONV static part)
  lint-sport       no sport-specific identifiers in engine crates (T-ONE-ENGINE static part)
  lint-licences    Cargo.lock, models and fixtures against THIRD_PARTY.md (T-LICENCE)
                   --print-rows   print THIRD_PARTY.md rows for unlisted crates

maths checks (docs/SPEC.md §4.6, §4.7):
  conv [--seed <n>] [--poses <n>]
                   projection, lens inverse and surface round trips over random
                   camera poses (T-CONV maths part; default seed 1, 20000 poses)

GPU checks (docs/SPEC.md §4.8; needs a GPU adapter, lavapipe in CI):
  render-check [--seed <n>] [--poses <n>] [--synline-poses <n>] [--contact-sheet <file.ppm>]
                   GPU projection vs f64 reference and tessellation (T-CONV GPU part),
                   drawn stripes vs analytic edges (T-SYNLINE analytic stand-in);
                   default seed 1, 2000 + 24 poses

test reports (docs/ACCEPTANCE.md §1):
  report emit --test <id> --metric <name>=<value> [--threshold '<name><=<value>'] ...
              [--unit <name>=<unit>] [--dataset <id>=<checksum>] [--note <text>]
  report verify [--run <run>] [--reports <dir>] [--strict] [--only <id>[,<id>...]]
                   --strict   a not-run report is a problem too (CI)
                   --only <ids>  a sub-run holding exactly these tests (ci-local files the SYN-BB set under <run>.bb)
  report registry

sport data (docs/SPEC.md §9.3, docs/PLAN.md M1-03, M2-09):
  sport check [--preset <name>]... [--param <name>=<value>]... <file>...
                          load and validate sport files, once per --preset
                          (once with none if no --preset); one `ok` line per
                          valid load, every located error of an invalid one

synthetic clips (docs/PLAN.md M1-04, docs/DECISIONS.md D-022):
  synth --out <dir> [--preset ncaa|nfl|nfhs|toy|<file.toml>] [--seed <n>]
        [--frames <n>] [--motion static|pan|zoom|whip|mixed] [--occluders <n>]
        [--surface flat|crown[:<height_m>]] [--noise <sigma_y_codes>] [--no-blur]
        [--no-shadows] [--threads <n>] [--contact-sheet <file.ppm>]
                   render a clip (clip.mov v210 + ground truth + mattes),
                   then check reprojection (0.05 px) and T-FILEIO; exit 1 on
                   a failed check, 2 without ffprobe/ffmpeg
  synth suite SYN-P1 --out <dir> [--set full|ci] [--only <sub-suite>] [--threads <n>]
                   every SYN-P1 sub-suite (SYN-STATIC, SYN-MOTION, SYN-OCCL,
                   SYN-GATEOFF, SYN-AMBIG) with MANIFEST.json and checksums;
                   T-FILEIO NOT RUN without ffprobe/ffmpeg (docs/PLAN.md M1-05)
  synth verify <dir>/MANIFEST.json [--regenerate] [--clip <sub-suite/name>]... [--threads <n>]
                   files against the manifest; --regenerate re-renders and
                   compares (only on the manifest's host scope)

evaluation (docs/ACCEPTANCE.md):
  eval synline <SYN-P1 dir> [--clip <sub-suite/name>]... [--threads <n>]
                   GPU-drawn stripes vs the generator's rendering of the same
                   markings, every frame, max 0.1 px (T-SYNLINE; needs a GPU
                   adapter, lavapipe in CI)
  eval fileio [--out <dir>] [--keep]
                   the file backend's boundaries (T-FILEIO): GStreamer-written
                   v210 and ProRes 422 HQ and an FFmpeg-written ProRes file
                   (the D-012 end-of-stream case), checked with ffprobe,
                   FFmpeg's decode and the backend's own decode, frame for
                   frame; build with --features fileio (GStreamer, FFmpeg CLI)
  eval matte <clip dir | dir of clip dirs | suite dir> [--preset <file>]
             [--plates <dir> | --venue <file> --shot <name>] [--draw-offset-px <p>]
             [--contact-sheet <file.ppm>] [--threads <n>] [--graphics <file>] [--out <file>]
                   GPU colour/plate keyer vs the exact occluder mattes of synthetic
                   clips inside the graphics footprint: occluder_painted <= 0.5 %,
                   field_holes <= 2 % (T-MATTE; default preset
                   data/keyer/syn-p1.toml on turf, syn-bb-<id>.toml on courts;
                   difference presets require hash-checked plates; needs a GPU adapter)
  eval logo --sport <file> --preset <name> [--param <name>=<value>]... --graphics <file>
            [--images <dir>] [--poses <n>] [--seed <n>] [--contact-sheet <file.ppm>]
                   image-filled areas of a graphics file (docs/SPEC.md §9.5) on
                   seeded court poses: the texel the GPU sampled at every pixel
                   vs the f64 reference, max 0.05 px (T-LOGO a); refused images
                   (SPEC §6.2, hash, size) reported, their graphics undrawn;
                   --images: where testimage wrote the file's images (default:
                   beside the graphics file, else $NOTELE_DATA/images; test
                   images are never committed)

image graphics (docs/SPEC.md §6.2, §9.5, docs/DECISIONS.md D-036 c):
  testimage --seed <n> --out <file.png> [--size <w>x<h>]
                   a licence-clean fiducial test image (corner and edge crosses,
                   gamut patches, alpha ramp; no text or marks) as 16-bit sRGB
                   PNG; prints the SHA-256 for a graphics file's [[image]] row

offline compositor (docs/SPEC.md §11.2, §11.3, docs/DECISIONS.md D-034; needs a GPU adapter):
  composite <synth clip dir> --out <file.mov> [--layout v210|planar16] [--frames <n>]
            [--preset <keyer preset>] [--no-matte] [--gain <0..1>]
            [--colour <r,g,b>] [--opacity <0..1>] [--texture-through <0..1>] [--width-m <m>]
            [--markings] [--reference-every <n>] [--contact-sheet <file.ppm>] [--threads <n>]
                   a line across the field through the picture centre (and with
                   --markings the clip's stripe markings) under the keyer's matte,
                   drawn, built into the 96 x 72 tile layer on the GPU and mixed
                   into every frame in both layouts; the named layout is written
                   as v210 QuickTime. T-PASS on both layouts, V210 = Planar16,
                   the GPU layer vs the CPU reference every --reference-every
                   frames (default 15); layer readback time reported

colour keyer (docs/SPEC.md §10.2, docs/DECISIONS.md D-027):
  plate capture (--clip <dir-or-file> | --clips <tree>) --graphics <file>
                (--truth | --venue <file> --shot <name>) --out <dir>
                [--frames A..B] [--revision N] [--write-venue]
                   explicit empty-floor capture, immutable plate pairs with
                   SHA-256 and increasing revisions; --truth is synthetic only
  matte sample --clip <clip-dir-or-file> --frame <n> --rect <x,y,w,h>
               --into include|exclude --preset <file> [--label <text>]
               [--margin <codes>] [--name <s> --camera <slug> --lighting <slug>]
                   sample a rectangle of a frame into the preset (created if
                   missing; revision bumped; written atomically)
  matte preset show <file> | save --store <dir> --from <file> | list --store <dir>
  contact-sheet matte --clips <dir> [--preset <file> | --venue <file> [--shot <name>]]
                      --out <file.ppm> [--frames <k>]
                   picture | matte | test stripe for every clip under <dir>
                   (synthetic clip dirs natively, .mov/.mxf/.mp4 through the
                   ffmpeg CLI); exit 2 with 'no clips under <dir>' when empty

Every lint writes a report when a report directory is configured
($NOTELE_REPORTS, or $NOTELE_DATA/reports). Run id: $NOTELE_RUN.
Evidence class: $NOTELE_EVIDENCE (developer|ci|target|hil); default ci on
GitHub Actions, developer elsewhere.

venue calibration (docs/PLAN.md M2-03; synthetic proof is not court acceptance):
  calibrate venue --sport <file> --preset <ncaa|nfhs|nba> [--param k=v]...
                  --annotations <DIR> --out <venue.toml> [--revision N]
                  [--verify-contrast CODES]
                   tune only on tuning files listed in DIR/calibration.toml;
                   write mount, lens profiles, crown decision, fixed poses,
                   stillness crops and marking contrast with a residual report
  calibrate compare --venue <venue.toml> --annotations <DIR>
                   synthetic truth only; print bounds and recovered-vs-true errors
  eval acc-real --hand --venue <venue.toml> --annotations <DIR>
                   held-out only, fixed poses for locked shots (no re-solve),
                   hand-solved moving frames; RMS <= 2.5 px per zoom position

annotation (docs/PLAN.md M2-02, docs/DECISIONS.md D-028; needs ffprobe/ffmpeg):
  annotate <clip> [--sport <preset|file.toml>] [--frames <list>] [--out <file.json>]
           [--port <n>] [--no-browser]
                   click field points (marking crossings and mark centres by
                   marking id), true line positions and occluder masks in a
                   local browser page; saves JSON to ann/ next to the manifest
  annotate check <file.json> [--sport <preset|file.toml>] [--clip <synth clip dir>]
                   validate a file; with a synth clip, measure it against the
                   ground truth (0.5 px)
  annotate simulate <synth clip dir> [--frames <list>] [--click-error <px>] [--seed <n>]
                   [--out <file.json>]
                   annotate by simulated clicks through snap and the file
                   format, then measure against the ground truth (0.5 px)

real footage (docs/PLAN.md M2-01, docs/DECISIONS.md D-029; build with --features ndi):
  record-ndi --list [--wait <s>]
                   list the NDI senders on the network; exit 2 with
                   'NDI unavailable' without GStreamer's NDI plugin or the runtime
  record-ndi --source <name|host:port> --out <file.mov> (--seconds <s> | --frames <n>)
             [--connect-timeout <s>] [--clock timecode|timestamp] [--overwrite] [--keep-failed]
                   record a clean 1080p59.94 clip as ProRes 422 HQ 10-bit
                   (8-bit NDI widened c10 = c8 * 4), refuse any other format
                   or a lost frame, check it (T-FILEIO checks), print its
                   SHA256SUMS line and manifest row

camera files (docs/PLAN.md M2-13a; needs ffprobe/ffmpeg):
  ingest check <file>...
                   classify camera files: ACCEPT, or REFUSE with every reason
                   as the camera setting to change (1920x1080p59.94
                   progressive; ProRes 422 HQ, HQX 4:2:2, or H.264/HEVC 8- or
                   10-bit 4:2:0/4:2:2 at any bit rate, noted under 20 Mb/s;
                   legal range; Rec.709
                   SDR); exit 1 on any refusal
  ingest <in> --out <out.mov> [--overwrite] [--keep-failed]
                   bring an accepted camera file to the internal format: a
                   ProRes 422 HQ file is remuxed with BT.709 tags (no
                   re-encode), anything else is transcoded to ProRes 422 HQ
                   10-bit 4:2:2; checked (frame count, T-FILEIO; the GStreamer
                   decode too with --features fileio), SHA256SUMS line and
                   manifest row printed, <out>.ingest.json written; the
                   original stays outside the footage set

Not implemented yet (docs/PLAN.md M2 onward): the other evals.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(run(&args))
}

fn run(args: &[String]) -> u8 {
    let Some(cmd) = args.first() else {
        eprint!("{USAGE}");
        return EXIT_ERROR;
    };
    let rest = &args[1..];
    let result = match cmd.as_str() {
        "lint-crates" => lint::crates::main(rest),
        "lint-types" => lint::types::main(rest),
        "lint-sport" => lint::sport::main(rest),
        "lint-licences" => lint::licences::main(rest),
        "conv" => conv::main(rest),
        "composite" => composite::main(rest),
        "render-check" => render::main(rest),
        "testimage" => logo::testimage_main(rest),
        "report" => report::cli::main(rest),
        "sport" => sport::main(rest),
        "synth" => synth::main(rest),
        "eval" => eval::main(rest),
        "bench" => bench_layer::main(rest),
        "calibrate" => calibrate::main(rest),
        "annotate" => annotate::main(rest),
        "matte" => matte::main(rest),
        "plate" => plate::main(rest),
        "record-ndi" => record_ndi::main(rest),
        "ingest" => ingest::main(rest),
        "contact-sheet" => match rest.first().map(String::as_str) {
            Some("matte") => matte::contact::main(&rest[1..]),
            Some(other) => Err(format!("contact-sheet: unknown kind '{other}'")),
            None => Err(format!(
                "contact-sheet: name the kind\n{}",
                matte::contact::USAGE
            )),
        },
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            return EXIT_OK;
        }
        other => {
            eprintln!(
                "notele-tools: '{other}' is not implemented (see docs/PLAN.md); run --help for the commands that exist"
            );
            return EXIT_ERROR;
        }
    };
    match result {
        Ok(true) => EXIT_OK,
        Ok(false) => EXIT_FAIL,
        Err(e) => {
            eprintln!("notele-tools {cmd}: error: {e}");
            EXIT_ERROR
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn unknown_and_unimplemented_commands_are_errors_not_passes() {
        assert_eq!(run(&s(&[])), EXIT_ERROR);
        assert_eq!(run(&s(&["synth"])), EXIT_ERROR);
        assert_eq!(run(&s(&["sport"])), EXIT_ERROR);
        assert_eq!(run(&s(&["sport", "check"])), EXIT_ERROR);
        assert_eq!(run(&s(&["matte"])), EXIT_ERROR);
        assert_eq!(run(&s(&["contact-sheet"])), EXIT_ERROR);
        assert_eq!(run(&s(&["eval", "matte"])), EXIT_ERROR);
        assert_eq!(run(&s(&["no-such-command"])), EXIT_ERROR);
    }

    #[test]
    fn help_is_ok() {
        assert_eq!(run(&s(&["--help"])), EXIT_OK);
    }
}
