// THROWAWAY spike shaders (card P0-C). Spike-only conventions; see camera.rs.
//
// Video stays in Y'CbCr 4:2:2 10-bit, BT.709, limited range, end to end.
// Graphics are rendered in R'G'B' (gamma-encoded, no transfer function
// applied), premultiplied alpha, into an Rgba16Float layer. The composite
// keys the layer over the video *in Y'CbCr*: because Y'CbCr is an affine
// transform of R'G'B', a convex mix there equals the same mix in R'G'B', and
// every sample the layer does not touch (alpha == 0) passes through
// bit-exact. Chroma of the layer is filtered [1 2 1]/4 onto the co-sited
// 4:2:2 chroma positions (even luma columns).
//
// Buffer layout = FFmpeg yuv422p10le / GStreamer I422_10LE, one u16 per
// sample packed two per u32 word (low half = left sample): Y plane, then Cb
// plane, then Cr plane, no row padding.

struct Cam {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    pos: vec4<f32>,
    intr: vec4<f32>, // focal_px, cx, cy, k1
    size: vec4<f32>, // width, height, frame index, unused
};

struct Line {
    x: f32,
    half_w: f32,
    y0: f32,
    y1: f32,
    color: vec4<f32>, // straight (not premultiplied) R'G'B' + opacity
};

@group(0) @binding(0) var<uniform> cam: Cam;
// Render pipelines only.
@group(0) @binding(1) var<storage, read> lines: array<Line>;
// Compute pipelines only.
@group(0) @binding(2) var gfx: texture_2d<f32>;
@group(0) @binding(3) var<storage, read> src: array<u32>;
@group(0) @binding(4) var<storage, read_write> dst: array<u32>;
@group(0) @binding(5) var<storage, read_write> model_in: array<f32>;

const YARD: f32 = 0.9144;
const FIELD_W: f32 = 48.768;
const MODEL_W: u32 = 512u;
const MODEL_H: u32 = 288u;

// Pinhole + k1 radial distortion, applied per vertex. Returns clip space with
// w = camera depth so attributes interpolate perspective-correctly.
fn project(p: vec3<f32>) -> vec4<f32> {
    let d = p - cam.pos.xyz;
    let pc = vec3<f32>(dot(cam.r0.xyz, d), dot(cam.r1.xyz, d), dot(cam.r2.xyz, d));
    let z = max(pc.z, 0.05);
    let n = pc.xy / z;
    let r2 = min(dot(n, n), 4.0);
    let px = n * (1.0 + cam.intr.w * r2) * cam.intr.x + cam.intr.yz;
    let ndc = vec2<f32>(px.x / cam.size.x * 2.0 - 1.0, 1.0 - px.y / cam.size.y * 2.0);
    return vec4<f32>(ndc * z, 0.5 * z, z);
}

fn hash_u(v: u32) -> u32 {
    var x = v;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

fn hash01(a: u32, b: u32, c: u32) -> f32 {
    return f32(hash_u(a ^ hash_u(b ^ hash_u(c))) & 0xffffffu) / 16777216.0;
}

// Box coverage of a band |d| < half_w for a pixel whose footprint is fw.
fn cov(d: f32, half_w: f32, fw: f32) -> f32 {
    return clamp((half_w - abs(d)) / max(fw, 1e-5) + 0.5, 0.0, 1.0);
}

struct FieldOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) field: vec2<f32>,
};

@vertex
fn vs_field(@location(0) p: vec2<f32>) -> FieldOut {
    var o: FieldOut;
    o.pos = project(vec3<f32>(p, 0.0));
    o.field = p;
    return o;
}

