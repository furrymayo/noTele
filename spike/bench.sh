#!/usr/bin/env bash
# THROWAWAY spike benchmark (card P0-C). Reproduces every number in
# docs/STATUS.md "Stack spike" for one host. Data goes OUTSIDE the repo.
#
#   SPIKE_DATA=/some/dir HOST="label" bash spike/bench.sh [--gst] [--cuda]
#
# Needs: cargo (toolchain from rust-toolchain.toml), ffmpeg CLI with
# prores_ks + ffv1, uv (for the model generator), a GPU adapter for wgpu
# (Metal, Vulkan, or Mesa lavapipe). --gst needs GStreamer >= 1.24 dev files
# plus gst-libav. --cuda needs an NVIDIA driver with CUDA 13 / TensorRT libs.
set -euo pipefail
cd "$(dirname "$0")"
: "${SPIKE_DATA:?set SPIKE_DATA to a scratch directory outside the repo}"
HOST=${HOST:-unlabelled host}
FRAMES=${FRAMES:-600}
FEATURES=()
GST=0
CUDA=0
for a in "$@"; do
  case "$a" in
    --gst) GST=1; FEATURES+=(gst);;
    --cuda) CUDA=1; FEATURES+=(cuda);;
    *) echo "unknown arg $a" >&2; exit 2;;
  esac
done
mkdir -p "$SPIKE_DATA/reports"
FEAT=$(IFS=,; echo "${FEATURES[*]:-}")
cargo build --release --locked ${FEAT:+--features "$FEAT"}
BIN="${CARGO_TARGET_DIR:-target}/release/notele-spike"
R="$SPIKE_DATA/reports"
log() { echo; echo "### $*"; }

log "model (generated, checksum-verified)"
bash model/fetch-model.sh "$SPIKE_DATA/spike-unet-s.onnx"
MODEL="$SPIKE_DATA/spike-unet-s.onnx"

log "adapter"; "$BIN" info | tee "$R/info.txt"

log "gen: synthetic 1080p59.94 ProRes 422 HQ, $FRAMES frames"
"$BIN" gen --out "$SPIKE_DATA/field-prores.mov" --frames "$FRAMES" --codec prores | tee "$R/gen-prores.txt"

log "run A: ffmpeg I/O, ProRes in/out, no model, with bit-exact verify"
"$BIN" run --in "$SPIKE_DATA/field-prores.mov" --out "$SPIKE_DATA/out-A.mov" --verify --host "$HOST" --report "$R/A.md"

log "run B: ffmpeg I/O, ProRes, model serial (CPU EP, 4 threads)"
"$BIN" run --in "$SPIKE_DATA/field-prores.mov" --out "$SPIKE_DATA/out-B.mov" --model "$MODEL" --model-mode serial --ep cpu --threads 4 --host "$HOST" --report "$R/B.md"

log "run C: ffmpeg I/O, ProRes, model async (CPU EP, 4 threads)"
"$BIN" run --in "$SPIKE_DATA/field-prores.mov" --out "$SPIKE_DATA/out-C.mov" --model "$MODEL" --model-mode async --ep cpu --threads 4 --host "$HOST" --report "$R/C.md"

log "model alone (CPU EP, 4 and 8 threads, 200 runs)"
"$BIN" model-bench --model "$MODEL" --ep cpu --threads 4 --frames 200 --host "$HOST" | tee "$R/model-cpu4.txt"
"$BIN" model-bench --model "$MODEL" --ep cpu --threads 8 --frames 200 --host "$HOST" | tee "$R/model-cpu8.txt"

if [ "$CUDA" = 1 ]; then
  for ep in cuda tensorrt; do
    log "model alone ($ep EP) and run D-$ep (model serial)"
    "$BIN" model-bench --model "$MODEL" --ep "$ep" --frames 200 --host "$HOST" | tee "$R/model-$ep.txt"
    "$BIN" run --in "$SPIKE_DATA/field-prores.mov" --out "$SPIKE_DATA/out-D-$ep.mov" --model "$MODEL" --model-mode serial --ep "$ep" --host "$HOST" --report "$R/D-$ep.md"
  done
fi

if [ "$GST" = 1 ]; then
  log "run E: GStreamer I/O (decodebin in, avenc_prores_ks + qtmux out), no model"
  "$BIN" run --io gst --in "$SPIKE_DATA/field-prores.mov" --out "$SPIKE_DATA/out-E.mov" --verify --host "$HOST" --report "$R/E.md"
fi

log "contact sheet"
bash contact-sheet.sh "$SPIKE_DATA/out-A.mov" "$SPIKE_DATA/contact-sheet.png"

log "output files: frame count, rate, format and colour tags"
bad=0
for f in "$SPIKE_DATA"/field-prores.mov "$SPIKE_DATA"/out-*.mov; do
  p=$(ffprobe -v error -count_packets -select_streams v:0 -show_entries \
    stream=codec_name,profile,pix_fmt,r_frame_rate,nb_read_packets,color_range,color_space,color_transfer,color_primaries \
    -of compact=p=0 "$f")
  # ProRes has no range field in its bitstream: FFmpeg 9 reports "tv", FFmpeg 6.1 "unknown".
  case "|$p|" in *"|color_range=unknown|"*) p="${p/color_range=unknown/color_range=tv (implicit)}";; esac
  echo "$(basename "$f"): $p"
  for want in "r_frame_rate=60000/1001" "nb_read_packets=$FRAMES" "pix_fmt=yuv422p10le" \
              "color_space=bt709" "color_transfer=bt709" "color_primaries=bt709"; do
    case "|$p|" in *"|$want|"*) ;; *) echo "  MISMATCH: want $want" >&2; bad=1;; esac
  done
done
[ "$bad" = 0 ] || { echo "bench: output file check FAILED" >&2; exit 1; }
echo "reports in $R"
