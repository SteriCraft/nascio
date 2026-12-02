//! Weather settings (`[weather]` in a world's TOML, spec §4.7).

use nascio_core::WORLD_SIZE;
use serde::{Deserialize, Serialize};

/// A population of synoptic systems (lows or highs) with its own birth latitudes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Population {
    pub name: String,
    /// Trapezoid of |latitude| (°): births ramp up from `[0]` to `[1]`, full to `[2]`, none
    /// beyond `[3]`.
    pub lat_deg: [f64; 4],
    /// Births per birth cell and per game day, at full latitude weight.
    pub births_per_cell_day: f64,
    /// Radius range, m.
    pub radius_m: [f64; 2],
    /// Life range, game days.
    pub life_days: [f64; 2],
    /// Pressure anomaly range at the centre, hPa (negative for lows).
    pub depth_hpa: [f64; 2],
    /// Drift towards the pole, km per game day.
    pub poleward_km_day: f64,
}

/// Calibration sampling (spec §4.7, « Calibration »).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationConfig {
    /// Seasons of the table (over the year).
    pub seasons: usize,
    /// Quantiles per row and season (probabilities `k / (n − 1)`).
    pub quantiles: usize,
    /// Instants sampled per season.
    pub times: usize,
    /// Points sampled per climate cell along x.
    pub x_per_cell: usize,
}

