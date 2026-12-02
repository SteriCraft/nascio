//! The climate the weather modulates: the reduced climate of `WorldSky` (spec §8.3), the same
//! on the server and on every client.

use nascio_core::climate::Harmonics;
use nascio_core::consts::WORLD_SIZE_F64;

/// Quantities of a [`ClimateAt`] cell, in order.
pub const CLOUD: usize = 0;
pub const TEMPERATURE: usize = 1;
pub const HUMIDITY: usize = 2;
pub const PRECIPITATION: usize = 3;
pub const WIND_U: usize = 4;
pub const WIND_V: usize = 5;
pub const DIURNAL: usize = 6;
pub const HEIGHT: usize = 7;
pub const QUANTITIES: usize = 8;

/// Annual harmonics of the climate on `res²` cells (row-major in z, cell centres at
/// `(i + ½)·100 000 / res`).
#[derive(Clone, Debug, PartialEq)]
pub struct ClimateGrid {
    pub res: usize,
    /// Cloud cover, 0–1.
    pub cloud_cover: Vec<Harmonics>,
    /// Daily mean surface air temperature, °C.
    pub temperature: Vec<Harmonics>,
    /// Surface mixing ratio, g/kg.
    pub humidity: Vec<Harmonics>,
    /// Precipitation, mm per year.
    pub precipitation: Vec<Harmonics>,
    /// Wind towards +x, m/s.
    pub wind_u: Vec<Harmonics>,
    /// Wind towards +z, m/s.
    pub wind_v: Vec<Harmonics>,
    /// Daily temperature range, °C.
    pub diurnal_range: Vec<f64>,
    /// Mean height of the cell (sea counted as 0 m), m.
    pub cell_height: Vec<f64>,
}

impl ClimateGrid {
    /// Checks the sizes.
    pub fn validate(&self) -> Result<(), String> {
        let n = self.res * self.res;
        let sizes = [
            self.cloud_cover.len(),
            self.temperature.len(),
            self.humidity.len(),
            self.precipitation.len(),
            self.wind_u.len(),
            self.wind_v.len(),
            self.diurnal_range.len(),
            self.cell_height.len(),
        ];
        if self.res == 0 || sizes.iter().any(|&s| s != n) {
            return Err(format!("climate grid sizes {sizes:?} for {n} cells"));
        }
        Ok(())
    }

    pub fn cell_m(&self) -> f64 {
        WORLD_SIZE_F64 / self.res as f64
    }

    /// Every quantity of every cell at day of year `n`.
    pub fn at(&self, n: f64) -> ClimateAt {
        ClimateAt {
            res: self.res,
            cells: (0..self.res * self.res).map(|k| self.cell(k, n)).collect(),
        }
    }

    /// Every quantity at `(x, z)` and day of year `n`, bilinear between cell centres:
    /// [`ClimateAt::sample`] without evaluating the whole grid.
    pub fn sample(&self, x: f64, z: f64, n: f64) -> [f64; QUANTITIES] {
        let mut out = [0.0; QUANTITIES];
        for (k, f) in corners(self.res, x, z) {
            for (o, v) in out.iter_mut().zip(&self.cell(k, n)) {
                *o += f * v;
            }
        }
        out
    }

    /// Every quantity of cell `k` at day of year `n`.
    fn cell(&self, k: usize, n: f64) -> [f64; QUANTITIES] {
        let mut c = [0.0; QUANTITIES];
        c[CLOUD] = self.cloud_cover[k].eval(n).clamp(0.0, 1.0);
        c[TEMPERATURE] = self.temperature[k].eval(n);
        c[HUMIDITY] = self.humidity[k].eval(n).max(0.0);
        c[PRECIPITATION] = self.precipitation[k].eval(n).max(0.0);
        c[WIND_U] = self.wind_u[k].eval(n);
        c[WIND_V] = self.wind_v[k].eval(n);
        c[DIURNAL] = self.diurnal_range[k].max(0.0);
        c[HEIGHT] = self.cell_height[k];
        c
    }

    /// Wind (u, v) at `(x, z)` and day of year `n`, bilinear between cell centres.
    pub fn wind(&self, x: f64, z: f64, n: f64) -> (f64, f64) {
        let mut w = (0.0, 0.0);
        for (k, f) in corners(self.res, x, z) {
            w.0 += f * self.wind_u[k].eval(n);
            w.1 += f * self.wind_v[k].eval(n);
        }
        w
    }
}

/// The climate of every cell at one date.
#[derive(Clone, Debug)]
pub struct ClimateAt {
    pub res: usize,
    pub cells: Vec<[f64; QUANTITIES]>,
}

impl ClimateAt {
    /// Every quantity at `(x, z)`, bilinear between cell centres (on the torus).
    pub fn sample(&self, x: f64, z: f64) -> [f64; QUANTITIES] {
        let mut out = [0.0; QUANTITIES];
        for (k, f) in corners(self.res, x, z) {
            for (o, v) in out.iter_mut().zip(&self.cells[k]) {
                *o += f * v;
            }
        }
        out
    }
}

/// The four cells around `(x, z)` and their bilinear weights.
fn corners(res: usize, x: f64, z: f64) -> [(usize, f64); 4] {
    let cell = WORLD_SIZE_F64 / res as f64;
    let n = res as i64;
    let fx = x / cell - 0.5;
    let fz = z / cell - 0.5;
    let (ix, iz) = (fx.floor(), fz.floor());
    let (tx, tz) = (fx - ix, fz - iz);
    let (ix, iz) = (ix as i64, iz as i64);
    let idx = |dx: i64, dz: i64| ((iz + dz).rem_euclid(n) * n + (ix + dx).rem_euclid(n)) as usize;
    [
        (idx(0, 0), (1.0 - tx) * (1.0 - tz)),
        (idx(1, 0), tx * (1.0 - tz)),
        (idx(0, 1), (1.0 - tx) * tz),
        (idx(1, 1), tx * tz),
    ]
}
