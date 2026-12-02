//! The moving surface of the water seen from above (render only).
//!
//! A sum of [`WAVES`] Gerstner waves (GPU Gems 1, ch. 1) shades the flat water faces: the
//! geometry stays flat (voxel faces), only the normal moves. The waves follow the wind:
//!
//! - Fixed wavelengths, from [`SeaConfig::longest_wave_m`] down to
//!   [`SeaConfig::shortest_wave_m`] in a geometric series; each turned from the wind by a fixed
//!   offset (wider for the short ones). Their amplitudes come from a JONSWAP spectrum of the
//!   wind speed, so changing the speed changes heights, never phases: no jump.
//! - Whole crests across the world on both axes: the pattern wraps with the torus.
//! - Phases from the real UTC time (every client sees the same sea), computed in `f64` at the
//!   camera and wrapped, so the shader only adds `k · (fragment − camera)`.
//! - Foam where the crests pinch (the Jacobian of the Gerstner displacement is small); its
//!   threshold is the quantile of the Jacobian matching Monahan's whitecap cover for the wind
//!   (none below [`SeaConfig::foam_wind_m_s`]).
//! - The slopes too short to be drawn (beyond the waves, or waves shorter than a few pixels
//!   far away) widen the sun's glint: Cox and Munk's slope variance for the wind.
//!
//! The wind is the weather's at the camera ([`follow_weather_wind`]): its speed by small
//! steps, its direction by steps of [`crate::precip::PrecipConfig::sea_wind_step_deg`] (turning
//! the waves redraws their pattern). It can be forced for checks (F3 panel, `--wind`).

use bevy::prelude::*;
use serde::Deserialize;
use std::f64::consts::TAU;

use nascio_core::consts::WORLD_SIZE_F64;

/// Number of waves (`curvature.wesl` has the same constant).
pub const WAVES: usize = 32;
const G: f64 = 9.81;

/// Look of the water's surface (`--render-config`, `[render.sea]`).
#[derive(Resource, Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SeaConfig {
    /// Waves on (off: a flat mirror, as before).
    pub enabled: bool,
    /// Longest and shortest wavelengths, m. Shorter slopes only widen the glint.
    pub longest_wave_m: f64,
    pub shortest_wave_m: f64,
    /// The spectrum never falls below this wind, m/s: calm water still ripples a little.
    pub calm_wind_m_s: f64,
    /// JONSWAP peak enhancement γ (1: Pierson-Moskowitz, a fully developed sea).
    pub peak_enhancement: f64,
    /// Largest angle between a wave and the wind, degrees (the shortest waves; the longest get
    /// a third of it).
    pub spread_deg: f64,
    /// Gerstner steepness `Q` of every wave (0: sines; 1: sharp crests). Lowered if the
    /// crests would loop.
    pub choppiness: f64,
    /// The drawn waves carry at most this share of Cox and Munk's slope variance for the wind
    /// (the rest, shorter, widens the glint): calm water only ripples.
    pub resolved_slope_share: f64,
    /// Whitecap cover = `foam_scale` × Monahan's 3.84·10⁻⁶ U^3.41 (0: no foam).
    pub foam_scale: f64,
    /// No foam below this wind, m/s.
    pub foam_wind_m_s: f64,
    /// Distances to the shore are exact up to this, m (`crate::shore`); the window's edges
    /// lose as much.
    pub shore_reach_m: f64,
    /// The shore window follows the camera by steps of this, m.
    pub shore_recentre_m: f64,
    /// Waves break where their height exceeds this share of the depth.
    pub breaker_ratio: f64,
    /// Radius of the smoothing of the depth (two box blurs), blocks: the shoaling waves do
    /// not see the 1 m steps of the sea floor.
    pub depth_smoothing: usize,
    /// The crests' travel time from the shore uses the shallow-water speed `√(g h)` with
    /// the depth capped here, m (deeper, the coastal waves have faded out).
    pub wave_depth_cap_m: f64,
}

impl Default for SeaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            longest_wave_m: 400.0,
            shortest_wave_m: 0.5,
            calm_wind_m_s: 1.5,
            peak_enhancement: 3.3,
            spread_deg: 70.0,
            choppiness: 1.0,
            resolved_slope_share: 0.5,
            foam_scale: 1.0,
            foam_wind_m_s: 3.0,
            shore_reach_m: 256.0,
            shore_recentre_m: 128.0,
            breaker_ratio: 0.78,
            depth_smoothing: 6,
            wave_depth_cap_m: 20.0,
        }
    }
}

