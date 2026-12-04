// The compositor's layer build (docs/SPEC.md §11.2, §11.3; card M2-05):
// three compute passes from the drawn layer textures, the matte and the
// video frame to the packed 96 x 72 tile layer. The CPU reference of the
// same arithmetic is compositor/reference.rs; the tile word layout is
// documented in compositor/layer.rs and must match it exactly.
//
// Pass 1 `cs_pixel`  (one thread per pixel): alpha_q, py, per-pixel pcb/pcr
//                     into the full-frame term buffers; marks active tiles.
// Pass 2 `cs_slots`  (one thread): slot per active tile, count in header.
// Pass 3 `cs_pack`   (one thread per pixel pair): the [1 2 1] chroma filter
//                     and the packed tile words.
//
// frame_fetch.wgsl is appended to this file: it provides luma(x, row) for
// both layouts from `kp` and `frame_words`.

struct Params {
    width: u32,
    height: u32,
    // 0 = Planar16, 1 = V210 (frame_fetch.wgsl).
    pixel_layout: u32,
    // V210: u32 words per row.
    row_words: u32,
    has_matte: u32,
    cols: u32,
    rows: u32,
    tile_count: u32,
    gain: f32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

const TILE_W: u32 = 96u;
const TILE_H: u32 = 72u;
const TILE_SITES: u32 = 3456u;
const ALPHA_WORDS: u32 = 3456u;
const OFF_PY: u32 = 3456u;
const OFF_AC: u32 = 10368u;
const OFF_PCB: u32 = 13824u;
const OFF_PCR: u32 = 17280u;
const TILE_WORDS: u32 = 20736u;
const ALPHA_FULL: f32 = 65535.0;
const FILL_SCALE: f32 = 16.0;
const FILL_SCALE_I: i32 = 16;
const CHROMA_LIMIT: i32 = 448 * 16;
const NO_SLOT: u32 = 0xffffffffu;
const WINDOW_HALF: i32 = 7;

@group(0) @binding(0) var<uniform> kp: Params;
@group(0) @binding(1) var<storage, read> frame_words: array<u32>;
@group(0) @binding(2) var<storage, read> matte_words: array<u32>;
@group(0) @binding(3) var layer_tex: texture_2d<f32>;
@group(0) @binding(4) var aux_tex: texture_2d<f32>;
// Per pixel: (alpha_q, py, pcb, pcr).
@group(0) @binding(5) var<storage, read_write> px_terms: array<vec4<i32>>;
// [0] = active tile count after pass 2; [1 + t] per tile: 0 inactive / 1
// active after pass 1, the slot or NO_SLOT after pass 2.
@group(0) @binding(6) var<storage, read_write> tile_slot: array<atomic<u32>>;
@group(0) @binding(7) var<storage, read_write> tiles: array<u32>;

fn matte_at(p: u32) -> f32 {
    if (kp.has_matte == 0u) {
        return 1.0;
    }
    let w = matte_words[p / 2u];
    let v = (w >> ((p & 1u) * 16u)) & 0xffffu;
    return f32(v) / ALPHA_FULL;
}

// floor(x + 0.5), the quantiser of reference.rs.
fn q(x: f32) -> f32 {
    return floor(x + 0.5);
}

// Mean of the video luma over the 15 x 15 window clamped to the frame.
fn local_mean(x: i32, y: i32) -> f32 {
    let x0 = max(x - WINDOW_HALF, 0);
    let x1 = min(x + WINDOW_HALF, i32(kp.width) - 1);
    let y0 = max(y - WINDOW_HALF, 0);
    let y1 = min(y + WINDOW_HALF, i32(kp.height) - 1);
    var sum = 0u;
    for (var yy = y0; yy <= y1; yy++) {
        for (var xx = x0; xx <= x1; xx++) {
            sum += luma(u32(xx), u32(yy));
        }
    }
    let n = u32(x1 - x0 + 1) * u32(y1 - y0 + 1);
    return f32(sum) / f32(n);
}

// BT.709 R'G'B' (0 to 1) to limited-range codes (reference::ycbcr_codes).
fn ycbcr_codes(rgb: vec3<f32>) -> vec3<f32> {
    let y = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    let cb = (rgb.b - y) / (2.0 * (1.0 - 0.0722));
    let cr = (rgb.r - y) / (2.0 * (1.0 - 0.2126));
    return vec3<f32>(64.0 + 876.0 * y, 512.0 + 896.0 * cb, 512.0 + 896.0 * cr);
}

@compute @workgroup_size(8, 8)
fn cs_pixel(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= kp.width || y >= kp.height) {
        return;
    }
    let p = y * kp.width + x;
    let rgba = textureLoad(layer_tex, vec2<i32>(i32(x), i32(y)), 0);
    let a = clamp(rgba.a, 0.0, 1.0);
    var alpha = 0u;
    var py = 0;
    var pcb = 0;
    var pcr = 0;
    if (a > 0.0) {
        let aux = textureLoad(aux_tex, vec2<i32>(i32(x), i32(y)), 0);
        let tau = clamp(aux.r / a, 0.0, 1.0);
        let under = clamp(aux.g / a, 0.0, 1.0);
        let m = matte_at(p);
        let gain = clamp(kp.gain, 0.0, 1.0);
        alpha = u32(q(a * (under * m + (1.0 - under)) * gain * ALPHA_FULL));
        if (alpha > 0u) {
            let rgb = clamp(rgba.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0));
            let codes = ycbcr_codes(rgb);
            var y_g = codes.x;
            if (tau > 0.0) {
                let yv = f32(luma(x, y));
                y_g += tau * (yv - local_mean(i32(x), i32(y)));
            }
            let y16 = i32(q(clamp(y_g, 64.0, 940.0) * FILL_SCALE));
            let cb16 = i32(q(clamp(codes.y, 64.0, 960.0) * FILL_SCALE));
            let cr16 = i32(q(clamp(codes.z, 64.0, 960.0) * FILL_SCALE));
            let ai = i32(alpha);
            py = ai * (y16 - 64 * FILL_SCALE_I);
            pcb = ai * (cb16 - 512 * FILL_SCALE_I);
            pcr = ai * (cr16 - 512 * FILL_SCALE_I);
        }
    }
    px_terms[p] = vec4<i32>(i32(alpha), py, pcb, pcr);
    if (alpha > 0u) {
        let col = x / TILE_W;
        let row = y / TILE_H;
        let t = 1u + row * kp.cols + col;
        atomicMax(&tile_slot[t], 1u);
        // The next tile's first chroma site reads this tile's last pixel.
        if (x % TILE_W == TILE_W - 1u && col + 1u < kp.cols) {
            atomicMax(&tile_slot[t + 1u], 1u);
        }
    }
}

