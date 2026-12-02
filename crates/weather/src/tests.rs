use super::*;
use nascio_core::climate::Harmonics;
use nascio_core::consts::WORLD_SIZE_F64;

const RES: usize = 25;

fn flat(x0: f64, a1: f64, p1: f64) -> Harmonics {
    Harmonics {
        x0,
        a1,
        p1,
        a2: 0.0,
        p2: 0.0,
    }
}

/// A zonal Earth-like climate, land on the western half.
fn synthetic_climate(astro: &AstroConfig) -> ClimateGrid {
    let cell = WORLD_SIZE_F64 / RES as f64;
    let mut g = ClimateGrid {
        res: RES,
        cloud_cover: vec![],
        temperature: vec![],
        humidity: vec![],
        precipitation: vec![],
        wind_u: vec![],
        wind_v: vec![],
        diurnal_range: vec![],
        cell_height: vec![],
    };
    for j in 0..RES {
        let z = (j as f64 + 0.5) * cell;
        let lat = latitude(z).to_degrees();
        let a = lat.abs();
        let summer = if lat >= 0.0 { 190.0 } else { 7.5 };
        for i in 0..RES {
            let land = i < RES / 2;
            let t = 27.0 - 45.0 * (a / 90.0) * (a / 90.0);
            g.temperature.push(flat(t, 0.15 * a, summer));
            g.humidity
                .push(flat((t * 0.6).clamp(1.0, 18.0), 2.0, summer));
            let p = if a < 10.0 {
                2_500.0
            } else if a < 35.0 {
                300.0
            } else if a < 65.0 {
                1_000.0
            } else {
                400.0
            };
            g.precipitation.push(flat(p, 0.3 * p, summer));
            let cmin = astro.min_cloud_cover(seam_distance(z));
            g.cloud_cover
                .push(flat((p / 3_000.0).clamp(0.05, 1.0).max(cmin), 0.0, 0.0));
            let u = if a < 30.0 {
                -5.0
            } else if a < 60.0 {
                7.0
            } else {
                -3.0
            };
            g.wind_u.push(flat(u, 1.0, summer));
            g.wind_v.push(flat(0.0, 0.0, 0.0));
            g.diurnal_range.push(if land { 12.0 } else { 3.0 });
            g.cell_height.push(if land { 300.0 } else { 0.0 });
        }
    }
    g
}

fn model() -> WeatherModel {
    let astro = AstroConfig::default();
    let m = WeatherModel {
        config: WeatherConfig::default(),
        key: 0x005e_ed0f_ea7e,
        climate: synthetic_climate(&astro),
        astro,
        atmosphere: AtmosphereConfig::default(),
        lapse_rate_c_per_m: 0.0065,
        calibration: None,
    };
    m.validate().unwrap();
    m
}

fn calibrated() -> WeatherModel {
    let mut m = model();
    m.calibration = Some(Calibration::compute(&m));
    m
}

fn fingerprint(m: &WeatherModel) -> u64 {
    let mut h = 0u64;
    for t in [0.3, 17.71, 400.05] {
        let st = m.state_at_days(t);
        for k in 0..64 {
            let (x, z) = ((k % 8) as f64 * 12_345.6, (k / 8) as f64 * 12_345.6);
            let w = st.sample(x, z);
            for v in [
                w.pressure_hpa,
                w.wind.0,
                w.wind.1,
                w.q,
                w.cover_low,
                w.cover_mid,
                w.cover_high,
                w.precip_mm_day,
                w.snow_share,
                w.cloud_base_m,
                w.cloud_top_m,
            ] {
                h = noise::mix(h ^ v.to_bits());
            }
        }
    }
    h
}

#[test]
fn deterministic() {
    let m = calibrated();
    assert_eq!(fingerprint(&m), fingerprint(&calibrated()));
}

/// The same bits on every platform (the CI runs it on Linux and Windows).
#[test]
fn golden_fingerprint() {
    let got = fingerprint(&calibrated());
    assert_eq!(got, GOLDEN, "weather changed: {got:#x}");
}

const GOLDEN: u64 = 0x5aef_fb38_efdd_3c53;

#[test]
fn noise_has_unit_spread() {
    let m = model();
    let st = m.state_at_days(3.3);
    let (mut s, mut s2, n) = (0.0, 0.0, 10_000);
    for k in 0..n {
        let x = (k % 100) as f64 * 997.0;
        let z = (k / 100) as f64 * 991.0;
        let v = st.advected(x, z, (3.0, 1.0), &m.config.detail_lattice_m, TAG_DETAIL);
        s += v;
        s2 += v * v;
    }
    let mean = s / n as f64;
    let sd = (s2 / n as f64 - mean * mean).sqrt();
    assert!(
        mean.abs() < 0.15 && (0.7..1.3).contains(&sd),
        "mean {mean}, sd {sd}"
    );
}

