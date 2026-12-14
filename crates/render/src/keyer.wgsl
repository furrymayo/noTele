// The GPU colour keyer (docs/SPEC.md §10.2; docs/DECISIONS.md D-027; card
// M2-04). Three compute passes, each a mirror of the CPU reference in
// `notele-matte` (`palette`, `lut`, `frame`, `reference`):
//
//   cs_bake_lut  entries + blend pairs (storage) -> lut (storage): the
//                129^3 f32 table, node i at code 8 i on each axis,
//                [y][cb][cr], cr fastest, whenever the preset revision
//                changes. Blend pairs (D-027 l) are index pairs of include
//                entries whose groups touch; their mixtures score through
//                `blend_score`.
//   cs_key       frame (storage, Planar16 or V210 bytes) + lut -> raw key per
//                pixel (storage f32), colour by the one chroma rule, trilinear
//                lookup.
//   cs_filter    raw -> 3 x 3 median (clamp-to-edge), u16 = floor(k * 65535
//                + 0.5), two pixels per u32 word (pixel 2k in the low half),
//                plus the MatteStats counters over the footprint mask
//                (workgroup-reduced atomics).
//
// Arithmetic is f32 throughout; the CPU reference does the score in f64 and
// stores f32 nodes, then the same f32 trilinear lookup and median.

const LUT_NODES: u32 = 129u;
const LUT_LEN: u32 = 2146689u;      // 129^3
const LUT_STEP: f32 = 8.0;
const MAX_CODE: f32 = 1023.0;
const MATTE_FULL_SCALE: f32 = 65535.0;
const PAINTABLE_MIN: u32 = 58982u;  // key >= 0.9
const UNCERTAIN_MIN: u32 = 6554u;   // key > 0.1

// ---- bake ------------------------------------------------------------------

struct Entry {
    // centre codes (xyz), w unused.
    centre: vec4<f32>,
    // inner semi-axes (xyz), w unused.
    inner: vec4<f32>,
    // outer semi-axes (xyz), w unused.
    outer: vec4<f32>,
};