/// The wind over the water: the weather's at the camera, or forced (F3 panel, `--wind`).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SeaWind {
    /// Speed 10 m above the water, m/s.
    pub speed_m_s: f64,
    /// Direction the wind blows towards, degrees from north (−z) towards east (+x).
    pub towards_deg: f64,
    /// Follows the weather ([`follow_weather_wind`]); off, the wind stays as forced.
    pub from_weather: bool,
}

impl Default for SeaWind {
    fn default() -> Self {
        Self {
            speed_m_s: 5.0,
            towards_deg: 60.0,
            from_weather: true,
        }
    }
}

/// Direction a wind `(u, v)` (towards +x and +z) blows towards, degrees from north (−z)
/// towards east (+x), in [0, 360).
pub fn towards_deg(u: f64, v: f64) -> f64 {
    u.atan2(-v).to_degrees().rem_euclid(360.0)
}

/// The sea's wind following the weather's `(speed, towards)` by steps: the speed by steps of
/// `speed_step` m/s, the direction by steps of `dir_step` degrees once it is more than three
/// quarters of a step away (a wind turning back and forth around a step's middle does not
/// redraw the waves every time). `None`: no change.
pub fn stepped_wind(
    current: &SeaWind,
    speed: f64,
    towards: f64,
    speed_step: f64,
    dir_step: f64,
) -> Option<(f64, f64)> {
    let mut s = current.speed_m_s;
    let mut d = current.towards_deg;
    let speed = speed.clamp(0.0, WIND_MAX_M_S);
    if speed_step > 0.0 && (speed - s).abs() >= speed_step {
        s = (speed / speed_step).round() * speed_step;
    }
    let off = (towards - d + 540.0).rem_euclid(360.0) - 180.0;
    if dir_step > 0.0 && off.abs() > 0.75 * dir_step {
        d = ((towards / dir_step).round() * dir_step).rem_euclid(360.0);
    }
    (s != current.speed_m_s || d != current.towards_deg).then_some((s, d))
}

/// The sea follows the weather's wind at the camera, unless forced.
pub fn follow_weather_wind(
    cfg: Res<crate::precip::PrecipConfig>,
    map: Res<crate::weather::WeatherMap>,
    mut wind: ResMut<SeaWind>,
) {
    if !wind.from_weather {
        return;
    }
    let Some(w) = &map.here else {
        return;
    };
    let (u, v) = w.wind;
    if let Some((s, d)) = stepped_wind(
        &wind,
        u.hypot(v),
        towards_deg(u, v),
        cfg.sea_wind_speed_step_m_s,
        cfg.sea_wind_step_deg,
    ) {
        wind.speed_m_s = s;
        wind.towards_deg = d;
    }
}

/// Upper end of the wind slider, m/s (a storm, Beaufort 10).
pub const WIND_MAX_M_S: f64 = 28.0;

/// One wave: whole crests `n` across the world on x and z, amplitude, frequency, phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    pub n: [f64; 2],
    pub amplitude_m: f64,
    /// Angular frequency, rad/s (deep water: √(g k)).
    pub omega: f64,
    /// Phase at the world's origin at time 0, rad.
    pub phase0: f64,
}

impl Wave {
    /// Wave vector, rad/m.
    pub fn k(&self) -> [f64; 2] {
        [
            self.n[0] * TAU / WORLD_SIZE_F64,
            self.n[1] * TAU / WORLD_SIZE_F64,
        ]
    }

    pub fn k_len(&self) -> f64 {
        let k = self.k();
        k[0].hypot(k[1])
    }

    /// Phase at world point `(x, z)` (wrapped or not) and time `t` (s), within [0, 2π).
    pub fn phase(&self, x: f64, z: f64, t: f64) -> f64 {
        // n · p / W in whole turns: exact for any p on the torus.
        let turns = (self.n[0] * x.rem_euclid(WORLD_SIZE_F64)
            + self.n[1] * z.rem_euclid(WORLD_SIZE_F64))
            / WORLD_SIZE_F64;
        (turns.fract() * TAU - (self.omega * t).rem_euclid(TAU) + self.phase0).rem_euclid(TAU)
    }
}

