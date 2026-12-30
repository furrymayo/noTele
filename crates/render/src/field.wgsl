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
    // Projection centre in the field frame, m (xyz), and the surface's
    // closed form `z = -k y^2` (w = k per m; 0 for a flat field) for the
    // per-pixel unprojection of image fills (SPEC §11.2; card M2-12).
    centre: vec4<f32>,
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
    // Image fill (SPEC §9.1, §11.2): anchor origin x, y (m), cos and sin of
    // the anchor heading.
    anchor: vec4<f32>,
    // Image fill: the local rectangle x_min, x_max, y_min, y_max (m).
    rect: vec4<f32>,
    // Image fill: width and height in texels, 1 when this item has an
    // image fill (0: flat colour), unused.
    image: vec4<f32>,
    // An item on a surface plane (SPEC §11.2; card MB-01): the plane's
    // base point minus the projection centre, m (xyz, made camera-relative
    // on the CPU in f64), w = 1 on a plane, 0 on the ground (then the rows
    // below are unused: ground items are drawn by the ground cover passes,
    // which never read them).
    plane_o: vec4<f32>,
    // e_u (along the base; w: the side tolerance, m, review S2), e_v (up
    // the face; w: the range cap, m, review R2-S1) and the visible normal
    // n (w unused).
    plane_u: vec4<f32>,
    plane_v: vec4<f32>,
    plane_n: vec4<f32>,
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
// The item's image (premultiplied R'G'B'A, mipmapped) and its sampler; a
// 1 x 1 transparent texture for items without an image fill.
@group(2) @binding(0) var image_tex: texture_2d<f32>;
@group(2) @binding(1) var image_samp: sampler;

// ---- image fill: the surface point under a pixel (SPEC §4.7, §11.2) ----

// Distorted image position -> undistorted normalised coordinates: Newton on
// the radial model's g(r) = r (1 + k1 r^2 + k2 r^4) = r_d, from r = r_d.
// The CPU clips graphics to the lens's valid region, where g is monotonic,
// so the iteration converges there; elsewhere the result is masked off by
// the stencil and the rectangle test.
fn undistort_normalised(f: Frame, p: vec2<f32>) -> vec2<f32> {
    let d = (p - f.lens.yz) / f.lens.x;
    let rd = length(d);
    var r = rd;
    for (var i = 0; i < 8; i++) {
        let r2 = r * r;
        let g = r * (1.0 + r2 * (f.radial.x + f.radial.y * r2)) - rd;
        let dg = 1.0 + r2 * (3.0 * f.radial.x + 5.0 * f.radial.y * r2);
        if (dg > 1e-6) {
            r = r - g / dg;
        }
    }
    var scale = 1.0;
    if (rd > 0.0) {
        scale = r / rd;
    }
    return d * scale;
}

// Where the ray through the pixel centre `p` meets `z = -k y^2` (field
// frame), as the anchor-local point and a hit flag (z). The ray is
// C + t D with D = R^T (n, 1); the surface equation is a quadratic in t
// (linear for k = 0); the nearer positive root is the hit.
fn local_under_pixel(f: Frame, p: vec2<f32>) -> vec3<f32> {
    let n = undistort_normalised(f, p);
    let d = f.rot0.xyz * n.x + f.rot1.xyz * n.y + f.rot2.xyz;
    let c = f.centre.xyz;
    let k = f.centre.w;
    let qa = k * d.y * d.y;
    let qb = 2.0 * k * c.y * d.y + d.z;
    let qc = k * c.y * c.y + c.z;
    var t = -1.0;
    if (abs(qa) < 1e-12) {
        if (abs(qb) > 1e-12) {
            t = -qc / qb;
        }
    } else {
        let disc = qb * qb - 4.0 * qa * qc;
        if (disc >= 0.0) {
            let sq = sqrt(disc);
            let t1 = (-qb - sq) / (2.0 * qa);
            let t2 = (-qb + sq) / (2.0 * qa);
            let lo = min(t1, t2);
            let hi = max(t1, t2);
            t = select(hi, lo, lo > 0.0);
        }
    }
    let hit = t > 0.0;
    let tt = max(t, 0.0);
    let hx = c.x + tt * d.x - paint.anchor.x;
    let hy = c.y + tt * d.y - paint.anchor.y;
    let ch = paint.anchor.z;
    let sh = paint.anchor.w;
    return vec3<f32>(ch * hx + sh * hy, -sh * hx + ch * hy, select(0.0, 1.0, hit));
}

// f32 unit roundoff, 2^-24.
const F32_U: f32 = 5.9604645e-8;

