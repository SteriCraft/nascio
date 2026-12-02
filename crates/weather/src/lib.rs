//! The weather of Nascio (spec §4.7): a pure function of the reduced climate, a key derived
//! from the seed, the settings and the game time. No state, no history: every machine computes
//! exactly the same weather at the same instant, whatever the clock does (§2.3).
//!
//! - Synoptic systems (lows and highs) are born on fixed slots and cells by hashing, move in a
//!   straight line with the climate wind of their birth and live 1.5 to 3 game days.
//! - A detail noise, advected by the climate wind in two alternating phases, and a convective
//!   term (afternoon, warm and humid land) complete a moisture index.
//! - The index is mapped to a uniform variable by a calibration table (per latitude row and
//!   season), so that the mean cloud cover and precipitation equal the climate's.
//!
//! Only IEEE operations and the deterministic maths of `nascio_core::fmath` are used.

pub mod calibration;
pub mod climate;
pub mod config;
pub mod noise;

pub use calibration::Calibration;
pub use climate::{ClimateAt, ClimateGrid};
pub use config::{CalibrationConfig, Population, WeatherConfig};

use climate::{CLOUD, DIURNAL, HEIGHT, HUMIDITY, PRECIPITATION, TEMPERATURE, WIND_U, WIND_V};
use nascio_core::astro::AstroConfig;
use nascio_core::atmosphere::{AtmosphereConfig, SurfaceClimate};
use nascio_core::consts::{DAYS_PER_YEAR, HALF_WORLD, SECONDS_PER_DAY, WORLD_SIZE, WORLD_SIZE_F64};
use nascio_core::fmath::DetMath;
use nascio_core::geo::{latitude, seam_distance};
use nascio_core::math::smoothstep;
use nascio_core::time::{GameTime, local_frac};
use nascio_core::torus::{delta2_f64, wrap_f64};
use noise::{gradient, hash, unit};
use std::f64::consts::TAU;

const YEAR: f64 = DAYS_PER_YEAR as f64;
/// Hash tags.
const TAG_SYSTEM: u64 = 1;
const TAG_PHASE: u64 = 2;
const TAG_DETAIL: u64 = 3;
const TAG_CONVECTIVE: u64 = 4;
/// Brings the detail noise to a standard deviation of about 1.
const NOISE_GAIN: f64 = 4.0;
/// Mean of the convective cells' factor `smoothstep(−0.3, 1.2, n)` for that noise.
const CELLS_MEAN: f64 = 0.335;

/// Everything the weather is computed from.
#[derive(Clone, Debug)]
pub struct WeatherModel {
    pub config: WeatherConfig,
    /// Weather key, derived from the seed (it does not give the seed back).
    pub key: u64,
    pub climate: ClimateGrid,
    pub astro: AstroConfig,
    pub atmosphere: AtmosphereConfig,
    /// °C per m.
    pub lapse_rate_c_per_m: f64,
    /// Calibration of the moisture index; without it, a fixed logistic map stands in.
    pub calibration: Option<Calibration>,
}

/// A synoptic system at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct System {
    pub population: usize,
    /// Centre, m.
    pub x: f64,
    pub z: f64,
    pub radius: f64,
    /// Pressure anomaly at the centre now (envelope applied), hPa.
    pub pressure_hpa: f64,
    /// Velocity, m per game day.
    pub velocity: (f64, f64),
    /// Share of the life spent, 0–1.
    pub life_frac: f64,
}

/// The weather at one point and instant.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weather {
    /// Sea-level pressure, hPa.
    pub pressure_hpa: f64,
    /// Wind towards +x and +z, m/s.
    pub wind: (f64, f64),
    /// Moisture index and its calibrated value (uniform in [0, 1] over a season).
    pub index: f64,
    pub q: f64,
    /// Low clouds (stratus, cumulus, nimbostratus), never below `c_min(s)`.
    pub cover_low: f64,
    /// Mid clouds (altostratus).
    pub cover_mid: f64,
    /// High clouds (cirrus).
    pub cover_high: f64,
    /// Convective share of the low clouds, 0–1.
    pub convective: f64,
    /// Precipitation rate, mm per game day.
    pub precip_mm_day: f64,
    /// Share of the precipitation falling as snow.
    pub snow_share: f64,
    /// Base and top of the low clouds, m above sea level.
    pub cloud_base_m: f64,
    pub cloud_top_m: f64,
}

impl WeatherModel {
    pub fn validate(&self) -> Result<(), String> {
        self.config.validate()?;
        self.climate.validate()
    }