/// The sea for a wind: its waves and what the shader needs besides.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct SeaState {
    pub waves: [Wave; WAVES],
    /// Gerstner steepness of every wave.
    pub q: f64,
    /// Foam is full below the first Jacobian and none above the second.
    pub foam_j: [f64; 2],
    /// Whitecap cover (0 to 1): the foam seen from afar, where crests are not drawn.
    pub foam_cover: f64,
    /// Slope variance of the ripples shorter than the waves (widens the glint).
    pub residual_slope_var: f64,
    /// Angular frequency of the spectrum's peak, rad/s: the waves that reach the coasts.
    pub peak_omega: f64,
    /// Towards where the wind blows, unit `(x, z)`.
    pub wind_towards: [f64; 2],
}

/// JONSWAP spectrum S(ω), m²·s, for a wind `u` (m/s at 10 m), fully developed (peak of
/// Pierson-Moskowitz).
pub fn spectrum(omega: f64, u: f64, gamma: f64) -> f64 {
    let wp = 0.855 * G / u.max(0.1);
    let alpha = 0.0081;
    let pm = alpha * G * G / omega.powi(5) * (-1.25 * (wp / omega).powi(4)).exp();
    let sigma = if omega <= wp { 0.07 } else { 0.09 };
    let r = (-(omega - wp).powi(2) / (2.0 * sigma * sigma * wp * wp)).exp();
    pm * gamma.max(1.0).powf(r)
}

/// Cox and Munk's mean square slope of the sea for a wind `u` (m/s).
pub fn cox_munk_slope_var(u: f64) -> f64 {
    0.003 + 0.00512 * u.max(0.0)
}

/// Monahan and O'Muircheartaigh's whitecap cover for a wind `u` (m/s), 0 to 1.
pub fn whitecap_cover(u: f64) -> f64 {
    (3.84e-6 * u.max(0.0).powf(3.41)).min(1.0)
}

/// A fixed number in [0, 1) for each wave index and stream (a hash: neighbouring waves get
/// unrelated angles, so no two of a similar length cross into a grid).
fn golden(i: usize, stream: f64) -> f64 {
    let x = (i as f64 + 1.0) * 12.989_8 + stream * 78.233;
    (x.sin() * 43_758.545_3).fract().abs()
}

impl SeaState {
    pub fn new(cfg: &SeaConfig, wind: &SeaWind) -> Self {
        let u = wind.speed_m_s.max(cfg.calm_wind_m_s).max(0.1);
        let wind_a = wind.towards_deg.to_radians();
        let k_lo = TAU / cfg.longest_wave_m.max(1.0);
        let k_hi = TAU
            / cfg
                .shortest_wave_m
                .clamp(0.05, cfg.longest_wave_m.max(1.0) * 0.5);
        let (w_lo, w_hi) = ((G * k_lo).sqrt(), (G * k_hi).sqrt());
        let step = (w_hi / w_lo).ln() / WAVES as f64;
        let waves = std::array::from_fn(|i| {
            let f = (i as f64 + 0.5) / WAVES as f64;
            let omega = w_lo * (w_hi / w_lo).powf(f);
            let k = omega * omega / G;
            // Offset from the wind: a third of the spread for the longest, all of it for the
            // shortest, on alternate sides.
            let spread = cfg.spread_deg.to_radians() * (1.0 / 3.0 + 2.0 / 3.0 * f);
            let a = wind_a + spread * (2.0 * golden(i, 0.5) - 1.0);
            // North is −z, east +x.
            let n = [
                (k * a.sin() * WORLD_SIZE_F64 / TAU).round(),
                (-k * a.cos() * WORLD_SIZE_F64 / TAU).round(),
            ];
            let mut w = Wave {
                n,
                amplitude_m: (2.0 * spectrum(omega, u, cfg.peak_enhancement) * omega * step).sqrt(),
                omega: 0.0,
                phase0: golden(i, 0.13) * TAU,
            };
            w.omega = (G * w.k_len()).sqrt();
            w
        });
        let mut waves: [Wave; WAVES] = waves;
        let resolved: f64 = waves
            .iter()
            .map(|w| 0.5 * (w.k_len() * w.amplitude_m).powi(2))
            .sum();
        let most = cfg.resolved_slope_share.max(0.0) * cox_munk_slope_var(u);
        if resolved > most {
            let scale = (most / resolved).sqrt();
            for w in &mut waves {
                w.amplitude_m *= scale;
            }
        }
        let slope_sum: f64 = waves.iter().map(|w| w.k_len() * w.amplitude_m).sum();
        // Crests never loop: Σ Q k A < 1.
        let q = cfg.choppiness.max(0.0).min(0.95 / slope_sum.max(1e-9));
        let resolved: f64 = waves
            .iter()
            .map(|w| 0.5 * (w.k_len() * w.amplitude_m).powi(2))
            .sum();
        let residual_slope_var = (cox_munk_slope_var(u) - resolved).max(0.002);
        let foam_cover = if wind.speed_m_s >= cfg.foam_wind_m_s {
            (cfg.foam_scale.max(0.0) * whitecap_cover(wind.speed_m_s)).min(0.5)
        } else {
            0.0
        };
        let mut s = Self {
            waves,
            q,
            foam_j: [-1.0, -1.0],
            foam_cover,
            residual_slope_var,
            peak_omega: 0.855 * G / u,
            wind_towards: [wind_a.sin(), -wind_a.cos()],
        };
        if foam_cover > 0.0 {
            let mut js = s.jacobian_samples();
            js.sort_by(f64::total_cmp);
            let at = |p: f64| js[((p * js.len() as f64) as usize).min(js.len() - 1)];
            s.foam_j = [at(0.5 * foam_cover), at(1.5 * foam_cover)];
        }
        s
    }