@compute @workgroup_size(1)
fn cs_slots() {
    var count = 0u;
    for (var t = 1u; t <= kp.tile_count; t++) {
        if (atomicLoad(&tile_slot[t]) != 0u) {
            atomicStore(&tile_slot[t], count);
            count += 1u;
        } else {
            atomicStore(&tile_slot[t], NO_SLOT);
        }
    }
    atomicStore(&tile_slot[0], count);
}

fn term_index(x: i32, y: u32) -> u32 {
    let xc = clamp(x, 0, i32(kp.width) - 1);
    return y * kp.width + u32(xc);
}

@compute @workgroup_size(8, 8)
fn cs_pack(@builtin(global_invocation_id) gid: vec3<u32>) {
    let k = gid.x;
    let y = gid.y;
    let x = 2u * k;
    if (x >= kp.width || y >= kp.height) {
        return;
    }
    let col = x / TILE_W;
    let row = y / TILE_H;
    let slot = atomicLoad(&tile_slot[1u + row * kp.cols + col]);
    if (slot == NO_SLOT) {
        return;
    }
    let base = slot * TILE_WORDS;
    let lx = x - col * TILE_W;
    let ly = y - row * TILE_H;
    let p0 = y * kp.width + x;
    let t0 = px_terms[p0];
    let t1 = px_terms[p0 + 1u];
    let a0 = u32(t0.x);
    let a1 = u32(t1.x);
    let local = ly * TILE_W + lx;
    tiles[base + local / 2u] = (a0 & 0xffffu) | ((a1 & 0xffffu) << 16u);
    tiles[base + OFF_PY + local] = u32(t0.y);
    tiles[base + OFF_PY + local + 1u] = u32(t1.y);
    // [1 2 1] onto the co-sited chroma position; the tap at -1 repeats
    // pixel 0 (reference::chroma_terms).
    let tl = px_terms[term_index(i32(x) - 1, y)];
    let tr = px_terms[term_index(i32(x) + 1, y)];
    let ac = u32(tl.x) + 2u * a0 + u32(tr.x);
    let lim = i32(ac) * CHROMA_LIMIT;
    let pcb = clamp(tl.z + 2 * t0.z + tr.z, -lim, lim);
    let pcr = clamp(tl.w + 2 * t0.w + tr.w, -lim, lim);
    let site = ly * (TILE_W / 2u) + lx / 2u;
    tiles[base + OFF_AC + site] = ac;
    tiles[base + OFF_PCB + site] = u32(pcb);
    tiles[base + OFF_PCR + site] = u32(pcr);
}
