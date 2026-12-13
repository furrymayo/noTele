//! Counter-based hashing for the synthetic generator (card M1-04, D1).
//!
//! Every random value the generator uses is a pure function of its
//! coordinates `(seed, stream, a, b, c, ...)`, never a draw from a shared
//! sequential stream, so the result does not depend on thread count or on
//! the order pixels are visited. The mixer is the SplitMix64 finaliser
//! (Steele, Lea and Flood 2014), the same one `notele_core::conformance`
//! uses; FNV-1a 64 hashes frame bytes for the ground truth.

/// The SplitMix64 increment (the golden ratio in 64 bits).
pub const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// The SplitMix64 output finaliser: a bijection on `u64` with good
/// avalanche.
#[inline]
pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Named sub-streams, so two uses of the hash with the same integer
/// coordinates never collide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Stream {
    /// Value noise of the turf's low-frequency variation.
    TurfVariation = 1,
    /// Value noise of the fine grass texture, one stream per octave (added
    /// to this base).
    TurfTexture = 2,
    /// Surround (apron) texture.
    Surround = 16,
    /// Stratified-sample jitter for the occluder supersampling.
    Jitter = 17,
    /// Gaussian code noise, Y' plane.
    NoiseY = 18,
    /// Gaussian code noise, Cb plane.
    NoiseCb = 19,
    /// Gaussian code noise, Cr plane.
    NoiseCr = 20,
    /// Crowd texture cells on the surround (card M1-05).
    Crowd = 21,
    /// Hardwood: per-strip board phase and tone (card M2-11).
    HardwoodStrip = 22,
    /// Hardwood: per-board tone.
    HardwoodBoard = 23,
    /// Hardwood: grain value noise, one stream per octave (added to this
    /// base; two octaves).
    HardwoodGrain = 24,
    /// Hardwood: low-frequency finish wear.
    HardwoodWear = 26,
    /// Stratified-sample jitter for the reflection supersampling.
    ReflectJitter = 27,
    /// Gaussian offset that blurs a reflected player.
    ReflectBlur = 28,
}

/// The hash of integer coordinates under a seed and stream.
#[inline]
pub fn hash(seed: u64, stream: u64, coords: &[i64]) -> u64 {
    let mut z = mix(seed ^ GOLDEN.wrapping_mul(stream.wrapping_add(1)));
    for &c in coords {
        // Two's-complement reinterpretation keeps negative coordinates
        // distinct from positive ones.
        z = mix(z.wrapping_add(GOLDEN) ^ (c as u64));
    }
    z
}

/// Uniform in `[0, 1)` with 53 random bits.
#[inline]
pub fn unit(h: u64) -> f64 {
    (h >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

/// A standard normal deviate by the Box-Muller transform from two hashes
/// (the first is pushed into `(0, 1]` so the logarithm is finite).
#[inline]
pub fn gaussian(h1: u64, h2: u64) -> f64 {
    let u1 = 1.0 - unit(h1);
    let u2 = unit(h2);
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// FNV-1a, 64-bit, over `bytes`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a64_continue(0xCBF2_9CE4_8422_2325, bytes)
}

/// Continues an FNV-1a 64 hash from `state` over more bytes.
pub fn fnv1a64_continue(mut state: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        state ^= u64::from(b);
        state = state.wrapping_mul(0x0000_0100_0000_01B3);
    }
    state
}

/// Smooth value noise on a 2D lattice of unit cells: corner values from the
/// hash, blended with a smoothstep. Returns a value in `[-0.5, 0.5]`.
pub fn value_noise(seed: u64, stream: u64, x: f64, y: f64) -> f64 {
    let fx = x.floor();
    let fy = y.floor();
    let (ix, iy) = (fx as i64, fy as i64);
    let tx = x - fx;
    let ty = y - fy;
    let sx = tx * tx * (3.0 - 2.0 * tx);
    let sy = ty * ty * (3.0 - 2.0 * ty);
    let c = |dx: i64, dy: i64| unit(hash(seed, stream, &[ix + dx, iy + dy]));
    let a = c(0, 0) + sx * (c(1, 0) - c(0, 0));
    let b = c(0, 1) + sx * (c(1, 1) - c(0, 1));
    a + sy * (b - a) - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_a_pure_function_and_separates_streams() {
        assert_eq!(hash(1, 2, &[3, 4]), hash(1, 2, &[3, 4]));
        assert_ne!(hash(1, 2, &[3, 4]), hash(1, 3, &[3, 4]));
        assert_ne!(hash(1, 2, &[3, 4]), hash(2, 2, &[3, 4]));
        assert_ne!(hash(1, 2, &[3, 4]), hash(1, 2, &[4, 3]));
        assert_ne!(hash(1, 2, &[-1]), hash(1, 2, &[1]));
        for i in 0..1000 {
            let u = unit(hash(7, 0, &[i]));
            assert!((0.0..1.0).contains(&u));
        }
    }

    #[test]
    fn gaussian_has_unit_variance_roughly() {
        let n = 200_000;
        let (mut s, mut s2) = (0.0, 0.0);
        for i in 0..n {
            let g = gaussian(hash(3, 1, &[i, 0]), hash(3, 1, &[i, 1]));
            assert!(g.is_finite());
            s += g;
            s2 += g * g;
        }
        let mean = s / n as f64;
        let var = s2 / n as f64 - mean * mean;
        assert!(mean.abs() < 0.01, "{mean}");
        assert!((var - 1.0).abs() < 0.02, "{var}");
    }

    #[test]
    fn fnv1a64_matches_the_reference_vectors() {
        // Reference values of FNV-1a 64 (Fowler, Noll, Vo).
        assert_eq!(fnv1a64(b""), 0xCBF2_9CE4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xAF63_DC4C_8601_EC8C);
        assert_eq!(fnv1a64(b"foobar"), 0x85944171F73967E8);
        let whole = fnv1a64(b"foobar");
        let split = fnv1a64_continue(fnv1a64(b"foo"), b"bar");
        assert_eq!(whole, split);
    }

    #[test]
    fn value_noise_is_continuous_and_bounded() {
        let mut prev = value_noise(5, 1, 0.0, 0.0);
        for k in 1..2000 {
            let x = f64::from(k) * 0.01;
            let v = value_noise(5, 1, x, 0.37 * x);
            assert!((-0.5..=0.5).contains(&v));
            assert!((v - prev).abs() < 0.05, "jump at {x}: {prev} -> {v}");
            prev = v;
        }
    }
}
