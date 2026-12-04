// Field-graphic drawing on the GPU (docs/SPEC.md §4.8, §11.2; card M1-06).
//
// There is one projection on the GPU, `project_rel`, used by every vertex
// stage and by the agreement compute pass that T-CONV measures against the
// `f64` reference in `notele-core`. Its inputs are a field-frame vector from
// the projection centre to the point (made camera-relative on the CPU in
// `f64`, then rounded to `f32`) and the frame's rotation and lens values.
//
// A graphic is drawn in three passes (see draw.rs):
//   1. fill:  its draped, clipped outline as a triangle fan into the stencil
//             buffer with "invert", so the stencil is non-zero exactly at the
//             pixel centres inside the outline (even-odd rule).
//   2. edges: one quad per outline segment, wide enough to hold the edge
//             ramp; each writes its pixel-space distance to the segment, and
//             a min blend keeps the distance to the nearest segment.
//   3. cover: one quad over the graphic's footprint. Coverage is the
//             analytic ramp `clamp(0.5 + signed distance / edge_px, 0, 1)`,
//             signed by the stencil; the result is blended premultiplied
//             over the layer.
//
// Image convention (SPEC §4.4): origin at the top-left corner of the raster,
// pixel (i, j) has its centre at (i + 0.5, j + 0.5). That is also wgpu's
// framebuffer convention, so `@builtin(position).xy` in a fragment stage is
// the image position of the pixel centre.

struct Frame {
    // Field-to-camera rotation, rows (w unused).
    rot0: vec4<f32>,
    rot1: vec4<f32>,
    rot2: vec4<f32>,
    // focal length px, principal point u, principal point v, unused.
    lens: vec4<f32>,
    // k1, k2, unused, unused (SPEC §4.6).
    radial: vec4<f32>,
    // raster width px, raster height px, unused, unused.
    raster: vec4<f32>,
};

struct Paint {
    // Straight (not premultiplied) R'G'B' and the alpha gain
    // (opacity x caller's gain).
    colour: vec4<f32>,
    // edge ramp width px, edge quad half width px, texture-through tau,
    // 1 when the graphic is under the foreground (matted), 0 over all.
    edge: vec4<f32>,
    // cover quad: min u, min v, max u, max v, px.
    bounds: vec4<f32>,
};

// Field-frame vector from the projection centre to a point -> distorted
// image position, px (SPEC §4.5, §4.6): X_C = R d; n = X_C.xy / X_C.z;
// s = 1 + k1 r^2 + k2 r^4; p = c + f s n. The CPU only uploads points it has
// clipped to the lens's valid region in front of the camera.
fn project_rel(f: Frame, d: vec3<f32>) -> vec2<f32> {
    let x = dot(f.rot0.xyz, d);
    let y = dot(f.rot1.xyz, d);
    let z = dot(f.rot2.xyz, d);
    let nx = x / z;
    let ny = y / z;
    let r2 = nx * nx + ny * ny;
    let s = 1.0 + r2 * (f.radial.x + f.radial.y * r2);
    return vec2<f32>(f.lens.y + f.lens.x * (s * nx), f.lens.z + f.lens.x * (s * ny));
}

fn image_to_clip(f: Frame, p: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(p.x * (2.0 / f.raster.x) - 1.0, 1.0 - p.y * (2.0 / f.raster.y), 0.0, 1.0);
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> paint: Paint;
@group(1) @binding(0) var edge_distance: texture_2d<f32>;

// ---- pass 1: fill (stencil only) ----

@vertex
fn vs_fill(@location(0) d: vec3<f32>) -> @builtin(position) vec4<f32> {
    return image_to_clip(frame, project_rel(frame, d));
}

// ---- pass 2: edge distance ----

struct EdgeOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) a: vec2<f32>,
    @location(1) @interpolate(flat) b: vec2<f32>,
};

