//! Hashing and periodic gradient noise of the weather (invariant 4: every lattice divides
//! 100 000 and the nodes are hashed modulo the period).

use nascio_core::WORLD_SIZE;
use nascio_core::torus::wrap_f64;
use std::f64::consts::FRAC_1_SQRT_2 as H;

/// SplitMix64 finaliser.
#[inline]
pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Hash of a key and a list of integers.
#[inline]
pub fn hash(key: u64, parts: &[u64]) -> u64 {
    let mut h = mix(key ^ 0x6a09_e667_f3bc_c909);
    for &p in parts {
        h = mix(h ^ p.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    }
    h
}

/// A uniform number in `[0, 1)` from a hash.
#[inline]
pub fn unit(h: u64) -> f64 {
    (h >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

/// 16 unit gradients, evenly spread: cos and sin of `k·π/8`, written out (no maths library;
/// `H` is `1/√2`).
const GRADIENTS: [(f64, f64); 16] = [
    (1.0, 0.0),
    (0.923_879_532_511_286_7, 0.382_683_432_365_089_8),
    (H, H),
    (0.382_683_432_365_089_8, 0.923_879_532_511_286_7),
    (0.0, 1.0),
    (-0.382_683_432_365_089_8, 0.923_879_532_511_286_7),
    (-H, H),
    (-0.923_879_532_511_286_7, 0.382_683_432_365_089_8),
    (-1.0, 0.0),
    (-0.923_879_532_511_286_7, -0.382_683_432_365_089_8),
    (-H, -H),
    (-0.382_683_432_365_089_8, -0.923_879_532_511_286_7),
    (0.0, -1.0),
    (0.382_683_432_365_089_8, -0.923_879_532_511_286_7),
    (H, -H),
    (0.923_879_532_511_286_7, -0.382_683_432_365_089_8),
];

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Gradient noise of lattice `lattice` m (divides 100 000), periodic on the torus, roughly in
/// `[−0.7, 0.7]`; `seed` selects an independent pattern.
pub fn gradient(key: u64, seed: u64, lattice: u32, x: f64, z: f64) -> f64 {
    let n = (WORLD_SIZE as u32 / lattice) as i64;
    let l = f64::from(lattice);
    let (fx, fz) = (wrap_f64(x) / l, wrap_f64(z) / l);
    let (ix, iz) = (fx.floor(), fz.floor());
    let (tx, tz) = (fx - ix, fz - iz);
    let (ix, iz) = (ix as i64, iz as i64);
    let corner = |dx: i64, dz: i64| {
        let i = (ix + dx).rem_euclid(n) as u64;
        let j = (iz + dz).rem_euclid(n) as u64;
        let g = GRADIENTS[(hash(key, &[seed, u64::from(lattice), i, j]) & 15) as usize];
        g.0 * (tx - dx as f64) + g.1 * (tz - dz as f64)
    };
    let (u, v) = (fade(tx), fade(tz));
    let a = corner(0, 0) + u * (corner(1, 0) - corner(0, 0));
    let b = corner(0, 1) + u * (corner(1, 1) - corner(0, 1));
    a + v * (b - a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradients_are_unit() {
        for g in GRADIENTS {
            assert!((g.0 * g.0 + g.1 * g.1 - 1.0).abs() < 1e-15);
        }
    }

    #[test]
    fn noise_wraps_on_the_torus() {
        for k in 0..200 {
            let z = f64::from(k) * 497.3;
            for lattice in [500, 1_000, 2_000] {
                let a = gradient(7, 3, lattice, 0.0, z);
                let b = gradient(7, 3, lattice, 100_000.0, z);
                assert_eq!(a, b);
                let c = gradient(7, 3, lattice, 99_999.99, z);
                assert!((a - c).abs() < 1e-3, "{a} {c}");
                let d = gradient(7, 3, lattice, z, -0.01);
                let e = gradient(7, 3, lattice, z, 0.0);
                assert!((d - e).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn unit_is_in_range() {
        for k in 0..1000u64 {
            let u = unit(mix(k));
            assert!((0.0..1.0).contains(&u));
        }
        assert_eq!(unit(u64::MAX), 1.0 - 1.0 / (1u64 << 53) as f64);
    }
}