impl Default for CalibrationConfig {
    fn default() -> Self {
        Self {
            seasons: 8,
            quantiles: 33,
            times: 32,
            x_per_cell: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherConfig {
    /// Birth slots, game days.
    pub slot_days: f64,
    /// Side of a birth cell, m (divides 100 000).
    pub birth_cell_m: u32,
    /// Systems and clouds move at the climate wind times this, km per game day per m/s.
    pub steer_km_day_per_ms: f64,
    pub populations: Vec<Population>,
    /// Wind around the systems, m/s per hPa/km of pressure gradient.
    pub rotation_ms_per_hpa_km: f64,
    /// |latitude| (°) from which the rotation is full (it fades to 0 at the equator).
    pub rotation_full_lat_deg: f64,
    /// Lattices of the detail noise, m (each divides 100 000), first octave first.
    pub detail_lattice_m: Vec<u32>,
    /// Lattice of the convective cells' noise, m (divides 100 000).
    pub convective_lattice_m: u32,
    /// Period of each advection phase, game days.
    pub advect_days: f64,
    /// Pressure anomaly worth one unit of the moisture index, hPa.
    pub pressure_ref_hpa: f64,
    /// Weight of the detail noise in the moisture index.
    pub noise_weight: f64,
    /// Weight of the convective term in the moisture index.
    pub convective_weight: f64,
    /// Daily mean temperature ramp of convection, °C.
    pub convective_temp_c: [f64; 2],
    /// Surface mixing ratio ramp of convection, g/kg.
    pub convective_humidity_gkg: [f64; 2],
    /// Convection over the sea, relative to land.
    pub convective_sea_share: f64,
    /// Local solar hour of the convective maximum.
    pub convective_peak_hour: f64,
    /// Half width of the cloud edge in the calibrated index.
    pub cover_edge: f64,
    /// Annual precipitation scale of the wet fraction `1 − exp(−P / wet_mm_yr)`, mm.
    pub wet_mm_yr: f64,
    /// Precipitation is all snow below this air temperature, °C.
    pub snow_c: f64,
    /// Precipitation is all rain above this air temperature, °C.
    pub rain_c: f64,
    /// Height of the condensation level per °C of dew point depression, m.
    pub lcl_m_per_c: f64,
    /// Lowest cloud base above the ground, m.
    pub min_base_m: f64,
    /// Mid clouds around lows, radius in system radii.
    pub mid_radius: f64,
    /// High clouds (cirrus) around lows, radius in system radii.
    pub high_radius: f64,
    /// Cirrus lead ahead of the lows, in system radii.
    pub high_lead: f64,
    pub calibration: CalibrationConfig,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self {
            slot_days: 0.25,
            birth_cell_m: 12_500,
            steer_km_day_per_ms: 1.1,
            populations: vec![
                Population {
                    name: "midlatitude_low".into(),
                    lat_deg: [30.0, 40.0, 60.0, 70.0],
                    births_per_cell_day: 0.2,
                    radius_m: [5_000.0, 10_000.0],
                    life_days: [1.5, 3.0],
                    depth_hpa: [-20.0, -8.0],
                    poleward_km_day: 1.0,
                },
                Population {
                    name: "subtropical_high".into(),
                    lat_deg: [15.0, 25.0, 40.0, 55.0],
                    births_per_cell_day: 0.12,
                    radius_m: [6_000.0, 10_000.0],
                    life_days: [1.5, 3.0],
                    depth_hpa: [6.0, 14.0],
                    poleward_km_day: 0.3,
                },
                Population {
                    name: "tropical_low".into(),
                    lat_deg: [5.0, 10.0, 20.0, 28.0],
                    births_per_cell_day: 0.03,
                    radius_m: [5_000.0, 7_000.0],
                    life_days: [1.5, 3.0],
                    depth_hpa: [-30.0, -10.0],
                    poleward_km_day: 1.5,
                },
            ],
            rotation_ms_per_hpa_km: 3.5,
            rotation_full_lat_deg: 20.0,
            detail_lattice_m: vec![6_250, 3_125, 1_250],
            convective_lattice_m: 1_000,
            advect_days: 1.0,
            pressure_ref_hpa: 10.0,
            noise_weight: 0.7,
            convective_weight: 1.2,
            convective_temp_c: [14.0, 26.0],
            convective_humidity_gkg: [6.0, 16.0],
            convective_sea_share: 0.3,
            convective_peak_hour: 15.0,
            cover_edge: 0.08,
            wet_mm_yr: 10_000.0,
            snow_c: -1.0,
            rain_c: 2.0,
            lcl_m_per_c: 125.0,
            min_base_m: 150.0,
            mid_radius: 1.3,
            high_radius: 1.6,
            high_lead: 1.0,
            calibration: CalibrationConfig::default(),
        }
    }
}

impl WeatherConfig {
    /// Longest life of a system, game days.
    pub fn max_life_days(&self) -> f64 {
        self.populations
            .iter()
            .map(|p| p.life_days[1])
            .fold(0.0, f64::max)
    }

    /// Sanity checks.
    pub fn validate(&self) -> Result<(), String> {
        let divides = |m: u32| m > 0 && (WORLD_SIZE as u32).is_multiple_of(m);
        if !divides(self.birth_cell_m) {
            return Err("birth_cell_m must divide 100 000".into());
        }
        if self.detail_lattice_m.is_empty()
            || !self.detail_lattice_m.iter().all(|&m| divides(m))
            || !divides(self.convective_lattice_m)
        {
            return Err("noise lattices must divide 100 000".into());
        }
        if !(self.slot_days > 0.0 && self.advect_days > 0.0 && self.pressure_ref_hpa > 0.0) {
            return Err("slot_days, advect_days and pressure_ref_hpa must be > 0".into());
        }
        if !(self.wet_mm_yr > 0.0 && self.snow_c < self.rain_c && self.cover_edge > 0.0) {
            return Err("wet_mm_yr and cover_edge must be > 0, snow_c < rain_c".into());
        }
        for p in &self.populations {
            let l = p.lat_deg;
            if !(l[0] < l[1] && l[1] <= l[2] && l[2] < l[3]) {
                return Err(format!("{}: lat_deg must be ascending", p.name));
            }
            if !(p.radius_m[0] > 0.0 && p.radius_m[0] <= p.radius_m[1]) {
                return Err(format!("{}: radius_m", p.name));
            }
            if !(p.life_days[0] > 0.0 && p.life_days[0] <= p.life_days[1]) {
                return Err(format!("{}: life_days", p.name));
            }
            if !(p.births_per_cell_day >= 0.0 && p.births_per_cell_day * self.slot_days <= 1.0) {
                return Err(format!("{}: at most one birth per cell and slot", p.name));
            }
        }
        let c = &self.calibration;
        if c.seasons == 0 || c.quantiles < 2 || c.times == 0 || c.x_per_cell == 0 {
            return Err("calibration sizes".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid() {
        WeatherConfig::default().validate().unwrap();
    }

    #[test]
    fn bad_lattice_is_refused() {
        let c = WeatherConfig {
            convective_lattice_m: 300,
            ..WeatherConfig::default()
        };
        assert!(c.validate().is_err());
    }
}