    /// Jacobian of the horizontal Gerstner displacement at `(x, z)`, time `t`: 1 on still
    /// water, small where the crests pinch.
    pub fn jacobian(&self, x: f64, z: f64, t: f64) -> f64 {
        let (mut jxx, mut jzz, mut jxz) = (0.0, 0.0, 0.0);
        for w in &self.waves {
            let kl = w.k_len();
            let k = w.k();
            let (dx, dz) = (k[0] / kl, k[1] / kl);
            let s = self.q * kl * w.amplitude_m * w.phase(x, z, t).sin();
            jxx += s * dx * dx;
            jzz += s * dz * dz;
            jxz += s * dx * dz;
        }
        (1.0 - jxx) * (1.0 - jzz) - jxz * jxz
    }

    /// The Jacobian over a square a few times the longest wave carrying energy (fixed points:
    /// the same quantiles every time).
    fn jacobian_samples(&self) -> Vec<f64> {
        let longest = self
            .waves
            .iter()
            .filter(|w| w.amplitude_m * w.k_len() > 0.005)
            .map(|w| TAU / w.k_len())
            .fold(1.0, f64::max);
        let side = 4.0 * longest;
        // R2 low-discrepancy points.
        let (a1, a2) = (0.754_877_666_246_692_7, 0.569_840_290_998_053_2);
        (0..16_384)
            .map(|i| {
                let i = i as f64;
                self.jacobian(
                    (0.5 + a1 * i).fract() * side,
                    (0.5 + a2 * i).fract() * side,
                    0.0,
                )
            })
            .collect()
    }

    /// Significant wave height of the drawn waves, m (4 √(Σ A²/2)).
    pub fn significant_height_m(&self) -> f64 {
        4.0 * self
            .waves
            .iter()
            .map(|w| 0.5 * w.amplitude_m * w.amplitude_m)
            .sum::<f64>()
            .sqrt()
    }

    /// The shader's data (`sea` and `waves` of `Curved`): per wave, wave vector, amplitude
    /// and phase at the camera `(x, z)` at time `t`, then the steepness.
    pub fn gpu(&self, cfg: &SeaConfig, x: f64, z: f64, t: f64) -> ([Vec4; 2], [Vec4; 2 * WAVES]) {
        let on = if cfg.enabled { 1.0 } else { 0.0 };
        let head = [
            Vec4::new(
                on,
                self.foam_j[0] as f32,
                self.foam_j[1] as f32,
                self.residual_slope_var as f32,
            ),
            Vec4::new(self.foam_cover as f32, 0.0, 0.0, 0.0),
        ];
        let mut waves = [Vec4::ZERO; 2 * WAVES];
        for (i, w) in self.waves.iter().enumerate() {
            let k = w.k();
            waves[2 * i] = Vec4::new(
                k[0] as f32,
                k[1] as f32,
                w.amplitude_m as f32 * on,
                w.phase(x, z, t) as f32,
            );
            waves[2 * i + 1] = Vec4::new(self.q as f32, 0.0, 0.0, 0.0);
        }
        (head, waves)
    }
}