struct BakeParams {
    include_count: u32,
    exclude_count: u32,
    // Blend pairs: `pairs` holds 2 * pair_count include-entry indices.
    pair_count: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> bake: BakeParams;
@group(0) @binding(1) var<storage, read> entries: array<Entry>;
@group(0) @binding(2) var<storage, read_write> lut_out: array<f32>;
@group(0) @binding(3) var<storage, read> pairs: array<u32>;

fn ellipsoid_distance(c: vec3<f32>, centre: vec3<f32>, axes: vec3<f32>) -> f32 {
    let d = (c - centre) / axes;
    return sqrt(dot(d, d));
}

// palette::score_at: 1 inside the inner ellipsoid, 0 outside the outer,
// linear along the ray between them; identical ellipsoids give a hard edge.
fn score_at(c: vec3<f32>, centre: vec3<f32>, inner: vec3<f32>, outer: vec3<f32>) -> f32 {
    let d_i = ellipsoid_distance(c, centre, inner);
    if (d_i <= 1.0) {
        return 1.0;
    }
    let d_o = ellipsoid_distance(c, centre, outer);
    if (d_o >= 1.0) {
        return 0.0;
    }
    let den = d_i - d_o;
    if (den <= 0.0) {
        return 0.0;
    }
    return clamp(d_i * (1.0 - d_o) / den, 0.0, 1.0);
}

fn entry_score(c: vec3<f32>, e: Entry) -> f32 {
    return score_at(c, e.centre.xyz, e.inner.xyz, e.outer.xyz);
}

// palette::blend_score: the ellipsoid score against a point interpolated
// between entries a and b with separate luma (t_y) and chroma (t_c)
// weights, axes interpolated the same way. Outside the union of the two
// outer boxes the score is 0 without the arithmetic.
fn blend_score(c: vec3<f32>, a: Entry, b: Entry) -> f32 {
    let lo = min(a.centre.xyz - a.outer.xyz, b.centre.xyz - b.outer.xyz);
    let hi = max(a.centre.xyz + a.outer.xyz, b.centre.xyz + b.outer.xyz);
    if (any(c < lo) || any(c > hi)) {
        return 0.0;
    }
    let dy = b.centre.x - a.centre.x;
    var t_y = 0.0;
    if (dy != 0.0) {
        t_y = clamp((c.x - a.centre.x) / dy, 0.0, 1.0);
    }
    let d = b.centre.yz - a.centre.yz;
    let dd = dot(d, d);
    var t_c = 0.0;
    if (dd != 0.0) {
        t_c = clamp(dot(c.yz - a.centre.yz, d) / dd, 0.0, 1.0);
    }
    let t = vec3<f32>(t_y, t_c, t_c);
    let centre = a.centre.xyz + (b.centre.xyz - a.centre.xyz) * t;
    let inner = a.inner.xyz + (b.inner.xyz - a.inner.xyz) * t;
    let outer = a.outer.xyz + (b.outer.xyz - a.outer.xyz) * t;
    return score_at(c, centre, inner, outer);
}

@compute @workgroup_size(64)
fn cs_bake_lut(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= LUT_LEN) {
        return;
    }
    let icr = i % LUT_NODES;
    let icb = (i / LUT_NODES) % LUT_NODES;
    let iy = i / (LUT_NODES * LUT_NODES);
    let c = vec3<f32>(f32(iy), f32(icb), f32(icr)) * LUT_STEP;
    var s_in = 0.0;
    for (var k = 0u; k < bake.include_count; k = k + 1u) {
        s_in = max(s_in, entry_score(c, entries[k]));
    }
    for (var k = 0u; k < bake.pair_count; k = k + 1u) {
        s_in = max(s_in, blend_score(c, entries[pairs[2u * k]], entries[pairs[2u * k + 1u]]));
    }
    var s_ex = 0.0;
    for (var k = 0u; k < bake.exclude_count; k = k + 1u) {
        s_ex = max(s_ex, entry_score(c, entries[bake.include_count + k]));
    }
    lut_out[i] = s_in * (1.0 - s_ex);
}

// ---- per-frame parameters ----------------------------------------------------

struct Params {
    width: u32,
    height: u32,
    // 0 = Planar16 (yuv422p10le bytes), 1 = V210.
    pixel_layout: u32,
    // 1 when a footprint mask is bound; 0 = the whole frame counts.
    has_footprint: u32,
    // V210: u32 words per row (row bytes / 4).
    row_words: u32,
    pixel_count: u32,
    // ceil(pixel_count / 2): u32 words of the matte.
    word_count: u32,
    // 1 when a captured plate view is bound.
    has_plate: u32,
};

// ---- key -------------------------------------------------------------------

@group(0) @binding(0) var<uniform> kp: Params;
@group(0) @binding(1) var<storage, read> frame_words: array<u32>;
@group(0) @binding(2) var<storage, read> lut_in: array<f32>;
@group(0) @binding(3) var<storage, read_write> raw_out: array<f32>;
// Per pixel: Y', Cb, Cr, valid (0 or 1). Immutable between explicit uploads.
@group(0) @binding(4) var<storage, read> plate_view: array<vec4<f32>>;
struct Difference {
    gain_lo: vec4<f32>,    // xyz gain, w d_lo
    offset_hi: vec4<f32>,  // xyz offset, w d_hi
    options: vec4<f32>,    // w_c, difference-only (1), enabled (1), padding
};
@group(0) @binding(5) var<uniform> difference: Difference;

