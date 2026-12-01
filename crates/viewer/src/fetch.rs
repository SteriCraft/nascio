//! Fetch: how far the wind has blown over open water before reaching a point (render only).
//!
//! Waves grow with the fetch until the sea is fully developed: a pond or a bay sheltered from
//! the wind only ripples, the sea next to a coast the wind blows off is calm, the open sea far
//! downwind carries the full swell. The shader turns the fetch into a JONSWAP limit
//! (`curvature.wesl`, `fetch_limit`).
//!
//! Two maps, for the wind's direction:
//! - over the whole world, on the climate cells (land and sea from their mean height, the sea
//!   being 0 m): each cell marches upwind until land, at most [`MAX_FETCH_M`];
//! - in the shore window ([`crate::shore`]), per block column: a sweep along the wind, each
//!   cell taking its upwind neighbour's fetch plus the step, 0 on land; where the upwind
//!   neighbour leaves the window, the world map takes over, so the two meet without a jump.

use nascio_core::consts::WORLD_SIZE_F64;

/// The longest fetch, m: beyond it the sea is fully developed for any wind of the panel.
pub const MAX_FETCH_M: f32 = 1_000_000.0;

/// The fetch over the whole world, on a `res²` grid of cells (row by row, `x + res z`).
#[derive(Clone, Debug)]
pub struct WorldFetch {
    pub res: usize,
    /// Towards where the wind blows, unit `(x, z)`.
    pub towards: [f64; 2],
    /// Fetch of each cell, m.
    pub m: Vec<f32>,
}

impl WorldFetch {
    /// No map yet: the open sea everywhere.
    pub fn open(towards: [f64; 2]) -> Self {
        Self {
            res: 1,
            towards,
            m: vec![MAX_FETCH_M],
        }
    }

    /// Fetch at world position `(x, z)` (bilinear between cell centres, across the seam).
    pub fn at(&self, x: f64, z: f64) -> f32 {
        let n = self.res;
        let cell = WORLD_SIZE_F64 / n as f64;
        let (u, v) = (x / cell - 0.5, z / cell - 0.5);
        let (i, j) = (u.floor(), v.floor());
        let (fu, fv) = ((u - i) as f32, (v - j) as f32);
        let get = |a: f64, b: f64| {
            let a = (a as i64).rem_euclid(n as i64) as usize;
            let b = (b as i64).rem_euclid(n as i64) as usize;
            self.m[a + n * b]
        };
        let top = get(i, j) + (get(i + 1.0, j) - get(i, j)) * fu;
        let bottom = get(i, j + 1.0) + (get(i + 1.0, j + 1.0) - get(i, j + 1.0)) * fu;
        top + (bottom - top) * fv
    }
}

/// The world map for a wind blowing `towards`, from the climate cells' `water` mask (`res²`).
pub fn world_fetch(res: usize, water: &[bool], towards: [f64; 2]) -> WorldFetch {
    use rayon::prelude::*;
    let cell = WORLD_SIZE_F64 / res as f64;
    let step = 0.5 * cell;
    let steps = (f64::from(MAX_FETCH_M) / step).ceil() as usize;
    let wet = |x: f64, z: f64| {
        let i = ((x / cell).floor() as i64).rem_euclid(res as i64) as usize;
        let j = ((z / cell).floor() as i64).rem_euclid(res as i64) as usize;
        water[i + res * j]
    };
    let m = (0..res * res)
        .into_par_iter()
        .map(|k| {
            let (x, z) = (
                ((k % res) as f64 + 0.5) * cell,
                ((k / res) as f64 + 0.5) * cell,
            );
            if !water[k] {
                return 0.0;
            }
            (1..=steps)
                .find(|&s| {
                    let d = s as f64 * step;
                    !wet(x - towards[0] * d, z - towards[1] * d)
                })
                .map_or(MAX_FETCH_M, |s| ((s as f64 - 0.5) * step) as f32)
        })
        .collect();
    WorldFetch { res, towards, m }
}

