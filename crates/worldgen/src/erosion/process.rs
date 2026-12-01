//! Erosion processes on the fine grid (spec §4.2): fluvial incision (stream power), nonlinear
//! hillslope diffusion and coastal sediment fans.
//!
//! Each step routes the flow on the current surface (priority-flood with epsilon, D8,
//! discharge), then:
//! - **stream power** `∂h/∂t = −K · A^m · S` (n = 1), solved implicitly in stack order (Braun &
//!   Willett 2013): unconditionally stable. The sea is a base level at 0 m; lakes (cells raised
//!   by the flood) are not eroded and pass their receiver's level on as the lake surface;
//! - **hillslope diffusion** with the nonlinear flux of Roering et al. (1999),
//!   `q = −D·∇h / (1 − (|∇h|/Sc)²)` (factor capped), explicit with stable sub-steps. Each cell
//!   gathers its exchanges with its four neighbours, so mass is conserved and the parallel pass
//!   is deterministic. Towards the sea the neighbour height is sea level, and the material
//!   leaving the land joins the sediment of that sea cell;
//! - **coastal sediments**: the volume eroded upstream of each river mouth (and shed by the
//!   coast) waits at the mouth and, every `deposit_interval_steps` steps, builds a fan under the sea, never above `deposit_top_m`, with a slope of
//!   `deposit_slope` away from the mouth, and never above a shelf deepening offshore with
//!   `deposit_shelf_slope` (distance to the coast): merged fans make a sloping shelf, not a
//!   flat.
//!
//! The sea never changes extent: land is never lowered below sea level and fans stay below it.

use nascio_core::fmath::DetMath;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use rayon::prelude::*;

use super::ErosionConfig;
use super::flow::{self, Shape};

/// Totals over the whole run, m³.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ErosionStats {
    pub steps: u32,
    /// Added to the land by tectonic uplift.
    pub uplift_m3: f64,
    /// Largest total uplift of a cell, m.
    pub max_uplift_m: f64,
    /// Removed from the land by rivers.
    pub fluvial_m3: f64,
    /// Moved by hillslope diffusion from the land into the sea.
    pub coastal_m3: f64,
    /// Deposited under the sea.
    pub deposited_m3: f64,
    /// Volume added under the sea by the slope limit of the sea floor (`crate::seafloor`).
    pub seafloor_m3: f64,
    /// Sediment that found no room (a sea filled up to `deposit_top_m`).
    pub lost_m3: f64,
    /// Diffusion sub-steps per step.
    pub diffusion_substeps: u32,
}

