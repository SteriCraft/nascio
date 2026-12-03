//! Tileable noise for the volumetric clouds (`volumetric.rs`, spec §4.7 rendering step c).
//!
//! Ported from bevy-volumetric-clouds 0.2.0 (© 2025 evroon, MIT licence, notice in
//! `licenses/bevy-volumetric-clouds.txt`, see `ASSETS.md`; `clouds_compute.wgsl`,
//! `common.wgsl`), itself after Schneider and Vos, "The real-time
//! volumetric cloudscapes of Horizon Zero Dawn", and Hillaire, Frostbite; noise after
//! sebh/TileableVolumeNoise and Dave Hoskins' "Hash without Sine". There it is computed on the
//! GPU at start-up; here on the CPU, once (a pure function of the texel: the same bytes
//! whatever the threads). Unlike the original, every lattice wraps with `rem_euclid`, so the
//! noise really repeats over its tile (invariant 4: the shader stretches a tile over a length
//! that divides 100 km).
//!
//! - The **atlas** ([`ATLAS_RES`]², RGBA8), the clouds' shape seen from above: red the shape
//!   (value-noise fBm times cellular fBm), green the erosion threshold (cellular fBm), blue how
//!   fast the shape rounds off towards the top (inverted cellular fBm).
//! - The **detail** volume ([`DETAIL_RES`]³, RGBA8, red only), cellular fBm that wears the
//!   edges.

use rayon::prelude::*;

/// Side of the atlas, texels.
pub const ATLAS_RES: usize = 512;
/// Side of the detail volume, texels.
pub const DETAIL_RES: usize = 32;

fn fract(v: f64) -> f64 {
    v - v.floor()
}

/// Hoskins' hash without sine (`hash13`), on a lattice node.
fn hash13(p: [f64; 3]) -> f64 {
    let mut q = [
        fract(p[0] * 1031.1031),
        fract(p[1] * 1031.1031),
        fract(p[2] * 1031.1031),
    ];
    let d = q[0] * (q[1] + 19.19) + q[1] * (q[2] + 19.19) + q[2] * (q[0] + 19.19);
    q = [q[0] + d, q[1] + d, q[2] + d];
    fract((q[0] + q[1]) * q[2])
}

/// The same with the original's other scale (`value_hash`).
fn value_hash(p: [f64; 3]) -> f64 {
    let mut q = [
        fract(p[0] * 0.1031),
        fract(p[1] * 0.1031),
        fract(p[2] * 0.1031),
    ];
    let d = q[0] * (q[1] + 19.19) + q[1] * (q[2] + 19.19) + q[2] * (q[0] + 19.19);
    q = [q[0] + d, q[1] + d, q[2] + d];
    fract((q[0] + q[1]) * q[2])
}

/// A lattice node wrapped into the tile.
fn wrap(p: [f64; 3], tile: f64) -> [f64; 3] {
    [
        p[0].rem_euclid(tile),
        p[1].rem_euclid(tile),
        p[2].rem_euclid(tile),
    ]
}

/// Value noise with `tile` cells per period (`hash_based_noise`).
fn value_noise(x: [f64; 3], tile: f64) -> f64 {
    let p = [x[0].floor(), x[1].floor(), x[2].floor()];
    let f = [x[0] - p[0], x[1] - p[1], x[2] - p[2]].map(|t| t * t * (3.0 - 2.0 * t));
    let h = |i: f64, j: f64, k: f64| value_hash(wrap([p[0] + i, p[1] + j, p[2] + k], tile));
    let mix = |a: f64, b: f64, t: f64| a + (b - a) * t;
    mix(
        mix(
            mix(h(0.0, 0.0, 0.0), h(1.0, 0.0, 0.0), f[0]),
            mix(h(0.0, 1.0, 0.0), h(1.0, 1.0, 0.0), f[0]),
            f[1],
        ),
        mix(
            mix(h(0.0, 0.0, 1.0), h(1.0, 0.0, 1.0), f[0]),
            mix(h(0.0, 1.0, 1.0), h(1.0, 1.0, 1.0), f[0]),
            f[1],
        ),
        f[2],
    )
}

/// Cellular noise with `tile` cells per period: 1 minus the squared distance to the nearest
/// feature point (`voronoi`).
fn voronoi(x: [f64; 3], tile: f64) -> f64 {
    let p = [x[0].floor(), x[1].floor(), x[2].floor()];
    let f = [x[0] - p[0], x[1] - p[1], x[2] - p[2]];
    let mut res = 100.0_f64;
    for k in -1..=1 {
        for j in -1..=1 {
            for i in -1..=1 {
                let b = [f64::from(i), f64::from(j), f64::from(k)];
                let h = hash13(wrap([p[0] + b[0], p[1] + b[1], p[2] + b[2]], tile));
                let r = [b[0] - f[0] + h, b[1] - f[1] + h, b[2] - f[2] + h];
                res = res.min(r[0] * r[0] + r[1] * r[1] + r[2] * r[2]);
            }
        }
    }
    1.0 - res
}