    /// The weather state at game time `time`.
    pub fn state(&self, time: GameTime) -> WeatherState<'_> {
        self.state_at_days(time.seconds() / SECONDS_PER_DAY)
    }

    /// The weather at one point, `t_days` game days after the epoch: the climate of the four
    /// cells around it only (a few tens of µs, for the HUD).
    pub fn point(&self, t_days: f64, x: f64, z: f64) -> Weather {
        self.state_inner(t_days, false).sample(x, z)
    }

    /// The weather state `t_days` game days after the epoch, the climate of every cell
    /// evaluated once (to sample many points).
    pub fn state_at_days(&self, t_days: f64) -> WeatherState<'_> {
        self.state_inner(t_days, true)
    }

    fn state_inner(&self, t_days: f64, full: bool) -> WeatherState<'_> {
        let day_of_year = t_days.rem_euclid(YEAR);
        let c = &self.config;
        let phases = [0.0, 0.5].map(|off| {
            let ph = t_days / c.advect_days + off;
            let k = ph.floor();
            let f = ph - k;
            let seed = hash(self.key, &[TAG_PHASE, (off * 2.0) as u64, k as i64 as u64]);
            (seed, 1.0 - (2.0 * f - 1.0).abs(), f * c.advect_days)
        });
        WeatherState {
            model: self,
            t_days,
            day_of_year,
            day_frac: t_days.rem_euclid(1.0),
            climate: full.then(|| self.climate.at(day_of_year)),
            systems: self.systems_at(t_days),
            phases,
        }
    }

    /// Every system alive at `t` (game days), in a fixed order.
    pub fn systems_at(&self, t: f64) -> Vec<System> {
        let c = &self.config;
        let cell = f64::from(c.birth_cell_m);
        let m = u64::from(WORLD_SIZE as u32 / c.birth_cell_m);
        let k0 = ((t - c.max_life_days()) / c.slot_days).floor() as i64;
        let k1 = (t / c.slot_days).floor() as i64;
        let steer = c.steer_km_day_per_ms * 1_000.0;
        let mut out = Vec::new();
        for (p, pop) in c.populations.iter().enumerate() {
            for k in k0..=k1 {
                for cj in 0..m {
                    for ci in 0..m {
                        let h = |tag: u64| {
                            unit(hash(
                                self.key,
                                &[TAG_SYSTEM, p as u64, k as u64, ci, cj, tag],
                            ))
                        };
                        let zb = (cj as f64 + h(1)) * cell;
                        let lat = latitude(zb).abs().to_degrees();
                        let w = trapezoid(pop.lat_deg, lat);
                        if h(0) >= pop.births_per_cell_day * c.slot_days * w {
                            continue;
                        }
                        let tb = (k as f64 + h(2)) * c.slot_days;
                        let life = lerp(pop.life_days, h(3));
                        let age = t - tb;
                        if !(0.0..=life).contains(&age) {
                            continue;
                        }
                        let xb = (ci as f64 + h(4)) * cell;
                        let (u, v) = self.climate.wind(xb, zb, tb.rem_euclid(YEAR));
                        let pole = if wrap_f64(zb) < f64::from(HALF_WORLD) {
                            -1.0
                        } else {
                            1.0
                        } * pop.poleward_km_day
                            * 1_000.0;
                        let velocity = (u * steer, v * steer + pole);
                        let a = age / life;
                        let env = 4.0 * a * (1.0 - a);
                        out.push(System {
                            population: p,
                            x: wrap_f64(xb + velocity.0 * age),
                            z: wrap_f64(zb + velocity.1 * age),
                            radius: lerp(pop.radius_m, h(5)),
                            pressure_hpa: lerp(pop.depth_hpa, h(6)) * env * env,
                            velocity,
                            life_frac: a,
                        });
                    }
                }
            }
        }
        out
    }
}

/// The weather of the whole world at one instant: sample it anywhere.
pub struct WeatherState<'a> {
    model: &'a WeatherModel,
    pub t_days: f64,
    pub day_of_year: f64,
    /// Day fraction at x = 0.
    pub day_frac: f64,
    /// The climate of every cell at the date, or `None` to evaluate the cells on demand.
    pub climate: Option<ClimateAt>,
    pub systems: Vec<System>,
    /// The two advection phases: noise seed, weight, time since the phase started (days).
    phases: [(u64, f64, f64); 2],
}

/// Synoptic fields at one point.
struct Synoptic {
    pressure: f64,
    /// Gradient, hPa per m.
    grad: (f64, f64),
    mid: f64,
    high: f64,
}