/// Seconds since 2026-01-01 00:00 UTC from the real clock: the waves' time (a recent epoch
/// keeps `ω t` small).
pub fn utc_seconds() -> f64 {
    const EPOCH_2026: u64 = 1_767_225_600;
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() - EPOCH_2026 as f64)
}

/// Recomputes the sea when the wind or the configuration changes.
pub fn update_sea(cfg: Res<SeaConfig>, wind: Res<SeaWind>, mut sea: ResMut<SeaState>) {
    if cfg.is_changed() || wind.is_changed() {
        *sea = SeaState::new(&cfg, &wind);
    }
}

/// With the F3 panel, a small window: the forced wind and the sea it gives.
pub fn sea_ui(
    mut contexts: bevy_egui::EguiContexts,
    hud: Res<crate::fly::HudState>,
    mut wind: ResMut<SeaWind>,
    sea: Res<SeaState>,
    mut shore: ResMut<crate::shore::Shore>,
    mut capture: ResMut<crate::fly::UiCapture>,
) -> Result {
    use bevy_egui::egui;
    if !hud.shown {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    let (mut speed, mut dir, mut weather) = (wind.speed_m_s, wind.towards_deg, wind.from_weather);
    egui::Window::new("Mer")
        .default_pos([10.0, 420.0])
        .resizable(false)
        .show(ctx, |ui| {
            ui.checkbox(&mut weather, "vent de la météo");
            ui.add_enabled(
                !weather,
                egui::Slider::new(&mut speed, 0.0..=WIND_MAX_M_S).text("vent (m/s)"),
            );
            ui.add_enabled(
                !weather,
                egui::Slider::new(&mut dir, 0.0..=360.0).text("vers (°, depuis le nord)"),
            );
            ui.monospace(format!(
                "Beaufort {} · Hs {:4.2} m · écume {:4.2} %",
                beaufort(speed),
                sea.significant_height_m(),
                100.0 * sea.foam_cover
            ));
            crate::shore::shore_ui(ui, &mut shore);
        });
    if speed != wind.speed_m_s || dir != wind.towards_deg || weather != wind.from_weather {
        wind.speed_m_s = speed;
        wind.towards_deg = dir;
        wind.from_weather = weather;
    }
    capture.0 |= ctx.egui_wants_pointer_input() || ctx.is_pointer_over_egui();
    Ok(())
}

/// Beaufort number of a wind (m/s).
pub fn beaufort(u: f64) -> u32 {
    const LIMITS: [f64; 12] = [
        0.5, 1.6, 3.4, 5.5, 8.0, 10.8, 13.9, 17.2, 20.8, 24.5, 28.5, 32.7,
    ];
    LIMITS.iter().take_while(|&&l| u >= l).count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sea(u: f64) -> SeaState {
        SeaState::new(
            &SeaConfig::default(),
            &SeaWind {
                speed_m_s: u,
                towards_deg: 60.0,
                from_weather: false,
            },
        )
    }

    #[test]
    fn waves_wrap_with_the_world() {
        let s = sea(8.0);
        for w in &s.waves {
            assert_eq!(w.n, w.n.map(f64::round));
            // The same phase one world away, and across the seam.
            let a = w.phase(10.0, 20.0, 5.0);
            let b = w.phase(10.0 + WORLD_SIZE_F64, 20.0 - WORLD_SIZE_F64, 5.0);
            assert!((a - b).abs() < 1e-6, "{a} {b}");
            // Continuous across the seam: a small step changes the phase by k · step.
            let near = w.phase(WORLD_SIZE_F64 - 0.01, 0.0, 0.0);
            let far = w.phase(0.01, 0.0, 0.0);
            let dk = (far - near).rem_euclid(TAU);
            let expect = (w.k()[0] * 0.02).rem_euclid(TAU);
            assert!((dk - expect).abs() < 1e-6, "{dk} {expect}");
        }
    }

    #[test]
    fn wind_changes_heights_not_phases() {
        let (a, b) = (sea(4.0), sea(15.0));
        for (wa, wb) in a.waves.iter().zip(&b.waves) {
            assert_eq!(wa.n, wb.n);
            assert_eq!(wa.omega, wb.omega);
            assert_eq!(wa.phase0, wb.phase0);
        }
        assert!(b.significant_height_m() > 5.0 * a.significant_height_m());
    }

    #[test]
    fn heights_follow_the_wind() {
        // Fully developed sea: Hs ≈ 0.21 U² / g, within the drawn band.
        for (u, lo, hi) in [(5.0, 0.3, 0.8), (10.0, 1.4, 3.0), (15.0, 3.0, 6.5)] {
            let h = sea(u).significant_height_m();
            assert!((lo..hi).contains(&h), "{u} m/s: Hs {h}");
        }
        // Calm water still moves, a little.
        let calm = sea(0.0).significant_height_m();
        assert!(calm > 0.005 && calm < 0.1, "{calm}");
    }

    #[test]
    fn foam_follows_monahan() {
        assert_eq!(sea(2.0).foam_cover, 0.0);
        assert_eq!(sea(2.0).foam_j, [-1.0, -1.0]);
        let s = sea(12.0);
        let cover = whitecap_cover(12.0);
        assert!((s.foam_cover - cover).abs() < 1e-12);
        // The share of points below the thresholds brackets the cover.
        let js = s.jacobian_samples();
        let share = |j: f64| js.iter().filter(|&&x| x < j).count() as f64 / js.len() as f64;
        assert!(share(s.foam_j[0]) <= cover && share(s.foam_j[1]) >= cover);
        assert!(s.foam_j[0] < s.foam_j[1] && s.foam_j[1] < 1.0);
        assert!(sea(20.0).foam_cover > 3.0 * s.foam_cover);
    }

    #[test]
    fn crests_never_loop() {
        for u in [0.0, 5.0, 15.0, 28.0] {
            let s = sea(u);
            let sum: f64 = s
                .waves
                .iter()
                .map(|w| s.q * w.k_len() * w.amplitude_m)
                .sum();
            assert!(sum < 0.96, "{u}: {sum}");
            assert!(s.residual_slope_var >= 0.002);
        }
    }

    #[test]
    fn shader_matches() {
        let src = include_str!("curvature.wesl");
        assert!(src.contains(&format!("const WAVES: u32 = {WAVES}u;")));
        assert!(src.contains(&format!("waves: array<vec4<f32>, {}>,", 2 * WAVES)));
    }

    #[test]
    fn wind_direction() {
        assert!((towards_deg(0.0, -1.0) - 0.0).abs() < 1e-9);
        assert!((towards_deg(1.0, 0.0) - 90.0).abs() < 1e-9);
        assert!((towards_deg(0.0, 1.0) - 180.0).abs() < 1e-9);
        assert!((towards_deg(-1.0, 0.0) - 270.0).abs() < 1e-9);
    }

    #[test]
    fn the_sea_follows_the_weather_by_steps() {
        let w = SeaWind {
            speed_m_s: 5.0,
            towards_deg: 60.0,
            from_weather: true,
        };
        // Small changes: nothing.
        assert_eq!(stepped_wind(&w, 5.3, 68.0, 0.5, 15.0), None);
        // The speed by steps.
        assert_eq!(stepped_wind(&w, 6.2, 60.0, 0.5, 15.0), Some((6.0, 60.0)));
        // The direction once three quarters of a step away, to the nearest step; across north.
        assert_eq!(stepped_wind(&w, 5.0, 72.0, 0.5, 15.0), Some((5.0, 75.0)));
        let n = SeaWind {
            towards_deg: 0.0,
            ..w
        };
        assert_eq!(stepped_wind(&n, 5.0, 352.0, 0.5, 15.0), None);
        assert_eq!(stepped_wind(&n, 5.0, 347.0, 0.5, 15.0), Some((5.0, 345.0)));
    }

    #[test]
    fn beaufort_scale() {
        assert_eq!(beaufort(0.0), 0);
        assert_eq!(beaufort(5.0), 3);
        assert_eq!(beaufort(12.0), 6);
        assert_eq!(beaufort(40.0), 12);
    }

    #[test]
    fn config_parses() {
        let c = crate::curvature::RenderConfig::from_toml(
            "[render.sea]\nchoppiness = 0.5\nfoam_scale = 2.0\n",
        )
        .unwrap();
        assert_eq!(c.sea.choppiness, 0.5);
        assert_eq!(c.sea.foam_scale, 2.0);
        assert!(c.sea.enabled);
    }
}