/// fBm of `noise` over `octaves` from `freq` cells per period (frequency doubling, amplitude
/// halving), normalised.
fn fbm(p: [f64; 3], octaves: u32, freq: f64, noise: fn([f64; 3], f64) -> f64) -> f64 {
    let (mut f, mut a, mut sum, mut w) = (freq, 1.0, 0.0, 0.0);
    for _ in 0..octaves {
        sum += a * noise([p[0] * f, p[1] * f, p[2] * f], f);
        f *= 2.0;
        w += a;
        a *= 0.5;
    }
    sum / w
}

fn byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The atlas (RGBA8, x fastest): a slice z = 0.5 of the original's 3D noises.
pub fn atlas() -> Vec<u8> {
    (0..ATLAS_RES * ATLAS_RES)
        .into_par_iter()
        .flat_map_iter(|t| {
            let c = |v: usize| (v as f64 + 0.5) / ATLAS_RES as f64;
            let p = [c(t % ATLAS_RES), c(t / ATLAS_RES), 0.5];
            let mix = |a: f64, b: f64, k: f64| a + (b - a) * k;
            let shape =
                mix(1.0, fbm(p, 7, 4.0, value_noise), 0.9) * mix(1.0, fbm(p, 8, 9.0, voronoi), 0.7);
            // The original stores this minus one; stored as is, the shader subtracts it.
            let threshold = 0.625 * fbm(p, 3, 15.0, voronoi)
                + 0.25 * fbm(p, 3, 19.0, voronoi)
                + 0.125 * fbm(p, 3, 23.0, voronoi);
            let q = [p[0] + 0.5, p[1] + 0.5, p[2] + 0.5];
            let round = 1.0 - fbm(q, 6, 9.0, voronoi);
            [byte(shape), byte(threshold), byte(round), 255]
        })
        .collect()
}

/// The detail volume (RGBA8, red only).
pub fn detail_volume() -> Vec<u8> {
    (0..DETAIL_RES * DETAIL_RES * DETAIL_RES)
        .into_par_iter()
        .flat_map_iter(|t| {
            let n = DETAIL_RES;
            let c = |v: usize| (v as f64 + 0.5) / n as f64;
            let p = [c(t % n), c((t / n) % n), c(t / (n * n))];
            let r = fbm(p, 16, 3.0, voronoi);
            let g = fbm(p, 4, 8.0, voronoi);
            let b = fbm(p, 4, 16.0, voronoi);
            let v = (1.0 - (r + g * 0.5 + b * 0.25) / 1.75).max(0.0);
            [byte(v), 0, 0, 255]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noises_repeat_over_their_period() {
        for p in [
            [0.3, 1.7, 2.2],
            [3.9, 0.1, 3.5],
            [0.0, 0.0, 0.0],
            [-0.4, 2.5, 1.0],
        ] {
            let shifted = [p[0] + 4.0, p[1] - 4.0, p[2] + 8.0];
            assert!((voronoi(p, 4.0) - voronoi(shifted, 4.0)).abs() < 1e-9);
            assert!((value_noise(p, 4.0) - value_noise(shifted, 4.0)).abs() < 1e-9);
        }
        // The fBm too, over the unit period.
        let p = [0.21, 0.77, 0.5];
        let q = [1.21, -0.23, 0.5];
        assert!((fbm(p, 4, 9.0, voronoi) - fbm(q, 4, 9.0, voronoi)).abs() < 1e-9);
    }

    #[test]
    fn detail_volume_is_deterministic_and_tiles() {
        let a = detail_volume();
        assert_eq!(a.len(), DETAIL_RES * DETAIL_RES * DETAIL_RES * 4);
        assert_eq!(a, detail_volume());
        // Across the wrap, neighbouring texels differ about as much as inside the tile.
        let at = |i: usize, j: usize, k: usize| {
            i32::from(a[((k * DETAIL_RES + j) * DETAIL_RES + i) * 4])
        };
        let (mut across, mut inside) = (0, 0);
        for k in 0..DETAIL_RES {
            for j in 0..DETAIL_RES {
                across += (at(DETAIL_RES - 1, j, k) - at(0, j, k)).abs();
                inside += (at(DETAIL_RES / 2, j, k) - at(DETAIL_RES / 2 + 1, j, k)).abs();
            }
        }
        assert!(
            across < 2 * inside + 1000,
            "{across} across, {inside} inside"
        );
        assert!(inside > 0);
    }
}