/// The fetch of each cell of the `w × w` shore window whose lower corner is block `origin`
/// (`dry`: land held), m: swept along the wind from the world map at its upwind edge.
pub fn window_fetch(dry: &[bool], w: usize, origin: (i32, i32), world: &WorldFetch) -> Vec<f32> {
    let [dx, dz] = world.towards;
    // Sweep along the axis the wind follows most, from its upwind side.
    let major_x = dx.abs() >= dz.abs();
    let (d_major, d_minor) = if major_x { (dx, dz) } else { (dz, dx) };
    let forward = d_major >= 0.0;
    let d_major = d_major.abs().max(1e-6);
    // One step upwind along the major axis: the minor coordinate moves by `slope`, the path
    // by `len`.
    let slope = (-d_minor / d_major) as f32;
    let len = (1.0 / d_major) as f32;
    // Window cell of major index `a` (in sweep order) and minor index `b`.
    let cell = |a: usize, b: usize| {
        let a = if forward { a } else { w - 1 - a };
        if major_x { a + w * b } else { b + w * a }
    };
    // World position of a cell centre given as sweep coordinates (`a` may be −1, `b`
    // fractional).
    let world_at = |a: f32, b: f32| {
        let a = if forward { a } else { w as f32 - 1.0 - a };
        let (i, j) = if major_x { (a, b) } else { (b, a) };
        world.at(
            f64::from(origin.0) + f64::from(i) + 0.5,
            f64::from(origin.1) + f64::from(j) + 0.5,
        )
    };
    let mut f = vec![0.0f32; w * w];
    let mut prev = vec![0.0f32; w];
    for a in 0..w {
        let mut col = vec![0.0f32; w];
        for (b, out) in col.iter_mut().enumerate() {
            if dry[cell(a, b)] {
                continue;
            }
            let bb = b as f32 + slope;
            let upwind = if a == 0 || bb < 0.0 || bb > (w - 1) as f32 {
                world_at(a as f32 - 1.0, bb)
            } else {
                let lo = bb.floor() as usize;
                let hi = (lo + 1).min(w - 1);
                let t = bb - lo as f32;
                prev[lo] + (prev[hi] - prev[lo]) * t
            };
            *out = (upwind + len).min(MAX_FETCH_M);
        }
        for (b, v) in col.iter().enumerate() {
            f[cell(a, b)] = *v;
        }
        prev = col;
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lake of 10 × 10 cells in land: the fetch is the distance upwind to its shore.
    #[test]
    fn world_fetch_of_a_lake() {
        let res = 40;
        let water: Vec<bool> = (0..res * res)
            .map(|k| (10..20).contains(&(k % res)) && (10..20).contains(&(k / res)))
            .collect();
        let f = world_fetch(res, &water, [1.0, 0.0]);
        let cell = (WORLD_SIZE_F64 / res as f64) as f32;
        // The western shore is upwind: the first wet cell has about half a cell.
        assert!((f.m[10 + res * 15] - 0.5 * cell).abs() <= 0.5 * cell);
        assert!((f.m[19 + res * 15] - 9.5 * cell).abs() <= 0.5 * cell);
        assert_eq!(f.m[5 + res * 5], 0.0);
    }

    /// Open water all around the torus: the longest fetch, everywhere.
    #[test]
    fn open_sea_is_fully_developed() {
        let f = world_fetch(8, &[true; 64], [0.6, 0.8]);
        assert!(f.m.iter().all(|&v| v == MAX_FETCH_M));
        assert_eq!(f.at(-3.0, 99_999.0), MAX_FETCH_M);
    }

    /// In the window, a straight upwind shore: fetch grows by the path length across the
    /// water, starts from the world map where the window has no shore upwind.
    #[test]
    fn window_fetch_along_the_wind() {
        let w = 50;
        // Land: the first 10 columns.
        let dry: Vec<bool> = (0..w * w).map(|k| k % w < 10).collect();
        let world = WorldFetch {
            res: 1,
            towards: [1.0, 0.0],
            m: vec![5000.0],
        };
        let f = window_fetch(&dry, w, (0, 0), &world);
        assert_eq!(f[5 + w * 20], 0.0);
        assert!((f[10 + w * 20] - 1.0).abs() < 1e-4);
        assert!((f[40 + w * 20] - 31.0).abs() < 1e-3);
        // Wind the other way: the window's upwind edge is the open east, the world's 5 km.
        let world = WorldFetch {
            towards: [-1.0, 0.0],
            ..world
        };
        let f = window_fetch(&dry, w, (0, 0), &world);
        assert!((f[49 + w * 20] - 5001.0).abs() < 1e-2);
        assert!((f[10 + w * 20] - 5040.0).abs() < 1e-1);
        // At an angle, the path is longer than the columns crossed.
        let world = WorldFetch {
            towards: [0.8, 0.6],
            m: vec![0.0],
            res: 1,
        };
        let f = window_fetch(&dry, w, (0, 0), &world);
        assert!(
            (f[30 + w * 40] - 20.0 * 1.25 - 1.25).abs() < 0.1,
            "{}",
            f[30 + w * 40]
        );
    }
}