// Synthetic "camera feed": turf with mowing stripes and texture, end zones,
// yard lines every 5 yards, sidelines, goal lines and hash marks, plus a
// little per-pixel temporal grain. Opaque.
@fragment
fn fs_field(v: FieldOut) -> @location(0) vec4<f32> {
    let x = v.field.x;
    let y = v.field.y;
    let fwx = fwidth(x);
    let fwy = fwidth(y);
    let in_w = select(0.0, 1.0, y >= 0.0 && y <= FIELD_W);
    let in_l = select(0.0, 1.0, x >= -10.0 * YARD && x <= 110.0 * YARD);
    let stripe = i32(floor(x / (5.0 * YARD)));
    let turf = select(vec3<f32>(0.17, 0.45, 0.15), vec3<f32>(0.145, 0.40, 0.13), (stripe & 1) == 1);
    let endzone = select(0.0, 1.0, x < 0.0 || x > 100.0 * YARD);
    var c = mix(turf, vec3<f32>(0.10, 0.22, 0.42), endzone);
    c = mix(vec3<f32>(0.12, 0.33, 0.11), c, in_w * in_l);
    let cell = vec2<i32>(floor(v.field * 25.0));
    c = c * (1.0 + 0.12 * (hash01(u32(cell.x + 100000), u32(cell.y + 100000), 7u) - 0.5));

    // Yard lines (every 5 yd, 0..100), 4 in wide; goal lines 8 in.
    let k = clamp(round(x / (5.0 * YARD)), 0.0, 20.0);
    let is_goal = k == 0.0 || k == 20.0;
    let yl_half = select(0.0508, 0.1016, is_goal);
    var paint = cov(x - k * 5.0 * YARD, yl_half, fwx) * in_w;
    // Sidelines and end lines, 6 in.
    paint = max(paint, cov(y, 0.0762, fwy) * in_l);
    paint = max(paint, cov(y - FIELD_W, 0.0762, fwy) * in_l);
    paint = max(paint, cov(x + 10.0 * YARD, 0.0762, fwx) * in_w);
    paint = max(paint, cov(x - 110.0 * YARD, 0.0762, fwx) * in_w);
    // Hash marks every yard, 60 ft from each sideline, 24 in long, 4 in wide.
    let ky = clamp(round(x / YARD), 1.0, 99.0);
    let hx = cov(x - ky * YARD, 0.0508, fwx);
    let h1 = cov(y - 18.288, 0.3048, fwy);
    let h2 = cov(y - (FIELD_W - 18.288), 0.3048, fwy);
    paint = max(paint, hx * max(h1, h2));
    c = mix(c, vec3<f32>(0.92, 0.92, 0.90), paint);

    let g = hash01(u32(v.pos.x), u32(v.pos.y), u32(cam.size.z)) - 0.5;
    c = c + vec3<f32>(0.010 * g);
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

struct LineOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) field: vec2<f32>,
    @location(1) @interpolate(flat) id: u32,
};

// The graphic: a ground-plane quad per line, tessellated along its length so
// lens distortion bends it like the painted lines. p.x in {-1, 1} across,
// p.y in [0, 1] along.
@vertex
fn vs_line(@location(0) p: vec2<f32>, @builtin(instance_index) id: u32) -> LineOut {
    let l = lines[id];
    let margin = l.half_w + 0.25;
    let f = vec2<f32>(l.x + p.x * margin, mix(l.y0 - 0.25, l.y1 + 0.25, p.y));
    var o: LineOut;
    o.pos = project(vec3<f32>(f, 0.0));
    o.field = f;
    o.id = id;
    return o;
}

@fragment
fn fs_line(v: LineOut) -> @location(0) vec4<f32> {
    let l = lines[v.id];
    let fw = fwidth(v.field.x);
    let fy = fwidth(v.field.y);
    let across = cov(v.field.x - l.x, l.half_w, fw);
    let along = clamp(min(v.field.y - l.y0, l.y1 - v.field.y) / max(fy, 1e-5) + 0.5, 0.0, 1.0);
    let a = across * along * l.color.a;
    return vec4<f32>(l.color.rgb * a, a);
}

// ---- compute: key the graphics layer over the video, in Y'CbCr ----------

const KR: f32 = 0.2126;
const KG: f32 = 0.7152;
const KB: f32 = 0.0722;

// Premultiplied R'G'B'A -> premultiplied normalised (Y', Cb, Cr, A).
fn ycc(g: vec4<f32>) -> vec4<f32> {
    let y = KR * g.r + KG * g.g + KB * g.b;
    return vec4<f32>(y, (g.b - y) / 1.8556, (g.r - y) / 1.5748, g.a);
}