// frame::pixel_chroma: even x uses sample x / 2; odd x the mean of x / 2 and
// x / 2 + 1, or x / 2 alone for the last odd pixel of the row.
fn pixel_colour(x: u32, row: u32) -> vec3<f32> {
    let y = f32(luma(x, row));
    if ((x & 1u) == 0u) {
        let c = chroma(x / 2u, row);
        return vec3<f32>(y, f32(c.x), f32(c.y));
    }
    let c0 = chroma(x / 2u, row);
    if (x + 1u >= kp.width) {
        return vec3<f32>(y, f32(c0.x), f32(c0.y));
    }
    let c1 = chroma(x / 2u + 1u, row);
    return vec3<f32>(y, 0.5 * (f32(c0.x) + f32(c1.x)), 0.5 * (f32(c0.y) + f32(c1.y)));
}

fn node(iy: u32, icb: u32, icr: u32) -> f32 {
    return lut_in[(iy * LUT_NODES + icb) * LUT_NODES + icr];
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    return a + (b - a) * t;
}

// lut::lookup_nodes: clamp to 0..=1023, /8, trilinear; lerp along cr, then
// cb, then y.
fn lut_lookup(c: vec3<f32>) -> f32 {
    let u = clamp(c, vec3<f32>(0.0), vec3<f32>(MAX_CODE)) / LUT_STEP;
    let i = floor(u);
    let f = u - i;
    let iy = u32(i.x);
    let ib = u32(i.y);
    let ir = u32(i.z);
    let c00 = lerp(node(iy, ib, ir), node(iy, ib, ir + 1u), f.z);
    let c01 = lerp(node(iy, ib + 1u, ir), node(iy, ib + 1u, ir + 1u), f.z);
    let c10 = lerp(node(iy + 1u, ib, ir), node(iy + 1u, ib, ir + 1u), f.z);
    let c11 = lerp(node(iy + 1u, ib + 1u, ir), node(iy + 1u, ib + 1u, ir + 1u), f.z);
    let c0 = lerp(c00, c01, f.y);
    let c1 = lerp(c10, c11, f.y);
    return lerp(c0, c1, f.x);
}

@compute @workgroup_size(16, 16)
fn cs_key(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= kp.width || y >= kp.height) {
        return;
    }
    let index = y * kp.width + x;
    let colour = pixel_colour(x, y);
    var key = lut_lookup(colour);
    if (kp.has_plate == 1u && difference.options.z == 1.0) {
        let plate = plate_view[index];
        if (plate.w == 1.0) {
            let corrected = difference.gain_lo.xyz * plate.xyz + difference.offset_hi.xyz;
            let delta = (colour - corrected) * vec3<f32>(1.0, difference.options.x, difference.options.x);
            let d = sqrt(delta.x * delta.x + delta.y * delta.y + delta.z * delta.z);
            let lo = difference.gain_lo.w;
            let hi = difference.offset_hi.w;
            var diff = 0.0;
            if (d <= lo) { diff = 1.0; }
            else if (d < hi) { diff = (hi - d) / (hi - lo); }
            if (difference.options.y == 1.0) { key = diff; }
            else { key = min(key, diff); }
        }
    }
    raw_out[index] = key;
}

// ---- filter, pack and stats ------------------------------------------------

@group(0) @binding(0) var<uniform> fp: Params;
@group(0) @binding(1) var<storage, read> raw_in: array<f32>;
// One bit per pixel, pixel p at word p / 32, bit p % 32.
@group(0) @binding(2) var<storage, read> footprint: array<u32>;
@group(0) @binding(3) var<storage, read_write> matte: array<u32>;

struct Stats {
    footprint: atomic<u32>,
    paintable: atomic<u32>,
    uncertain: atomic<u32>,
    pad: u32,
};

@group(0) @binding(4) var<storage, read_write> stats: Stats;

var<workgroup> wg_footprint: atomic<u32>;
var<workgroup> wg_paintable: atomic<u32>;
var<workgroup> wg_uncertain: atomic<u32>;

fn raw_at(x: i32, y: i32) -> f32 {
    let xc = u32(clamp(x, 0, i32(fp.width) - 1));
    let yc = u32(clamp(y, 0, i32(fp.height) - 1));
    return raw_in[yc * fp.width + xc];
}