#[test]
fn point_matches_the_full_state() {
    let m = calibrated();
    for t in [1.1, 77.7, 300.3] {
        let st = m.state_at_days(t);
        for k in 0..30 {
            let (x, z) = (k as f64 * 3_217.0, k as f64 * 3_331.0);
            let (a, b) = (st.sample(x, z), m.point(t, x, z));
            assert!((a.pressure_hpa - b.pressure_hpa).abs() < 1e-9);
            assert!((a.cover_low - b.cover_low).abs() < 1e-9);
            assert!((a.precip_mm_day - b.precip_mm_day).abs() < 1e-9);
        }
    }
}

#[test]
fn convective_cells_mean_matches() {
    let m = model();
    let st = m.state_at_days(7.7);
    let n = 20_000;
    let mean = (0..n)
        .map(|k| {
            let (x, z) = ((k % 200) as f64 * 487.0, (k / 200) as f64 * 979.0);
            let v = st.advected(
                x,
                z,
                (2.0, 0.0),
                &[m.config.convective_lattice_m],
                TAG_CONVECTIVE,
            );
            smoothstep(-0.3, 1.2, v)
        })
        .sum::<f64>()
        / n as f64;
    assert!((mean - CELLS_MEAN).abs() < 0.05, "{mean}");
}

#[test]
fn systems_live_where_and_as_long_as_configured() {
    let m = model();
    let mut seen = 0;
    for t in [10.0, 50.0, 90.0, 130.0] {
        for s in m.systems_at(t) {
            let pop = &m.config.populations[s.population];
            let r = s.radius;
            assert!(r >= pop.radius_m[0] && r <= pop.radius_m[1]);
            assert!((0.0..=1.0).contains(&s.life_frac));
            seen += 1;
        }
    }
    let per_instant = seen as f64 / 4.0;
    assert!((10.0..80.0).contains(&per_instant), "{per_instant} systems");
}

#[test]
fn continuous_across_the_seam() {
    let m = calibrated();
    let st = m.state_at_days(42.42);
    for k in 0..100 {
        let v = k as f64 * 1_000.0 + 3.0;
        for (a, b) in [
            ((-0.01, v), (0.0, v)),
            ((99_999.99, v), (0.0, v)),
            ((v, -0.01), (v, 0.0)),
            ((v, 99_999.99), (v, 100_000.0)),
        ] {
            let (wa, wb) = (st.sample(a.0, a.1), st.sample(b.0, b.1));
            assert!(
                (wa.pressure_hpa - wb.pressure_hpa).abs() < 0.05,
                "{a:?} {b:?}"
            );
            assert!((wa.cover_low - wb.cover_low).abs() < 0.02, "{a:?} {b:?}");
            assert!(
                (wa.precip_mm_day - wb.precip_mm_day).abs() < 0.2,
                "{a:?} {b:?}"
            );
        }
        assert_eq!(st.sample(0.0, v), st.sample(100_000.0, v));
    }
}

#[test]
fn continuous_in_time() {
    let m = calibrated();
    // Across slot starts, phase restarts and births.
    for k in 0..400 {
        let t = k as f64 * 0.125 + 0.0001;
        let (a, b) = (m.state_at_days(t), m.state_at_days(t + 1e-5));
        for p in 0..20 {
            let (x, z) = (p as f64 * 4_937.0, p as f64 * 4_999.0 + 300.0);
            let (wa, wb) = (a.sample(x, z), b.sample(x, z));
            assert!((wa.pressure_hpa - wb.pressure_hpa).abs() < 0.01, "t {t}");
            assert!((wa.cover_low - wb.cover_low).abs() < 0.02, "t {t}");
            assert!((wa.cover_high - wb.cover_high).abs() < 0.02, "t {t}");
        }
    }
}

/// Over a year, the mean low cloud cover and precipitation of each latitude row come back to
/// the climate's.
#[test]
fn climatology_is_kept() {
    let m = calibrated();
    let cell = WORLD_SIZE_F64 / RES as f64;
    let times = 2_000;
    let mut cover = [0.0; RES];
    let mut rain = [0.0; RES];
    for k in 0..times {
        let t = k as f64 * 0.183_7;
        let st = m.state_at_days(t);
        for j in 0..RES {
            for i in 0..RES {
                let w = st.sample((i as f64 + 0.5) * cell, (j as f64 + 0.5) * cell);
                cover[j] += w.cover_low;
                rain[j] += w.precip_mm_day * YEAR;
            }
        }
    }
    let n = (times * RES) as f64;
    for j in 0..RES {
        let want_c: f64 = (0..RES)
            .map(|i| m.climate.cloud_cover[j * RES + i].x0)
            .sum::<f64>()
            / RES as f64;
        let want_p: f64 = (0..RES)
            .map(|i| m.climate.precipitation[j * RES + i].x0)
            .sum::<f64>()
            / RES as f64;
        let (c, p) = (cover[j] / n, rain[j] / n);
        assert!(
            (c - want_c).abs() < 0.08,
            "row {j}: cover {c:.3}, climate {want_c:.3}"
        );
        assert!(
            (p / want_p - 1.0).abs() < 0.25,
            "row {j}: precipitation {p:.0}, climate {want_p:.0}"
        );
    }
}