/// Runs the erosion steps on `h` (fine grid, m), with `rain` the rain volume per cell (m³/yr)
/// and `uplift` the tectonic uplift rate per cell (m/yr, applied to the land only).
pub fn erode(
    h: &mut [f64],
    rain: &[f64],
    uplift: &[f64],
    shape: Shape,
    sea: &[bool],
    cfg: &ErosionConfig,
    progress: &crate::progress::Progress,
) -> ErosionStats {
    let steps = cfg.steps();
    let mut stats = ErosionStats {
        steps,
        ..ErosionStats::default()
    };
    let area = shape.cell * shape.cell;
    // Rain normalised by 1 m/yr: an area in m².
    let substeps = diffusion_substeps(shape.cell, cfg);
    stats.diffusion_substeps = substeps;
    let mut sediment = vec![0.0f64; shape.n()];
    let mut spare = vec![0.0f64; shape.n()];
    let mut shed = vec![0.0f64; shape.n()];
    // Distance of every sea cell to the land (the sea never changes extent).
    let mut coast: Vec<f64> = sea.iter().map(|&s| if s { -1.0e12 } else { 0.0 }).collect();
    crate::seafloor::limit_slope(&mut coast, shape.res, shape.res, shape.cell, 1.0, sea);
    coast.iter_mut().for_each(|d| *d = -*d);
    for step in 0..steps {
        progress.set_range(0.03, 0.95, step as usize, steps as usize, 0.0);
        progress.detail(format!("step {}/{steps}", step + 1));
        // Tectonic uplift of the land (the sea keeps its extent).
        for k in 0..shape.n() {
            if !sea[k] && uplift[k] > 0.0 {
                h[k] += uplift[k] * cfg.dt_yr;
                stats.uplift_m3 += uplift[k] * cfg.dt_yr * area;
            }
        }
        let filled = flow::priority_flood(h, sea, shape, true);
        let (rec, dir) = flow::receivers(&filled, sea, shape);
        let order = flow::stack(&rec);
        let discharge = flow::accumulate(&order, &rec, rain);
        // Stream power, receivers first.
        let mut eroded = vec![0.0f64; shape.n()];
        for &k in &order {
            let k = k as usize;
            let r = rec[k] as usize;
            if r == k || filled[k] > h[k] {
                continue;
            }
            let hr = if sea[r] {
                0.0
            } else if filled[r] > h[r] {
                filled[r]
            } else {
                h[r]
            };
            if hr >= h[k] {
                continue;
            }
            let f = cfg.dt_yr * cfg.k_fluvial * discharge[k].det_powf(cfg.m_exponent)
                / shape.step(dir[k] as usize);
            let new = (h[k] + f * hr) / (1.0 + f);
            eroded[k] = (h[k] - new) * area;
            h[k] = new;
        }
        // Sediment flux down to the mouths (lakes pass it on).
        let flux = flow::accumulate(&order, &rec, &eroded);
        for k in 0..shape.n() {
            if sea[k] && rec[k] as usize == k {
                sediment[k] += flux[k];
            }
        }
        stats.fluvial_m3 += eroded.iter().sum::<f64>();
        // Hillslope diffusion.
        // Explicit sub-steps alternate between `h` and `spare` (allocated once).
        let dt = cfg.dt_yr / f64::from(substeps);
        for sub in 0..substeps {
            if sub % 2 == 0 {
                diffuse(h, &mut spare, &mut shed, sea, shape, cfg, dt);
            } else {
                diffuse(&spare, h, &mut shed, sea, shape, cfg, dt);
            }
            for (s, d) in sediment.iter_mut().zip(&shed) {
                *s += d;
            }
            stats.coastal_m3 += shed.iter().sum::<f64>();
        }
        if substeps % 2 == 1 {
            h.copy_from_slice(&spare);
        }
        // Fans, every `deposit_interval_steps` steps and after the last one.
        let interval = cfg.deposit_interval_steps.max(1);
        if (step + 1) % interval == 0 || step + 1 == steps {
            let delivered: f64 = sediment.iter().sum();
            let deposited = deposit(h, sea, &coast, shape, cfg, &mut sediment);
            stats.deposited_m3 += deposited;
            stats.lost_m3 += delivered - deposited;
        }
    }
    stats.max_uplift_m =
        uplift.iter().fold(0.0f64, |m, &u| m.max(u)) * cfg.dt_yr * f64::from(steps);
    stats
}

/// Stable number of explicit diffusion sub-steps per erosion step.
fn diffusion_substeps(cell: f64, cfg: &ErosionConfig) -> u32 {
    let d = cfg.hillslope_diffusivity * cfg.max_diffusion_factor;
    if d <= 0.0 {
        return 0;
    }
    let dt_max = 0.9 * cell * cell / (4.0 * d);
    (cfg.dt_yr / dt_max).ceil().max(1.0) as u32
}

/// Roering factor `1 / (1 − (S/Sc)²)`, capped.
#[inline]
fn roering(s: f64, cfg: &ErosionConfig) -> f64 {
    let x = s / cfg.critical_slope;
    let denom = 1.0 - x * x;
    if denom <= 1.0 / cfg.max_diffusion_factor {
        cfg.max_diffusion_factor
    } else {
        1.0 / denom
    }
}

