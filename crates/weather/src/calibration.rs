//! Calibration of the moisture index (spec §4.7): quantiles of the index per latitude row of
//! the climate grid and per season, so that `Q = F(I)` is uniform on [0, 1] and the mean cloud
//! cover and precipitation equal the climate's.
//!
//! Sampled deterministically: fixed instants and points, rows computed in parallel but each
//! from its own samples, results kept in row order.

use crate::WeatherModel;
use nascio_core::consts::{DAYS_PER_YEAR, WORLD_SIZE_F64};
use nascio_core::torus::wrap_f64;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

const YEAR: f64 = DAYS_PER_YEAR as f64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    pub rows: usize,
    pub seasons: usize,
    pub quantiles: usize,
    /// `table[(row · seasons + season) · quantiles + k]`: index value of probability
    /// [`probability`]`(k)`.
    pub table: Vec<f32>,
}

/// Probability of quantile `k` of `n`: smoothstep of `k / (n − 1)`, dense near 0 and 1, where
/// the clouds of dry places and the precipitation are decided.
pub fn probability(k: usize, n: usize) -> f64 {
    let u = k as f64 / (n - 1) as f64;
    u * u * (3.0 - 2.0 * u)
}

impl Calibration {
    /// Samples the index of `model` (its own calibration is not used).
    pub fn compute(model: &WeatherModel) -> Self {
        let cfg = &model.config.calibration;
        let (rows, seasons, nq) = (model.climate.res, cfg.seasons, cfg.quantiles);
        let cell = WORLD_SIZE_F64 / rows as f64;
        let width = YEAR / seasons as f64;
        let mut table = vec![0f32; rows * seasons * nq];
        for s in 0..seasons {
            let start = width * s as f64;
            let states: Vec<_> = (0..cfg.times)
                .into_par_iter()
                .map(|m| {
                    // Three years apart for variety; the day fractions spread over the day.
                    let t =
                        YEAR * (m % 3) as f64 + start + width * (m as f64 + 0.5) / cfg.times as f64;
                    model.state_at_days(t)
                })
                .collect();
            let per_row: Vec<Vec<f32>> = (0..rows)
                .into_par_iter()
                .map(|j| {
                    let z = (j as f64 + 0.5) * cell;
                    let mut v = Vec::with_capacity(cfg.times * rows * cfg.x_per_cell);
                    for st in &states {
                        for i in 0..rows * cfg.x_per_cell {
                            let x = (i as f64 + 0.5) * cell / cfg.x_per_cell as f64;
                            v.push(st.index(x, z));
                        }
                    }
                    v.sort_by(f64::total_cmp);
                    (0..nq)
                        .map(|k| {
                            let pos = probability(k, nq) * (v.len() - 1) as f64;
                            let i = pos.floor() as usize;
                            let f = pos - i as f64;
                            let b = v[(i + 1).min(v.len() - 1)];
                            (v[i] + f * (b - v[i])) as f32
                        })
                        .collect()
                })
                .collect();
            for (j, q) in per_row.into_iter().enumerate() {
                let o = (j * seasons + s) * nq;
                table[o..o + nq].copy_from_slice(&q);
            }
        }
        Self {
            rows,
            seasons,
            quantiles: nq,
            table,
        }
    }

    /// Probability of an index below `index` for one row and season.
    fn cdf(&self, row: usize, season: usize, index: f64) -> f64 {
        let o = (row * self.seasons + season) * self.quantiles;
        let q = &self.table[o..o + self.quantiles];
        let n = self.quantiles;
        if index <= f64::from(q[0]) {
            return 0.0;
        }
        if index >= f64::from(q[n - 1]) {
            return 1.0;
        }
        let k = q
            .partition_point(|&v| f64::from(v) <= index)
            .clamp(1, n - 1);
        let (lo, hi) = (f64::from(q[k - 1]), f64::from(q[k]));
        let f = if hi > lo {
            (index - lo) / (hi - lo)
        } else {
            0.5
        };
        let (p0, p1) = (probability(k - 1, n), probability(k, n));
        p0 + f * (p1 - p0)
    }

    /// The calibrated value `Q ∈ [0, 1]` of `index` at `z` and day of year `n`, bilinear
    /// between rows (on the torus) and seasons (over the year).
    pub fn uniform(&self, index: f64, z: f64, n: f64) -> f64 {
        let fr = wrap_f64(z) / (WORLD_SIZE_F64 / self.rows as f64) - 0.5;
        let fs = n.rem_euclid(YEAR) / YEAR * self.seasons as f64 - 0.5;
        let (r0, s0) = (fr.floor(), fs.floor());
        let (tr, ts) = (fr - r0, fs - s0);
        let row = |d: i64| (r0 as i64 + d).rem_euclid(self.rows as i64) as usize;
        let season = |d: i64| (s0 as i64 + d).rem_euclid(self.seasons as i64) as usize;
        let a = self.cdf(row(0), season(0), index);
        let b = self.cdf(row(1), season(0), index);
        let c = self.cdf(row(0), season(1), index);
        let d = self.cdf(row(1), season(1), index);
        let top = a + tr * (b - a);
        let bottom = c + tr * (d - c);
        top + ts * (bottom - top)
    }
}