// The one plane-hit predicate (SPEC §11.2; card MB-01, review R2-B1/R2-S1):
// where the ray through the pixel centre `p` meets the item's surface
// plane, as the anchor-local point and a hit flag (z). Flat colour and
// image fills on a plane, inside the polygon and in its edge ramp, are
// painted only where this flag is 1 (`shade`); the edge-distance pass
// writes distances only, never colour. With D = R^T (n, 1) and
// o = (plane base point - C), the plane n . (C + t D - base) = 0 gives
// t = (n . o) / (n . D). A pixel is a hit only when, allowing for every
// f32 rounding in this function, the core's `SurfacePlane::intersect`
// (f64, unit ray) is certain to hit too:
//   - the camera is above the face by more than the core's side tolerance
//     (n . o < -tol, tol = plane_u.w, uploaded as the core's side epsilon
//     plus 8 u |o| for the f32 rounding of o, n and this dot product);
//   - the ray points into the face by more than its f32 error:
//     n . D < -e_dn. D's error comes from the principal point and focal
//     length rounded to f32 (u (|c_u| + |c_v|) / f per normalised
//     coordinate), the subtraction and division forming the normalised
//     coordinates and the radial Newton steps (a few u (|x| + |y|) times
//     k = (1 + |k1| r^2 + |k2| r^4) / g'(r), with g' >= MIN_RADIAL_SLOPE
//     = 0.1 inside the lens's valid region, which the CPU clips to, and
//     the iteration converged there), the rotation rows rounded to f32
//     and the three-term sum (4 u (1 + |x| + |y|) per component), and the
//     normal rounded to f32 plus the dot product (4 u |D|). The sum is
//     below 30 u (1 + |x| + |y|) k + 2 u (|c_u| + |c_v|) / f; e_dn takes
//     64 and 8, a factor of at least 2 over it;
//   - the hit is within the range cap (plane_v.w = the core's
//     MAX_RAY_RANGE_M, 5 km; a range policy, the same as for ground hits):
//     the core's distance h |D*| / |n . D*| is at most
//     (-n . o + tol) (|D| + e_dn) / (-n . D - e_dn), so the test is
//     (-n . o + tol) (|D| + e_dn) (1 + 16 u) <= range (-n . D - e_dn),
//     multiplied out, no division before it holds.
// Every input is finite (the CPU draws a plane item only when the camera
// centre faces the plane, which a non-finite centre never does), the
// test divides nothing, and t is formed only after it, from n . D < 0; so
// no infinity or NaN reaches the decision. A refused pixel is left
// unpainted: a missing pixel at a grazing or distant ray, never a wrong one.
fn plane_local_under_pixel(f: Frame, p: vec2<f32>) -> vec3<f32> {
    let n = undistort_normalised(f, p);
    let d = f.rot0.xyz * n.x + f.rot1.xyz * n.y + f.rot2.xyz;
    let o = paint.plane_o.xyz;
    let nn = paint.plane_n.xyz;
    let dn = dot(d, nn);
    let on = dot(o, nn);
    let tol = paint.plane_u.w;
    let r2 = n.x * n.x + n.y * n.y;
    let slope = 1.0 + r2 * (3.0 * f.radial.x + 5.0 * f.radial.y * r2);
    let k = (1.0 + abs(f.radial.x) * r2 + abs(f.radial.y) * r2 * r2) / max(slope, 0.1);
    let centre_px = (abs(f.lens.y) + abs(f.lens.z)) / f.lens.x;
    let e_dn = F32_U * (64.0 * (1.0 + abs(n.x) + abs(n.y)) * k + 8.0 * centre_px);
    let inward = -dn - e_dn;
    let reach = (tol - on) * (length(d) + e_dn) * (1.0 + 16.0 * F32_U);
    let hit = on < -tol && inward > 0.0 && reach <= paint.plane_v.w * inward;
    var t = 0.0;
    if (hit) {
        t = on / dn;
    }
    let q = t * d - o;
    let hx = dot(q, paint.plane_u.xyz) - paint.anchor.x;
    let hy = dot(q, paint.plane_v.xyz) - paint.anchor.y;
    let ch = paint.anchor.z;
    let sh = paint.anchor.w;
    return vec3<f32>(ch * hx + sh * hy, -sh * hx + ch * hy, select(0.0, 1.0, hit));
}

// Texel coordinates of the image under pixel `p` (SPEC §9.1: column u
// along local +x, row v toward local -y), z = 1 when inside the rectangle
// on a surface hit.
fn texel_under_pixel(p: vec2<f32>) -> vec3<f32> {
    let l = local_under_pixel(frame, p);
    let r = paint.rect;
    let s = (l.x - r.x) / (r.y - r.x);
    let t = (r.w - l.y) / (r.w - r.z);
    let inside = l.z > 0.5 && s >= 0.0 && s <= 1.0 && t >= 0.0 && t <= 1.0;
    return vec3<f32>(s * paint.image.x, t * paint.image.y, select(0.0, 1.0, inside));
}

