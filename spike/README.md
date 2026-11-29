# Stack spike (THROWAWAY)

Card P0-C, brief §9.4. This directory proves the stack end to end once and
measures it. It is **not engine code**: it is its own Cargo workspace, nothing
in `crates/*` depends on it, and it is deleted once `docs/SPEC.md` exists.
Results and decisions: `docs/STATUS.md` ("Stack spike") and `docs/DECISIONS.md`
(D-007 to D-012).

## What it does

```
gen:  GPU renders a synthetic field (turf stripes, yard lines, hashes) from a
      moving hard-coded camera -> Y'CbCr 4:2:2 10-bit -> readback -> encoder
      -> 1080p59.94 ProRes 422 HQ file (+ ground-truth camera CSV)

run:  decoder (ffmpeg CLI or GStreamer) -> 10-bit 4:2:2 planar frame
      -> GPU upload -> render two ground-plane line quads (pinhole + k1, same
         hard-coded camera) into an RGBA16F layer -> key over the video in
         Y'CbCr -> readback -> encoder -> file
      optional: GPU builds a 512x288 RGB tensor from the clean feed -> one
      ONNX model per frame through ort (serial on the output path, or async on
      its own thread with frame skipping)
```

The line position comes from the same hard-coded camera that rendered the
field, so it lands on the painted 25 and 35 yard lines by construction. That
checks projection, distortion and composite, **not** tracking (Phase 1).

## Colour path (what the spike did, honestly)

- Video is decoded to `yuv422p10le` (FFmpeg) / `I422_10LE` (GStreamer): planar
  10-bit Y'CbCr 4:2:2, BT.709 matrix, limited ("video") range, values in
  16-bit words. It stays Y'CbCr 4:2:2 10-bit on the GPU; no RGB round trip.
- Graphics are drawn in gamma-encoded R'G'B' (no linearisation), premultiplied
  alpha, into an `Rgba16Float` layer, converted with the BT.709 matrix
  (Kr 0.2126, Kb 0.0722) and keyed in Y'CbCr: `out = video * (1 - a) + gfx`.
  Layer chroma is filtered [1 2 1]/4 onto the co-sited 4:2:2 positions. Keyed
  samples are clamped to 4..1019 (legal 10-bit codes).
- Every sample the layer does not touch passes through **bit-exact**; `--verify`
  and the unit test `passthrough_is_bit_exact_outside_layer` check it.
- File codec: ProRes 422 HQ (lossy) via `prores_ks`; FFV1 (lossless) with
  `--codec ffv1`. Output is tagged BT.709 / limited range.
- Model input: nearest-neighbour downscale of the clean feed, BT.709 limited
  Y'CbCr to R'G'B' 0..1, NCHW float32. Fine for a cost measurement.
- GStreamer on macOS picked the VideoToolbox decoder (`vtdec_hw`), which hands
  out `AYUV64` (16-bit 4:4:4); `videoconvert` then makes I422_10LE. That is an
  extra chroma resample the FFmpeg path does not do.

What the real path needs (for SPEC): mixing in gamma space is what keyers do
and matches the look of a downstream keyer, but soft edges of saturated
graphics over turf will differ slightly from a linear-light mix; decide once.
SDI ingest is v210 (packed 10-bit 4:2:2), so the engine needs v210 pack/unpack
on the GPU instead of planar; ancillary data, audio and timecode pass-through
are not touched here at all; HDR/wide gamut is out of scope.

## Requirements

- Rust toolchain from `../rust-toolchain.toml` (rustup picks it up), shared
  build cache: `export CARGO_TARGET_DIR=$HOME/.cache/notele-target`.
- `ffmpeg` and `ffprobe` on `PATH` with `prores_ks` and `ffv1` (CLI only; not
  linked). Override with `NOTELE_FFMPEG=/path/to/ffmpeg`.
- A wgpu adapter: Metal (macOS), Vulkan (Linux), or Mesa lavapipe (CPU).
- `uv` (makes a Python 3.12 venv for the model generator).
- `--gst` only: GStreamer >= 1.24 with dev files, base, good and libav
  plugins. Ubuntu: `libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
  gstreamer1.0-plugins-good gstreamer1.0-libav`.
- Linux: `libssl-dev` (ort downloads ONNX Runtime over TLS at build time).
- `--cuda` (Linux + NVIDIA only): driver with CUDA 13 and TensorRT runtime
  libraries visible to the loader. Not exercised yet.

## Run

All data goes outside the repo (`*.mov` and `*.onnx` are git-ignored anyway).

```sh
export CARGO_TARGET_DIR=$HOME/.cache/notele-target
export SPIKE_DATA=$HOME/.cache/notele-spike-data

# Everything, one host (gen + runs A-C, model alone, E with --gst, contact sheet):
HOST="label for this host" bash spike/bench.sh --gst          # add --cuda on NVIDIA

# Same in a throwaway Ubuntu 24.04 container with lavapipe (CPU Vulkan):
SPIKE_DATA=$SPIKE_DATA/linux bash spike/container.sh

# Gates for this crate (fmt, clippy -D warnings, tests; lavapipe-only on Linux):
bash spike/ci.sh --gst
```

Single steps (binary at `$CARGO_TARGET_DIR/release/notele-spike`):

```sh
cargo build --release --locked --manifest-path spike/Cargo.toml --features gst
bash spike/model/fetch-model.sh $SPIKE_DATA/spike-unet-s.onnx
B=$CARGO_TARGET_DIR/release/notele-spike
$B info
$B gen --out $SPIKE_DATA/field-prores.mov --frames 600
$B run --in $SPIKE_DATA/field-prores.mov --out $SPIKE_DATA/out-A.mov --verify
$B run --in $SPIKE_DATA/field-prores.mov --out $SPIKE_DATA/out-B.mov \
   --model $SPIKE_DATA/spike-unet-s.onnx --model-mode serial --ep cpu --threads 4
$B run --in ... --out ... --model ... --model-mode async
$B run --io gst --in $SPIKE_DATA/field-prores.mov --out $SPIKE_DATA/out-E.mov --verify
$B model-bench --model $SPIKE_DATA/spike-unet-s.onnx --ep cpu --threads 4 --frames 200
bash spike/contact-sheet.sh $SPIKE_DATA/out-A.mov docs/img/spike-contact-sheet.png
```

## Reading the numbers

- `end to end` is wall time from opening the decoder to the encoder closing
  the file, over all frames. "Faster than real time" means > 59.94 fps.
- Stage rows exclude the first 5 frames (warm-up). Decode and encode run on
  their own threads, so the stages overlap; the slowest stage sets the rate.
  `wait for free output buffer` is time the GPU thread spent blocked because
  the encoder was behind (4-frame pool each side).
- Upload/render/readback are wall times around blocking calls (each waits for
  the GPU), so they include submission and synchronisation, not just GPU time.
- Host label and evidence class matter: a Mac or container number is
  developer evidence, never a Linux + NVIDIA result.

## The model

`model/make_model.py` builds a small UNet-shaped segmentation net (input
`image` [1,3,288,512], output `mask` [1,1,288,512], about 5.2 GFLOP per frame,
opset 17) with **seeded random weights**. It measures what a realistic small
per-frame net costs, not accuracy. `model/fetch-model.sh` regenerates it with
pinned `onnx`/`numpy` and checks the SHA-256 in `model/model.sha256`; the file
is never committed.