fn gfx_at(x: i32, y: i32) -> vec4<f32> {
    let xc = clamp(x, 0, i32(cam.size.x) - 1);
    return ycc(textureLoad(gfx, vec2<i32>(xc, y), 0));
}

fn key_y(code: u32, g: vec4<f32>) -> u32 {
    if (g.w <= 0.0) {
        return code;
    }
    let v = (f32(code) - 64.0) / 876.0 * (1.0 - g.w) + g.x;
    return u32(clamp(round(v * 876.0 + 64.0), 4.0, 1019.0));
}

fn key_c(code: u32, gc: f32, a: f32) -> u32 {
    if (a <= 0.0) {
        return code;
    }
    let v = (f32(code) - 512.0) / 896.0 * (1.0 - a) + gc;
    return u32(clamp(round(v * 896.0 + 512.0), 4.0, 1019.0));
}

// One invocation = 4 luma samples (2 words) + 2 Cb + 2 Cr (1 word each).
@compute @workgroup_size(16, 16)
fn cs_composite(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(cam.size.x);
    let h = u32(cam.size.y);
    let q = id.x;
    let y = id.y;
    if (q >= w / 4u || y >= h) {
        return;
    }
    let x0 = i32(q * 4u);
    let yi = i32(y);
    let gm = gfx_at(x0 - 1, yi);
    let g0 = gfx_at(x0, yi);
    let g1 = gfx_at(x0 + 1, yi);
    let g2 = gfx_at(x0 + 2, yi);
    let g3 = gfx_at(x0 + 3, yi);

    let yw = y * (w / 2u) + q * 2u;
    let s0 = src[yw];
    let s1 = src[yw + 1u];
    dst[yw] = key_y(s0 & 0xffffu, g0) | (key_y(s0 >> 16u, g1) << 16u);
    dst[yw + 1u] = key_y(s1 & 0xffffu, g2) | (key_y(s1 >> 16u, g3) << 16u);

    let c0 = (gm + 2.0 * g0 + g1) * 0.25;
    let c1 = (g1 + 2.0 * g2 + g3) * 0.25;
    let yplane = w * h / 2u;
    let cplane = w * h / 4u;
    let cw = y * (w / 4u) + q;
    let cb = src[yplane + cw];
    let cr = src[yplane + cplane + cw];
    dst[yplane + cw] = key_c(cb & 0xffffu, c0.y, c0.w) | (key_c(cb >> 16u, c1.y, c1.w) << 16u);
    dst[yplane + cplane + cw] = key_c(cr & 0xffffu, c0.z, c0.w) | (key_c(cr >> 16u, c1.z, c1.w) << 16u);
}

fn sample16(i: u32) -> f32 {
    let word = src[i / 2u];
    return f32(select(word & 0xffffu, word >> 16u, (i & 1u) == 1u));
}

// Model input: the clean feed (not the composite), nearest-neighbour down to
// 512x288, BT.709 limited Y'CbCr -> R'G'B' in 0..1, NCHW float32.
@compute @workgroup_size(16, 16)
fn cs_model_in(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= MODEL_W || id.y >= MODEL_H) {
        return;
    }
    let w = u32(cam.size.x);
    let h = u32(cam.size.y);
    let sx = min(u32((f32(id.x) + 0.5) * f32(w) / f32(MODEL_W)), w - 1u);
    let sy = min(u32((f32(id.y) + 0.5) * f32(h) / f32(MODEL_H)), h - 1u);
    let yv = (sample16(sy * w + sx) - 64.0) / 876.0;
    let ci = sy * (w / 2u) + sx / 2u;
    let cb = (sample16(w * h + ci) - 512.0) / 896.0;
    let cr = (sample16(w * h + w * h / 2u + ci) - 512.0) / 896.0;
    let r = yv + 1.5748 * cr;
    let g = yv - 0.18732 * cb - 0.46812 * cr;
    let b = yv + 1.8556 * cb;
    let o = id.y * MODEL_W + id.x;
    let plane = MODEL_W * MODEL_H;
    model_in[o] = clamp(r, 0.0, 1.0);
    model_in[plane + o] = clamp(g, 0.0, 1.0);
    model_in[2u * plane + o] = clamp(b, 0.0, 1.0);
}
