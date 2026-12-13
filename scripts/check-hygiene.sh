#!/usr/bin/env bash
# Repository hygiene gate (part of scripts/ci-local.sh, so it runs in CI too).
#
# Checks TRACKED files only (git ls-files) for things brief §2.9 and AGENTS.md
# forbid: footage, model weights, vendor SDK files, oversized files, secrets,
# IPv4 literals, home-directory paths, and stray agent context files.
# Exit 0 = clean, 1 = violation(s) found (each printed).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

SELF="scripts/check-hygiene.sh"
MAX_BYTES=$((2 * 1024 * 1024))       # any tracked file
MAX_FIXTURE_MODEL_BYTES=$((1024 * 1024))  # testdata/fixtures/models/*.onnx (D-004)
fail=0
bad() { echo "hygiene: $*" >&2; fail=1; }

count=0
# while-read, not mapfile: macOS ships bash 3.2.
while IFS= read -r f; do
  [ -f "$f" ] || continue
  count=$((count + 1))
  base=${f##*/}
  lower=$(printf '%s' "$f" | tr '[:upper:]' '[:lower:]')

  # 1. Exactly one context file: AGENTS.md at the root.
  case "$base" in
    CLAUDE.md|HERMES.md|GEMINI.md|.cursorrules|.windsurfrules|copilot-instructions.md)
      bad "$f: agent context file (only the root AGENTS.md is allowed)";;
    AGENTS.md) [ "$f" = "AGENTS.md" ] || bad "$f: nested AGENTS.md (only the root one is allowed)";;
  esac

  # 2. Footage and raw video.
  case "$lower" in
    *.mov|*.mp4|*.m4v|*.mxf|*.mkv|*.avi|*.webm|*.ts|*.m2ts|*.mts|*.braw|*.r3d|*.ari|\
    *.y4m|*.yuv|*.v210|*.uyvy|*.nv12|*.raw|*.dpx|*.exr|*.h264|*.h265|*.264|*.265|*.hevc|\
    *.wav|*.aif|*.aiff)
      bad "$f: footage/media file in git";;
  esac
  case "$f" in
    testdata/real/MANIFEST.md|testdata/real/SHA256SUMS|testdata/real/*.sha256) ;;
    testdata/real/*) bad "$f: only MANIFEST.md and checksum files may be tracked under testdata/real/";;
  esac

  # 3. Model weights (tiny permissive fixtures allowed, D-004).
  case "$lower" in
    *.onnx)
      case "$f" in
        testdata/fixtures/models/*.onnx)
          sz=$(wc -c <"$f" | tr -d ' ')
          [ "$sz" -lt "$MAX_FIXTURE_MODEL_BYTES" ] || bad "$f: fixture model is $sz bytes (limit 1 MiB)"
          grep -qF "$base" THIRD_PARTY.md || bad "$f: fixture model not listed in THIRD_PARTY.md";;
        *) bad "$f: model weights outside testdata/fixtures/models/";;
      esac;;
    *.ort|*.pt|*.pth|*.ckpt|*.safetensors|*.tflite|*.pb|*.engine|*.plan|*.trt|*.gguf|*.npz|*.h5)
      bad "$f: model weights in git";;
  esac

  # 4. Vendor SDK files (DeckLink, NDI, AJA).
  case "$lower" in
    *decklinkapi*|*processing.ndi.*|*libndi*|*ntv2*)
      bad "$f: looks like a vendor SDK file";;
  esac

  # 5. Size.
  sz=$(wc -c <"$f" | tr -d ' ')
  [ "$sz" -le "$MAX_BYTES" ] || bad "$f: $sz bytes (limit $MAX_BYTES)"

  # 6. Secrets-looking files.
  case "$lower" in
    .env|.env.*|*/.env|*/.env.*|*.pem|*.key|*.p12|*.pfx|*id_rsa*|*id_ed25519*)
      case "$base" in .env.example) ;; *) bad "$f: secret-looking file";; esac;;
  esac
done < <(git ls-files)

# 7. Content scans over tracked text files (this script excluded: it holds the
#    patterns). Patterns are split so this file does not match itself either.
home_pat='/'"Users"'/|/'"home"'/[a-z_][a-z0-9_-]*/'
ipv4_pat='(^|[^0-9.])([0-9]{1,3}\.){3}[0-9]{1,3}([^0-9.]|$)'
secret_pat='BEGIN [A-Z ]*PRIVATE '"KEY"'|gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}'

scan() {
  local label=$1 pat=$2 strip=${3:-} out
  # Lockfiles are machine-written and full of dotted versions (e.g. "+sdk-1.4.341.0").
  if out=$(git grep -nIE "$pat" -- . ":(exclude)$SELF" ":(exclude)Cargo.lock" ":(exclude)**/Cargo.lock"); then
    while IFS= read -r line; do
      # Optional: drop tokens matching $strip from the line's text and test
      # again, so an allowed token never hides a real match beside it.
      if [ -n "$strip" ] && ! printf '%s\n' "${line#*:*:}" | sed -E "s/$strip//g" | grep -qE "$pat"; then
        continue
      fi
      bad "$label: $line"
    done <<<"$out"
  fi
}
# Semver build metadata such as "+sdk-1.4.341.0" (crate versions in
# THIRD_PARTY.md must match Cargo.lock exactly) is not an address. Loopback and
# the unspecified address (RFC 5735: 127.0.0.1, 0.0.0.0) name no host either;
# the control API binds and documents them (D-039). Nothing else is exempt.
semver_build='\+[A-Za-z][A-Za-z]*-[0-9]+(\.[0-9]+)+'
reserved_ip='127\.0\.0\.1|0\.0\.0\.0'
scan "home-directory path" "$home_pat"
scan "IPv4 literal" "$ipv4_pat" "$semver_build|$reserved_ip"
scan "secret-looking token" "$secret_pat"

# 8. AGENTS.md must be plain markdown: no HTML comments or hidden elements.
if [ -f AGENTS.md ] && grep -nE '<!--|<details|<div|<span|style=' AGENTS.md >/dev/null; then
  bad "AGENTS.md: contains HTML comments or hidden elements"
fi

if [ "$fail" -eq 0 ]; then
  echo "hygiene: OK ($count tracked files checked)"
fi
exit "$fail"