@vertex
fn vs_edge(
    @builtin(vertex_index) vi: u32,
    @location(0) da: vec3<f32>,
    @location(1) db: vec3<f32>,
) -> EdgeOut {
    let a = project_rel(frame, da);
    let b = project_rel(frame, db);
    let ab = b - a;
    let len = length(ab);
    var t = vec2<f32>(1.0, 0.0);
    if (len > 1e-6) {
        t = ab / len;
    }
    let n = vec2<f32>(-t.y, t.x);
    let w = paint.edge.y;
    // Corners 0 = (a, -n), 1 = (b, -n), 2 = (a, +n), 3 = (b, +n); two
    // triangles 0 1 2 and 2 1 3. The quad reaches `w` past both ends, so it
    // holds every pixel within `w` of the segment.
    var corner = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    let c = corner[vi % 6u];
    var p = a - t * w;
    if ((c & 1u) == 1u) {
        p = b + t * w;
    }
    var side = -1.0;
    if (c >= 2u) {
        side = 1.0;
    }
    p = p + n * (w * side);
    var out: EdgeOut;
    out.pos = image_to_clip(frame, p);
    out.a = a;
    out.b = b;
    return out;
}

@fragment
fn fs_edge(in: EdgeOut) -> @location(0) vec4<f32> {
    let p = in.pos.xy;
    let ab = in.b - in.a;
    let l2 = dot(ab, ab);
    var h = 0.0;
    if (l2 > 0.0) {
        h = clamp(dot(p - in.a, ab) / l2, 0.0, 1.0);
    }
    let d = length(p - (in.a + ab * h));
    return vec4<f32>(d, 0.0, 0.0, 1.0);
}

// ---- pass 3: cover ----

@vertex
fn vs_cover(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let b = paint.bounds;
    var corner = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let k = corner[vi % 6u];
    let p = vec2<f32>(mix(b.x, b.z, k.x), mix(b.y, b.w, k.y));
    return image_to_clip(frame, p);
}

fn coverage(p: vec2<f32>, inside: bool) -> f32 {
    let d = textureLoad(edge_distance, vec2<i32>(floor(p)), 0).x;
    let e = paint.edge.x;
    if (e <= 0.0) {
        return select(0.0, 1.0, inside);
    }
    let sd = select(-d, d, inside);
    return clamp(0.5 + sd / e, 0.0, 1.0);
}

// Two targets: the premultiplied layer and, for M2-05's compositor, the
// premultiplied texture-through weight `tau x alpha` (red) and the
// premultiplied under-foreground share `under x alpha` (green), both
// blended "over" so stacked graphics give alpha-weighted means. The second
// target repeats alpha in `.a` so its "over" blend uses the same source
// alpha as the first (a narrower output would blend with an implicit alpha
// of 1).
struct CoverOut {
    @location(0) layer: vec4<f32>,
    @location(1) aux: vec4<f32>,
};

fn shade(a: f32) -> CoverOut {
    let alpha = a * paint.colour.a;
    var out: CoverOut;
    out.layer = vec4<f32>(paint.colour.rgb * alpha, alpha);
    out.aux = vec4<f32>(paint.edge.z * alpha, paint.edge.w * alpha, 0.0, alpha);
    return out;
}

@fragment
fn fs_cover_inside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade(coverage(pos.xy, true));
}

@fragment
fn fs_cover_outside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade(coverage(pos.xy, false));
}

// ---- T-CONV GPU part: the same projection over a batch of points ----

@group(0) @binding(10) var<storage, read> agree_frames: array<Frame>;
// xyz = field-frame vector from the projection centre; w = frame index.
@group(0) @binding(11) var<storage, read> agree_in: array<vec4<f32>>;
@group(0) @binding(12) var<storage, read_write> agree_out: array<vec2<f32>>;

@compute @workgroup_size(64)
fn cs_project(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&agree_in)) {
        return;
    }
    let v = agree_in[i];
    agree_out[i] = project_rel(agree_frames[u32(v.w)], v.xyz);
}