impl WeatherState<'_> {
    fn climate_at(&self, x: f64, z: f64) -> [f64; climate::QUANTITIES] {
        match &self.climate {
            Some(c) => c.sample(x, z),
            None => self.model.climate.sample(x, z, self.day_of_year),
        }
    }

    fn synoptic(&self, x: f64, z: f64) -> Synoptic {
        let c = &self.model.config;
        let reach = c.mid_radius.max(c.high_radius + c.high_lead).max(1.0);
        let mut s = Synoptic {
            pressure: 0.0,
            grad: (0.0, 0.0),
            mid: 0.0,
            high: 0.0,
        };
        for sys in &self.systems {
            let (dx, dz) = delta2_f64((sys.x, sys.z), (x, z));
            let big = sys.radius * reach;
            if dx.abs() > big || dz.abs() > big {
                continue;
            }
            let r2 = sys.radius * sys.radius;
            let q2 = (dx * dx + dz * dz) / r2;
            let a = sys.pressure_hpa;
            if q2 < 1.0 {
                let f = 1.0 - q2;
                s.pressure += a * f * f * f;
                let d = a * 3.0 * f * f * (-2.0 / r2);
                s.grad.0 += d * dx;
                s.grad.1 += d * dz;
            }
            if a < 0.0 {
                let strength = (-a / c.pressure_ref_hpa).min(1.5);
                s.mid += strength * bell(q2 / (c.mid_radius * c.mid_radius));
                let speed = sys.velocity.0.det_hypot(sys.velocity.1).max(1e-9);
                let lead = c.high_lead * sys.radius / speed;
                let (hx, hz) = (dx - sys.velocity.0 * lead, dz - sys.velocity.1 * lead);
                let hr = c.high_radius * sys.radius;
                s.high += strength * bell((hx * hx + hz * hz) / (hr * hr));
            }
        }
        s
    }

    /// Advected noise on `lattices` (octaves of halving amplitude), about N(0, 1).
    fn advected(&self, x: f64, z: f64, wind: (f64, f64), lattices: &[u32], tag: u64) -> f64 {
        let steer = self.model.config.steer_km_day_per_ms * 1_000.0;
        let (mut acc, mut w2) = (0.0, 0.0);
        for &(seed, w, tau) in &self.phases {
            if w <= 0.0 {
                continue;
            }
            // Each phase shifts the lattice by its own random offset: the nodes (where gradient
            // noise is 0) do not come back to the same places, which would show in the means.
            let shift = |axis: u64| unit(hash(self.model.key, &[seed, tag, axis])) * WORLD_SIZE_F64;
            let (px, pz) = (
                x - wind.0 * steer * tau + shift(0),
                z - wind.1 * steer * tau + shift(1),
            );
            let mut n = 0.0;
            let mut amp = 1.0;
            for &l in lattices {
                n += amp * gradient(self.model.key, seed ^ tag, l, px, pz);
                amp *= 0.5;
            }
            acc += w * n;
            w2 += w * w;
        }
        NOISE_GAIN * acc / w2.sqrt()
    }

    /// Convective strength (0–1, before the cells) at a point with climate `cl`, and its daily
    /// mean (the diurnal factor averages 1/4 over the day).
    fn convection(&self, x: f64, cl: &[f64; climate::QUANTITIES]) -> (f64, f64) {
        let c = &self.model.config;
        let lf = local_frac(self.day_frac, x);
        let d = (TAU * (lf - c.convective_peak_hour / 24.0))
            .det_cos()
            .max(0.0);
        let heat = smoothstep(
            c.convective_temp_c[0],
            c.convective_temp_c[1],
            cl[TEMPERATURE],
        );
        let moist = smoothstep(
            c.convective_humidity_gkg[0],
            c.convective_humidity_gkg[1],
            cl[HUMIDITY],
        );
        let land = smoothstep(0.0, 30.0, cl[HEIGHT]);
        let surface = c.convective_sea_share + (1.0 - c.convective_sea_share) * land;
        let a = heat * moist * surface;
        (d * d * a, 0.25 * a)
    }

    /// Moisture index and its parts: (index, synoptic fields, detail noise, convective share).
    fn index_parts(
        &self,
        x: f64,
        z: f64,
        cl: &[f64; climate::QUANTITIES],
    ) -> (f64, Synoptic, f64, f64) {
        let c = &self.model.config;
        let syn = self.synoptic(x, z);
        let wind = (cl[WIND_U], cl[WIND_V]);
        let n = self.advected(x, z, wind, &c.detail_lattice_m, TAG_DETAIL);
        let cells = self.advected(x, z, wind, &[c.convective_lattice_m], TAG_CONVECTIVE);
        let (strength, daily) = self.convection(x, cl);
        let conv = strength * smoothstep(-0.3, 1.2, cells);
        // The convective term only moves the rain within the day and between cells: its daily
        // mean is taken out, or the calibration (per row) would make convective places wetter
        // than their climate and the others drier.
        let index = -syn.pressure / c.pressure_ref_hpa
            + c.noise_weight * n
            + c.convective_weight * (conv - daily * CELLS_MEAN);
        (index, syn, n, conv)
    }

    /// The moisture index alone (what the calibration samples).
    pub fn index(&self, x: f64, z: f64) -> f64 {
        let (x, z) = (wrap_f64(x), wrap_f64(z));
        let cl = self.climate_at(x, z);
        self.index_parts(x, z, &cl).0
    }

    /// The weather at `(x, z)`.
    pub fn sample(&self, x: f64, z: f64) -> Weather {
        let (x, z) = (wrap_f64(x), wrap_f64(z));
        let m = self.model;
        let c = &m.config;
        let cl = self.climate_at(x, z);
        let (index, syn, n, conv) = self.index_parts(x, z, &cl);
        let q = match &m.calibration {
            Some(cal) => cal.uniform(index, z, self.day_of_year),
            None => 1.0 / (1.0 + (-1.5 * index).det_exp()),
        };

        // Wind: the climate's, plus the rotation around the systems (anticlockwise around lows
        // in the northern hemisphere, where north is −z).
        let lat = latitude(z);
        let fade = (lat.abs().to_degrees() / c.rotation_full_lat_deg).min(1.0);
        let k = c.rotation_ms_per_hpa_km * 1_000.0 * lat.signum() * fade;
        let wind = (cl[WIND_U] + k * syn.grad.1, cl[WIND_V] - k * syn.grad.0);

        // Low clouds and precipitation, calibrated on the climate.
        let cover = cl[CLOUD];
        let theta = 1.0 - cover;
        let low = smoothstep(theta - c.cover_edge, theta + c.cover_edge, q);
        let s = seam_distance(z);
        let cover_low = low.max(m.astro.min_cloud_cover(s));
        let p = cl[PRECIPITATION];
        let p_wet = (1.0 - (-p / c.wet_mm_yr).det_exp()).min(cover);
        let precip_mm_day = if p_wet > 1e-9 && q > 1.0 - p_wet {
            let u = (q - (1.0 - p_wet)) / p_wet;
            p / YEAR / p_wet * 2.0 * u
        } else {
            0.0
        };

        // Air at the ground of the cell.
        let ground = cl[HEIGHT];
        let lf = local_frac(self.day_frac, x);
        let surface = SurfaceClimate {
            temperature_c: cl[TEMPERATURE],
            mixing_ratio: cl[HUMIDITY],
            diurnal_range_c: cl[DIURNAL],
            ground_m: ground,
        };
        let air = m.atmosphere.air(&surface, ground, lf, m.lapse_rate_c_per_m);
        let t = air.temperature_c;
        let snow_share = 1.0 - smoothstep(c.snow_c, c.rain_c, t);

        // Cloud base at the condensation level, top by the kind of cloud.
        let w = cl[HUMIDITY];
        let e = w * air.pressure_hpa / (622.0 + w);
        let dew = if e > 1e-6 {
            let g = (e / 6.112).det_ln();
            243.12 * g / (17.62 - g)
        } else {
            -80.0
        };
        let mut base = (c.lcl_m_per_c * (t - dew)).max(c.min_base_m);
        if precip_mm_day > 0.0 {
            base = (base * 0.6).max(c.min_base_m);
        }
        let stratiform = base + 600.0 + 3_000.0 * (precip_mm_day / 10.0).min(1.0);
        let convective = base + 1_500.0 + 7_000.0 * conv;
        let detail = 0.75 + 0.25 * n.clamp(-1.0, 1.0);

        Weather {
            pressure_hpa: m.atmosphere.sea_level_hpa + syn.pressure,
            wind,
            index,
            q,
            cover_low,
            cover_mid: (syn.mid * detail).clamp(0.0, 1.0),
            cover_high: (syn.high * detail).clamp(0.0, 1.0),
            convective: conv.clamp(0.0, 1.0),
            precip_mm_day,
            snow_share,
            cloud_base_m: ground + base,
            cloud_top_m: ground + stratiform.max(convective),
        }
    }
}

/// Trapezoid weight: 0 below `l[0]`, 1 on `[l[1], l[2]]`, 0 beyond `l[3]` (smooth ramps).
fn trapezoid(l: [f64; 4], v: f64) -> f64 {
    smoothstep(l[0], l[1], v) * (1.0 - smoothstep(l[2], l[3], v))
}

fn lerp(r: [f64; 2], t: f64) -> f64 {
    r[0] + (r[1] - r[0]) * t
}

/// `(1 − q²)³`-like bell of a squared distance ratio, 0 beyond 1.
fn bell(q2: f64) -> f64 {
    if q2 >= 1.0 {
        0.0
    } else {
        let f = 1.0 - q2;
        f * f * f
    }
}

#[cfg(test)]
mod tests;