/// One explicit diffusion sub-step on the land, from `cur` into `next`; `shed` receives the
/// volume each sea cell gets from the land (m³), 0 elsewhere. Sea cells are copied unchanged.
#[allow(clippy::too_many_arguments)]
fn diffuse(
    cur: &[f64],
    next: &mut [f64],
    shed: &mut [f64],
    sea: &[bool],
    shape: Shape,
    cfg: &ErosionConfig,
    dt: f64,
) {
    let res = shape.res;
    let dx = shape.cell;
    let k = cfg.hillslope_diffusivity * dt / (dx * dx);
    // Exchange (m) of cell `a` with neighbour `b`: positive when `a` gains.
    let exchange = |ha: f64, hb: f64| {
        let s = (hb - ha).abs() / dx;
        k * roering(s, cfg) * (hb - ha)
    };
    next.par_chunks_mut(res)
        .zip(shed.par_chunks_mut(res))
        .enumerate()
        .for_each(|(j, (row, shed_row))| {
            // Rows above and below (wrapped), then columns right and left per cell: the
            // neighbours in the order (+1, 0), (−1, 0), (0, +1), (0, −1).
            let base = j * res;
            let above = if j + 1 == res { 0 } else { (j + 1) * res };
            let below = if j == 0 {
                (res - 1) * res
            } else {
                (j - 1) * res
            };
            for i in 0..res {
                let a = base + i;
                let right = if i + 1 == res { 0 } else { i + 1 };
                let left = if i == 0 { res - 1 } else { i - 1 };
                let around = [base + right, base + left, above + i, below + i];
                if sea[a] {
                    // Gains from the land around it, at sea level.
                    let mut gain = 0.0;
                    for b in around {
                        if !sea[b] && cur[b] > 0.0 {
                            gain += -exchange(cur[b], 0.0);
                        }
                    }
                    row[i] = cur[a];
                    shed_row[i] = gain.max(0.0) * dx * dx;
                    continue;
                }
                let mut dh = 0.0;
                for b in around {
                    if sea[b] {
                        if cur[a] > 0.0 {
                            dh += exchange(cur[a], 0.0).min(0.0);
                        }
                    } else {
                        dh += exchange(cur[a], cur[b]);
                    }
                }
                row[i] = cur[a] + dh;
                shed_row[i] = 0.0;
            }
        });
}

/// Builds the sediment fans: every sea cell holding sediment (in index order) spreads it over
/// the sea around it, raising cells up to `deposit_top − deposit_slope · distance`, nearest
/// first, and never above the shelf `deposit_top − deposit_shelf_slope · coast` (`coast`: distance
/// of each sea cell to the land, m). Sediment the cone cannot hold is then spread flat up to `deposit_top` (a shallow sea
/// silting up). Returns the deposited volume (m³); `sediment` is emptied, and what even a flat
/// fill cannot hold (a full sea) is lost.
fn deposit(
    h: &mut [f64],
    sea: &[bool],
    coast: &[f64],
    shape: Shape,
    cfg: &ErosionConfig,
    sediment: &mut [f64],
) -> f64 {
    let mut fans = Fans {
        coast,
        shelf_slope: cfg.deposit_shelf_slope,
        stamp: vec![u32::MAX; shape.n()],
        dist: vec![0.0; shape.n()],
        heap: BinaryHeap::new(),
        pass: 0,
    };
    let mut total = 0.0;
    for (mouth, s) in sediment.iter_mut().enumerate() {
        if *s <= 0.0 {
            continue;
        }
        let volume = std::mem::take(s);
        let left = fans.spread(
            h,
            sea,
            shape,
            mouth,
            volume,
            cfg.deposit_top_m,
            cfg.deposit_slope,
        );
        let left = if left > 0.0 {
            fans.spread(h, sea, shape, mouth, left, cfg.deposit_top_m, 0.0)
        } else {
            left
        };
        total += volume - left;
    }
    total
}

/// Scratch space of [`deposit`]: Dijkstra over the sea, reset by stamping.
struct Fans<'a> {
    coast: &'a [f64],
    shelf_slope: f64,
    stamp: Vec<u32>,
    dist: Vec<f64>,
    heap: BinaryHeap<Reverse<(u64, u32)>>,
    pass: u32,
}