fn sort2(a: ptr<function, f32>, b: ptr<function, f32>) {
    let lo = min(*a, *b);
    let hi = max(*a, *b);
    *a = lo;
    *b = hi;
}

// Median of the 3 x 3 window around (x, y), clamp-to-edge: a 19-comparator
// median network (Paeth), whose result is one of the nine values, so it
// equals the CPU reference's sort-based median exactly.
fn median3x3(x: i32, y: i32) -> f32 {
    var p0 = raw_at(x - 1, y - 1);
    var p1 = raw_at(x, y - 1);
    var p2 = raw_at(x + 1, y - 1);
    var p3 = raw_at(x - 1, y);
    var p4 = raw_at(x, y);
    var p5 = raw_at(x + 1, y);
    var p6 = raw_at(x - 1, y + 1);
    var p7 = raw_at(x, y + 1);
    var p8 = raw_at(x + 1, y + 1);
    sort2(&p1, &p2); sort2(&p4, &p5); sort2(&p7, &p8);
    sort2(&p0, &p1); sort2(&p3, &p4); sort2(&p6, &p7);
    sort2(&p1, &p2); sort2(&p4, &p5); sort2(&p7, &p8);
    sort2(&p0, &p3); sort2(&p5, &p8); sort2(&p4, &p7);
    sort2(&p3, &p6); sort2(&p1, &p4); sort2(&p2, &p5);
    sort2(&p4, &p7); sort2(&p4, &p2); sort2(&p6, &p4);
    sort2(&p4, &p2);
    return p4;
}

fn in_footprint(p: u32) -> bool {
    if (fp.has_footprint == 0u) {
        return true;
    }
    return ((footprint[p / 32u] >> (p % 32u)) & 1u) == 1u;
}

// reference::quantise: floor(k * 65535 + 0.5), the same expression on both
// sides (WGSL round() is round-half-to-even; Rust's is half away from zero).
fn quantise(k: f32) -> u32 {
    return u32(floor(clamp(k, 0.0, 1.0) * MATTE_FULL_SCALE + 0.5));
}

// Returns the u16 matte value of pixel p (0 past the end) and counts it.
fn pixel_value(p: u32, fpx: ptr<function, u32>, pnt: ptr<function, u32>, unc: ptr<function, u32>) -> u32 {
    if (p >= fp.pixel_count) {
        return 0u;
    }
    let x = i32(p % fp.width);
    let y = i32(p / fp.width);
    let q = quantise(median3x3(x, y));
    if (in_footprint(p)) {
        *fpx = *fpx + 1u;
        if (q >= PAINTABLE_MIN) {
            *pnt = *pnt + 1u;
        } else if (q >= UNCERTAIN_MIN) {
            *unc = *unc + 1u;
        }
    }
    return q;
}

@compute @workgroup_size(256)
fn cs_filter(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    if (lid == 0u) {
        atomicStore(&wg_footprint, 0u);
        atomicStore(&wg_paintable, 0u);
        atomicStore(&wg_uncertain, 0u);
    }
    workgroupBarrier();
    let w = gid.x;
    var fpx = 0u;
    var pnt = 0u;
    var unc = 0u;
    if (w < fp.word_count) {
        let lo = pixel_value(2u * w, &fpx, &pnt, &unc);
        let hi = pixel_value(2u * w + 1u, &fpx, &pnt, &unc);
        matte[w] = lo | (hi << 16u);
    }
    atomicAdd(&wg_footprint, fpx);
    atomicAdd(&wg_paintable, pnt);
    atomicAdd(&wg_uncertain, unc);
    workgroupBarrier();
    if (lid == 0u) {
        atomicAdd(&stats.footprint, atomicLoad(&wg_footprint));
        atomicAdd(&stats.paintable, atomicLoad(&wg_paintable));
        atomicAdd(&stats.uncertain, atomicLoad(&wg_uncertain));
    }
}
