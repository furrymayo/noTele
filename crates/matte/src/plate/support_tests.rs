use super::*;

/// Deterministic xorshift64*, test-only.
struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

fn grid(c: [f32; 3]) -> [f64; 3] {
    c.map(|v| (f64::from(v) * GRID).round() / GRID)
}

/// Independent of the hull construction: conv(V) contains P iff, in every
/// direction, max over V of the projection >= max over P. Integer directions
/// keep every projection exact (multiples of 1/16 below 2^20).
fn assert_contains(support: &PlateSupport, colours: &[[f32; 3]], rng: &mut Rng) {
    let points: Vec<[f64; 3]> = colours.iter().map(|c| grid(*c)).collect();
    for v in support.vertices() {
        assert!(points.contains(v), "vertex {v:?} is not an input colour");
    }
    let mut directions: Vec<[f64; 3]> = Vec::new();
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                if (dx, dy, dz) != (0, 0, 0) {
                    directions.push([dx as f64, dy as f64, dz as f64]);
                }
            }
        }
    }
    for _ in 0..3000 {
        directions.push(std::array::from_fn(|_| rng.range(-100.0, 100.0).round()));
    }
    let dot = |u: &[f64; 3], v: &[f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    for u in &directions {
        let hp = points
            .iter()
            .map(|p| dot(u, p))
            .fold(f64::NEG_INFINITY, f64::max);
        let hv = support
            .vertices()
            .iter()
            .map(|p| dot(u, p))
            .fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(hv, hp, "direction {u:?}");
    }
    for ch in 0..3 {
        let lo = points.iter().map(|p| p[ch]).fold(f64::INFINITY, f64::min);
        let hi = points
            .iter()
            .map(|p| p[ch])
            .fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(support.bounds()[ch], [lo, hi]);
    }
}

#[test]
fn hull_vertices_contain_every_colour_for_random_and_thin_clouds() {
    let mut rng = Rng(0x5eed_2026_1221_0017);
    for case in 0..24 {
        let n = [20, 200, 3000][case % 3];
        // Full clouds, thin slabs (one channel nearly constant) and a smooth
        // floor-like ramp with noise.
        let colours: Vec<[f32; 3]> = (0..n)
            .map(|_| {
                let t = rng.range(0.0, 1.0);
                match case % 4 {
                    0 => [
                        rng.range(64.0, 940.0) as f32,
                        rng.range(300.0, 700.0) as f32,
                        rng.range(300.0, 700.0) as f32,
                    ],
                    1 => [
                        rng.range(300.0, 700.0) as f32,
                        (480.0 + rng.range(-0.1, 0.1)) as f32,
                        rng.range(500.0, 540.0) as f32,
                    ],
                    2 => [
                        (400.0 + 300.0 * t + rng.range(-2.0, 2.0)) as f32,
                        (480.0 - 40.0 * t + rng.range(-1.0, 1.0)) as f32,
                        (520.0 + 30.0 * t + rng.range(-1.0, 1.0)) as f32,
                    ],
                    _ => {
                        let r = rng.range(0.0, 1.0).sqrt() * 60.0;
                        let a = rng.range(0.0, std::f64::consts::TAU);
                        [
                            (500.0 + r * a.cos()) as f32,
                            (512.0 + r * a.sin()) as f32,
                            (512.0 + rng.range(-30.0, 30.0)) as f32,
                        ]
                    }
                }
            })
            .collect();
        let support = PlateSupport::from_colours(colours.iter().copied())
            .unwrap_or_else(|| panic!("case {case}: no support"));
        assert!(support.colours() <= n);
        assert!(support.vertices().len() <= support.colours());
        assert_contains(&support, &colours, &mut rng);
        eprintln!(
            "case {case}: {} colours -> {} vertices",
            support.colours(),
            support.vertices().len()
        );
    }
}

#[test]
fn degenerate_supports_are_exact() {
    let mut rng = Rng(7);
    // One colour.
    let one = [[400.0, 480.0, 520.0]; 5];
    let s = PlateSupport::from_colours(one).unwrap();
    assert_eq!(s.vertices(), &[[400.0, 480.0, 520.0]]);
    // Collinear: only the two ends.
    let line: Vec<[f32; 3]> = (0..50)
        .map(|k| {
            let t = k as f32;
            [400.0 + 2.0 * t, 480.0 - t, 520.0 + 0.5 * t]
        })
        .collect();
    let s = PlateSupport::from_colours(line.iter().copied()).unwrap();
    assert_eq!(s.vertices().len(), 2);
    assert_contains(&s, &line, &mut rng);
    // Coplanar (uniform chroma, as on the synthetic sensor-patch fixtures):
    // a polygon of the extreme points.
    let plane: Vec<[f32; 3]> = (0..400)
        .map(|_| {
            [
                rng.range(380.0, 420.0) as f32,
                rng.range(470.0, 490.0) as f32,
                520.0,
            ]
        })
        .collect();
    let s = PlateSupport::from_colours(plane.iter().copied()).unwrap();
    assert!(s.vertices().len() >= 3, "{:?}", s.vertices());
    assert_contains(&s, &plane, &mut rng);
    // A tilted plane: Cr follows Y exactly.
    let tilted: Vec<[f32; 3]> = (0..400)
        .map(|_| {
            let y = rng.range(380.0, 420.0).round();
            let cb = rng.range(470.0, 490.0).round();
            [y as f32, cb as f32, (y + 100.0) as f32]
        })
        .collect();
    let s = PlateSupport::from_colours(tilted.iter().copied()).unwrap();
    assert_contains(&s, &tilted, &mut rng);
    // Two distinct colours.
    let pair = [[400.0, 480.0, 520.0], [940.0, 480.0, 520.0]];
    let s = PlateSupport::from_colours(pair).unwrap();
    assert_eq!(s.vertices().len(), 2);
}

#[test]
fn missing_or_unsupportable_colours_give_no_support() {
    assert!(PlateSupport::from_colours([]).is_none());
    assert!(PlateSupport::from_colours([[f32::NAN, 0.0, 0.0]]).is_none());
    assert!(PlateSupport::from_colours([[400.0, 480.0, 1.0e7]]).is_none());
}
