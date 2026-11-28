#!/usr/bin/env bash
# Produce the spike model deterministically and verify its pinned SHA-256.
# The weights are never committed (docs/DECISIONS.md D-004).
# Usage: bash spike/model/fetch-model.sh OUT.onnx
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:?output path}
want=$(cut -d' ' -f1 "$here/model.sha256")
sha() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
if [ -f "$out" ] && [ "$(sha "$out")" = "$want" ]; then
  echo "model ok (cached): $out"; exit 0
fi
venv=${SPIKE_VENV:-$HOME/.cache/notele-spike-venv}
if [ ! -x "$venv/bin/python" ]; then
  uv venv "$venv" --python 3.12
  VIRTUAL_ENV="$venv" uv pip install -r "$here/requirements.txt"
fi
"$venv/bin/python" "$here/make_model.py" "$out"
got=$(sha "$out")
if [ "$got" != "$want" ]; then
  echo "checksum mismatch: got $got want $want" >&2; exit 1
fi
echo "model ok: $out ($got)"