// `texel_under_pixel` on a surface plane, from the plane hit `l` of
// `plane_local_under_pixel` (the same rectangle rule; a separate function
// so the ground path compiles exactly as before card MB-01).
fn plane_texel_of_hit(l: vec3<f32>) -> vec3<f32> {
    let r = paint.rect;
    let s = (l.x - r.x) / (r.y - r.x);
    let t = (r.w - l.y) / (r.w - r.z);
    let inside = l.z > 0.5 && s >= 0.0 && s <= 1.0 && t >= 0.0 && t <= 1.0;
    return vec3<f32>(s * paint.image.x, t * paint.image.y, select(0.0, 1.0, inside));
}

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

// `a` is the polygon coverage; `pos` the pixel centre. A flat colour is
// `paint.colour`; an image fill (SPEC §11.2) is the image's premultiplied
// sample under the pixel (trilinear, anisotropic; the texel footprint from
// the screen-space derivatives of the texel coordinates), transparent
// outside the fill rectangle, and the style colour is ignored. The sample
// is taken unconditionally (uniform control flow for the derivatives).
fn shade(pos: vec2<f32>, a: f32) -> CoverOut {
    let tex = texel_under_pixel(pos);
    let uv = tex.xy / paint.image.xy;
    let s = textureSample(image_tex, image_samp, uv);
    let use_image = paint.image.z > 0.5;
    let gain = a * paint.colour.a;
    let flat = vec4<f32>(paint.colour.rgb, 1.0);
    let img = s * tex.z;
    let fill = select(flat, img, use_image);
    let alpha = fill.a * gain;
    var out: CoverOut;
    out.layer = vec4<f32>(fill.rgb * gain, alpha);
    out.aux = vec4<f32>(paint.edge.z * alpha, paint.edge.w * alpha, 0.0, alpha);
    return out;
}

@fragment
fn fs_cover_inside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade(pos.xy, coverage(pos.xy, true));
}

@fragment
fn fs_cover_outside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade(pos.xy, coverage(pos.xy, false));
}

// `shade` for an item on a surface plane (SPEC §11.2; card MB-01; reviews
// B2, R2-B1, R2-S1), its own entry points so the ground ones compile
// exactly as before the plane work. The pixel's plane hit is taken once,
// from the shared predicate `plane_local_under_pixel`, and gates both
// fills: a flat colour is painted only where the hit flag is 1, an image
// fill only inside its rectangle on a hit. That holds inside the polygon
// and in its edge ramp alike (both cover passes come here).
fn shade_plane(pos: vec2<f32>, a: f32) -> CoverOut {
    let hit = plane_local_under_pixel(frame, pos);
    let tex = plane_texel_of_hit(hit);
    let uv = tex.xy / paint.image.xy;
    let s = textureSample(image_tex, image_samp, uv);
    let use_image = paint.image.z > 0.5;
    let gain = a * paint.colour.a;
    let flat = vec4<f32>(paint.colour.rgb, 1.0) * hit.z;
    let img = s * tex.z;
    let fill = select(flat, img, use_image);
    let alpha = fill.a * gain;
    var out: CoverOut;
    out.layer = vec4<f32>(fill.rgb * gain, alpha);
    out.aux = vec4<f32>(paint.edge.z * alpha, paint.edge.w * alpha, 0.0, alpha);
    return out;
}

@fragment
fn fs_cover_plane_inside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade_plane(pos.xy, coverage(pos.xy, true));
}

@fragment
fn fs_cover_plane_outside(@builtin(position) pos: vec4<f32>) -> CoverOut {
    return shade_plane(pos.xy, coverage(pos.xy, false));
}

// T-LOGO (a) debug target: the texel coordinates the GPU samples at each
// pixel centre inside the polygon (x, y), 1 when inside the fill rectangle
// (z), the polygon coverage (w). Written unblended to an `Rgba32Float`
// target so the comparison with the `f64` reference is not limited by the
// layer's half floats.
@fragment
fn fs_cover_texel(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let tex = texel_under_pixel(pos.xy);
    return vec4<f32>(tex.x, tex.y, tex.z, coverage(pos.xy, true));
}

@fragment
fn fs_cover_plane_texel(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let tex = plane_texel_of_hit(plane_local_under_pixel(frame, pos.xy));
    return vec4<f32>(tex.x, tex.y, tex.z, coverage(pos.xy, true));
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