impl Fans<'_> {
    /// Spreads `volume` from `mouth` under the profile `top − slope · distance`; returns what
    /// is left.
    #[allow(clippy::too_many_arguments)]
    fn spread(
        &mut self,
        h: &mut [f64],
        sea: &[bool],
        shape: Shape,
        mouth: usize,
        mut volume: f64,
        top: f64,
        slope: f64,
    ) -> f64 {
        let area = shape.cell * shape.cell;
        let id = self.pass;
        self.pass = self.pass.wrapping_add(1);
        self.heap.clear();
        self.stamp[mouth] = id;
        self.dist[mouth] = 0.0;
        self.heap.push(Reverse((0u64, mouth as u32)));
        while let Some(Reverse((bits, c))) = self.heap.pop() {
            let c = c as usize;
            let d = f64::from_bits(bits);
            if d > self.dist[c] {
                continue;
            }
            let target = (top - slope * d).min(top - self.shelf_slope * self.coast[c]);
            if h[c] < target {
                let add = (target - h[c]).min(volume / area);
                h[c] += add;
                volume -= add * area;
                if volume <= 0.0 {
                    return 0.0;
                }
            }
            for (dd, m) in shape.neighbours(c).into_iter().enumerate() {
                if !sea[m] {
                    continue;
                }
                let nd = d + shape.step(dd);
                if self.stamp[m] != id || nd < self.dist[m] {
                    self.stamp[m] = id;
                    self.dist[m] = nd;
                    self.heap.push(Reverse((nd.to_bits(), m as u32)));
                }
            }
        }
        volume
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(res: usize) -> Shape {
        Shape {
            res,
            cell: 100_000.0 / res as f64,
        }
    }

    /// One diffusion sub-step in place; returns what the sea received.
    fn diffuse_in_place(
        h: &mut Vec<f64>,
        sea: &[bool],
        s: Shape,
        cfg: &ErosionConfig,
        dt: f64,
    ) -> Vec<f64> {
        let mut next = vec![0.0; h.len()];
        let mut shed = vec![f64::NAN; h.len()];
        diffuse(h, &mut next, &mut shed, sea, s, cfg, dt);
        *h = next;
        shed
    }

    #[test]
    fn diffusion_conserves_mass_and_flattens() {
        let s = shape(32);
        let cfg = ErosionConfig {
            hillslope_diffusivity: 1_000.0,
            ..ErosionConfig::default()
        };
        // All land, a periodic bump crossing the seam.
        let mut h: Vec<f64> = (0..s.n())
            .map(|k| {
                let i = (k % 32) as f64;
                100.0 + 900.0 * (std::f64::consts::TAU * i / 32.0).det_cos().max(0.0)
            })
            .collect();
        let sea = vec![false; s.n()];
        let before: f64 = h.iter().sum();
        let range = |h: &[f64]| {
            h.iter().cloned().fold(f64::MIN, f64::max) - h.iter().cloned().fold(f64::MAX, f64::min)
        };
        let r0 = range(&h);
        let n = diffusion_substeps(s.cell, &cfg);
        for _ in 0..20 * n {
            let shed = diffuse_in_place(&mut h, &sea, s, &cfg, cfg.dt_yr / f64::from(n));
            assert!(shed.iter().all(|&v| v == 0.0));
        }
        let after: f64 = h.iter().sum();
        assert!(
            (after - before).abs() < 1e-6 * before,
            "{before} -> {after}"
        );
        assert!(range(&h) < 0.5 * r0);
    }

    #[test]
    fn coast_sheds_into_the_sea_with_mass_balance() {
        let s = shape(32);
        let cfg = ErosionConfig {
            hillslope_diffusivity: 50.0,
            ..ErosionConfig::default()
        };
        let mut h: Vec<f64> = (0..s.n())
            .map(|k| if k % 32 < 16 { 300.0 } else { -500.0 })
            .collect();
        let sea: Vec<bool> = h.iter().map(|&v| v < 0.0).collect();
        let land0: f64 = (0..s.n()).filter(|&k| !sea[k]).map(|k| h[k]).sum();
        let shed = diffuse_in_place(&mut h, &sea, s, &cfg, 1_000.0);
        let land1: f64 = (0..s.n()).filter(|&k| !sea[k]).map(|k| h[k]).sum();
        let lost = (land0 - land1) * s.cell * s.cell;
        let got: f64 = shed.iter().sum();
        assert!(
            lost > 0.0 && (lost - got).abs() < 1e-6 * lost,
            "{lost} vs {got}"
        );
        // The sea itself is unchanged by diffusion.
        assert!((0..s.n()).filter(|&k| sea[k]).all(|k| h[k] == -500.0));
    }

    #[test]
    fn fans_conserve_volume_and_stay_below_the_top() {
        let s = shape(64);
        let cfg = ErosionConfig::default();
        let mut h: Vec<f64> = (0..s.n())
            .map(|k| if k % 64 < 10 { 50.0 } else { -40.0 })
            .collect();
        let sea: Vec<bool> = h.iter().map(|&v| v < 0.0).collect();
        // Flat-shelf case: no offshore deepening.
        let coast = vec![0.0; s.n()];
        let before: f64 = (0..s.n()).filter(|&k| sea[k]).map(|k| h[k]).sum();
        let mut sed = vec![0.0; s.n()];
        let mouth = 30 * 64 + 10;
        let v = 2.0e9;
        sed[mouth] = v;
        let got = deposit(&mut h, &sea, &coast, s, &cfg, &mut sed);
        assert!((got - v).abs() < 1e-6 * v, "{got} vs {v}");
        assert!(sed.iter().all(|&x| x == 0.0));
        let after: f64 = (0..s.n()).filter(|&k| sea[k]).map(|k| h[k]).sum();
        assert!(((after - before) * s.cell * s.cell - v).abs() < 1.0);
        assert!(
            h.iter()
                .zip(&sea)
                .all(|(&x, &is_sea)| !is_sea || x <= cfg.deposit_top_m + 1e-9)
        );
        assert_eq!(h[mouth], cfg.deposit_top_m);
        // A small fan slopes away from the mouth.
        let mut h2: Vec<f64> = (0..s.n())
            .map(|k| if k % 64 < 10 { 50.0 } else { -400.0 })
            .collect();
        sed[mouth] = 1.0e9;
        assert!((deposit(&mut h2, &sea, &coast, s, &cfg, &mut sed) - 1.0e9).abs() < 1.0);
        assert!(h2[30 * 64 + 12] < h2[mouth] && h2[mouth] == cfg.deposit_top_m);
    }

    #[test]
    fn merged_fans_make_a_shelf_deepening_offshore() {
        let s = shape(64);
        let cfg = ErosionConfig::default();
        let mut h: Vec<f64> = (0..s.n())
            .map(|k| if k % 64 < 10 { 50.0 } else { -400.0 })
            .collect();
        let sea: Vec<bool> = h.iter().map(|&v| v < 0.0).collect();
        // Distance to the land column 9 (coast on the x seam side ignored: far away).
        let coast: Vec<f64> = (0..s.n())
            .map(|k| ((k % 64) as f64 - 9.0).max(0.0) * s.cell)
            .collect();
        // Every coastal cell is a mouth with plenty of sediment.
        let mut sed = vec![0.0; s.n()];
        for j in 0..64 {
            sed[j * 64 + 10] = 1.0e11;
        }
        deposit(&mut h, &sea, &coast, s, &cfg, &mut sed);
        for i in 10..20 {
            let want = cfg.deposit_top_m - cfg.deposit_shelf_slope * coast[i];
            let row: Vec<f64> = (0..64).map(|j| h[j * 64 + i]).collect();
            assert!(row.iter().all(|&v| v <= want + 1e-9), "column {i}");
            assert!(
                (row[32] - want).abs() < 1e-9,
                "column {i}: {} vs {want}",
                row[32]
            );
        }
        assert!(h[32 * 64 + 19] < h[32 * 64 + 11]);
    }

    #[test]
    fn stream_power_carves_towards_the_sea_and_never_below_it() {
        // A tilted plane towards a sea column: incision is fastest downstream.
        let s = shape(64);
        let cfg = ErosionConfig {
            duration_yr: 2.0e5,
            k_fluvial: 1e-5,
            hillslope_diffusivity: 0.0,
            ..ErosionConfig::default()
        };
        let mut h: Vec<f64> = (0..s.n())
            .map(|k| {
                let i = k % 64;
                if i == 0 {
                    -100.0
                } else {
                    20.0 * i as f64 + 5.0 * ((k / 64) % 7) as f64
                }
            })
            .collect();
        let h0 = h.clone();
        let sea: Vec<bool> = h.iter().map(|&v| v < 0.0).collect();
        let rain = vec![s.cell * s.cell; s.n()];
        let stats = erode(
            &mut h,
            &rain,
            &vec![0.0; s.n()],
            s,
            &sea,
            &cfg,
            &crate::progress::Progress::new(),
        );
        assert!(stats.fluvial_m3 > 0.0);
        assert!(h.iter().zip(&sea).all(|(&v, &is_sea)| is_sea || v >= 0.0));
        assert!(h.iter().zip(&h0).all(|(a, b)| a <= b || *b < 0.0));
    }
}
