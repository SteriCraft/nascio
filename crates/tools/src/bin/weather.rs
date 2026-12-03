//! Weather tools (spec §4.7): animations of the whole world and a climatology check.
//!
//! ```text
//! cargo run -p nascio-tools --release --bin weather -- animate out/world-nascio_dev_2026 --day 100 --days 4 --step-hours 2
//! cargo run -p nascio-tools --release --bin weather -- climatology out/world-nascio_dev_2026
//! cargo run -p nascio-tools --release --bin weather -- probe out/world-nascio_dev_2026 --x 33500 --z 37500
//! ```
//!
//! The weather is computed from the reduced climate of `WorldSky`, exactly as a client would.

// Tool output (colours, statistics): platform maths is fine here.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{Parser, Subcommand};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbImage, RgbaImage};
use nascio_core::astro::sky_light;
use nascio_core::consts::{SECONDS_PER_DAY, WORLD_SIZE_F64};
use nascio_core::time::GameTime;
use nascio_weather::{Calibration, Weather, WeatherModel};
use nascio_worldgen::plot::{Canvas, rgb};
use nascio_worldgen::world_io::World;
use rayon::prelude::*;

#[derive(Parser)]
#[command(name = "weather", about = "Nascio weather tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Maps of the whole world over a few days: GIF, frames and a contact sheet.
    Animate {
        world: PathBuf,
        /// First day of the year.
        #[arg(long, default_value_t = 100.0)]
        day: f64,
        /// Game days shown.
        #[arg(long, default_value_t = 4.0)]
        days: f64,
        /// Game hours between frames.
        #[arg(long, default_value_t = 2.0)]
        step_hours: f64,
        /// Side of one map, pixels.
        #[arg(long, default_value_t = 400)]
        size: u32,
        /// Frames kept on the contact sheet (evenly spread).
        #[arg(long, default_value_t = 16)]
        sheet: usize,
        #[arg(long, default_value = "out/weather")]
        out: PathBuf,
    },
    /// Mean cover and precipitation of the weather over a year against the climate's.
    Climatology {
        world: PathBuf,
        /// Instants sampled over the year.
        #[arg(long, default_value_t = 600)]
        times: usize,
        #[arg(long, default_value = "out/weather")]
        out: PathBuf,
    },
    /// The weather on a grid around a point, as the viewer sees it at `--day` and `--hour`
    /// this game year: cover, cloud base and top, convective share, precipitation.
    Probe {
        world: PathBuf,
        #[arg(long)]
        x: f64,
        #[arg(long)]
        z: f64,
        #[arg(long, default_value_t = 100.0)]
        day: f64,
        /// Local solar hour at the point.
        #[arg(long, default_value_t = 12.0)]
        hour: f64,
        /// Points per side of the grid.
        #[arg(long, default_value_t = 5)]
        n: usize,
        /// Spacing of the grid, m.
        #[arg(long, default_value_t = 2000.0)]
        step: f64,
    },
    /// Size and build time of `WorldSky` (weather calibration included), without then with the
    /// calibration cache of `cache`.
    Sky {
        world: PathBuf,
        #[arg(long, default_value = "out/weather/cache")]
        cache: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Animate {
            world,
            day,
            days,
            step_hours,
            size,
            sheet,
            out,
        } => animate(&world, day, days, step_hours, size, sheet, &out),
        Command::Climatology { world, times, out } => climatology(&world, times, &out),
        Command::Sky { world, cache } => sky(&world, &cache),
        Command::Probe {
            world,
            x,
            z,
            day,
            hour,
            n,
            step,
        } => probe(&world, x, z, day, hour, n, step),
    }
}

/// Prints the weather on an `n` × `n` grid centred on (x, z): the instant is the viewer's for
/// a fixed day and hour (`sky::instant`), in the current game year.
fn probe(
    dir: &Path,
    x: f64,
    z: f64,
    day: f64,
    hour: f64,
    n: usize,
    step: f64,
) -> anyhow::Result<()> {
    let (world, model) = load(dir)?;
    let year = world.config.clock.now().year() as f64;
    let frac = (hour / 24.0 - x.rem_euclid(WORLD_SIZE_F64) / WORLD_SIZE_F64).rem_euclid(1.0);
    let t = year * 365.0 + day.floor() + frac;
    let st = model.state_at_days(t);
    println!("t = {t:.4} days; low/mid/high cover, base–top (m), convective, mm/day, snow");
    let half = (n as f64 - 1.0) / 2.0;
    for j in 0..n {
        for i in 0..n {
            let (px, pz) = (x + (i as f64 - half) * step, z + (j as f64 - half) * step);
            let w = st.sample(px.rem_euclid(WORLD_SIZE_F64), pz.rem_euclid(WORLD_SIZE_F64));
            println!(
                "{px:>8.0} {pz:>8.0}  {:.2} {:.2} {:.2}  {:>5.0}–{:<5.0} {:.2}  {:>5.1} {:.2}",
                w.cover_low,
                w.cover_mid,
                w.cover_high,
                w.cloud_base_m,
                w.cloud_top_m,
                w.convective,
                w.precip_mm_day,
                w.snow_share
            );
        }
    }
    Ok(())
}

fn sky(dir: &Path, cache: &Path) -> anyhow::Result<()> {
    let world = World::load(dir)?;
    let gen_cfg = nascio_voxel::GenConfig::load(None, false)?;
    let terrain = nascio_voxel::Terrain::from_world(&world, gen_cfg.voxel)?;
    let _ = std::fs::remove_file(cache.join(nascio_protocol::sky::WEATHER_CACHE));
    for pass in ["no cache", "cache"] {
        let t0 = Instant::now();
        let bytes = nascio_server::horizon::world_sky(&world, &terrain, Some(cache))?;
        println!(
            "WorldSky ({pass}): {} KB in {:.2} s",
            bytes.len() >> 10,
            t0.elapsed().as_secs_f64()
        );
    }
    Ok(())
}

/// The weather model of a world, from its reduced climate (as a client gets it), calibrated.
fn load(dir: &Path) -> anyhow::Result<(World, WeatherModel)> {
    let world = World::load(dir)?;
    let climate = nascio_server::horizon::reduced_climate(&world)?.decode()?;
    let c = &world.config;
    let mut model = WeatherModel {
        config: c.weather.clone(),
        key: c.seed.weather_key(),
        climate: climate.weather_grid(),
        astro: c.astro,
        atmosphere: c.atmosphere,
        lapse_rate_c_per_m: c.climate.lapse_rate_c_per_m,
        calibration: None,
    };
    model.validate().map_err(anyhow::Error::msg)?;
    let t0 = Instant::now();
    model.calibration = Some(Calibration::compute(&model));
    println!("calibration: {:.2} s", t0.elapsed().as_secs_f64());
    Ok((world, model))
}

/// Ground colour of the map: sea by depth, land by height.
fn ground(world: &World, size: u32) -> anyhow::Result<Vec<[f32; 3]>> {
    let e = world
        .layer("elevation")
        .ok_or_else(|| anyhow::anyhow!("no elevation layer"))?;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let i = ((px as f64 + 0.5) / size as f64 * e.width as f64) as usize;
            let j = ((py as f64 + 0.5) / size as f64 * e.height as f64) as usize;
            let h = e
                .data
                .get_f64(j.min(e.height - 1) * e.width + i.min(e.width - 1));
            let c = if h < 0.0 {
                let d = (-h / 2_000.0).min(1.0) as f32;
                lerp3([0.16, 0.32, 0.45], [0.04, 0.10, 0.22], d)
            } else if h < 1_200.0 {
                lerp3([0.33, 0.47, 0.27], [0.55, 0.50, 0.36], (h / 1_200.0) as f32)
            } else {
                lerp3(
                    [0.55, 0.50, 0.36],
                    [0.85, 0.85, 0.85],
                    ((h - 1_200.0) / 2_000.0).min(1.0) as f32,
                )
            };
            out.push(c);
        }
    }
    Ok(out)
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
}

fn to_u8(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Precipitation colour scale (0.5 to 100 mm per game day, logarithmic), radar-like.
fn precip_colour(p: f64, snow: f64) -> Option<[f32; 3]> {
    if p < 0.5 {
        return None;
    }
    let t = ((p / 0.5).log10() / 2.3).clamp(0.0, 1.0) as f32;
    let rain = if t < 0.5 {
        lerp3([0.35, 0.65, 1.0], [0.1, 0.85, 0.2], t * 2.0)
    } else {
        lerp3([1.0, 0.9, 0.1], [0.9, 0.1, 0.1], (t - 0.5) * 2.0)
    };
    let snowc = lerp3([0.85, 0.75, 1.0], [0.75, 0.2, 0.95], t);
    Some(lerp3(rain, snowc, snow as f32))
}

/// One frame: satellite view (left) and precipitation with isobars (right).
fn frame(model: &WeatherModel, base: &[[f32; 3]], size: u32, t_days: f64) -> RgbImage {
    let st = model.state_at_days(t_days);
    let time = GameTime::from_seconds(t_days * SECONDS_PER_DAY);
    let px = WORLD_SIZE_F64 / size as f64;
    let n = size as usize;
    let samples: Vec<(Weather, f64)> = (0..n * n)
        .into_par_iter()
        .map(|k| {
            let (x, z) = (
                (k % n) as f64 * px + px / 2.0,
                (k / n) as f64 * px + px / 2.0,
            );
            let sun = model.astro.sun(time, x, z);
            (st.sample(x, z), sky_light(sun.visible_elevation))
        })
        .collect();
    let header = 16;
    let mut canvas = Canvas::new(2 * size + 4, size + header, rgb([20, 20, 24]));
    for (k, (w, light)) in samples.iter().enumerate() {
        let (x, y) = ((k % n) as i32, (k / n) as i32 + header as i32);
        // Satellite: ground, then low, mid and high clouds; night dimmed.
        let mut c = base[k].map(|v| v * 0.8);
        let grey = 0.95 - 0.35 * (w.precip_mm_day / 20.0).min(1.0) as f32;
        let low = lerp3([grey * 0.9; 3], [1.0; 3], w.convective as f32);
        c = lerp3(c, low, (0.9 * w.cover_low) as f32);
        c = lerp3(c, [0.85, 0.86, 0.9], (0.6 * w.cover_mid) as f32);
        c = lerp3(c, [0.92, 0.95, 1.0], (0.5 * w.cover_high) as f32);
        let l = (0.25 + 0.75 * light) as f32;
        canvas.put(x, y, rgb(to_u8(c.map(|v| v * l))));
        // Precipitation over a muted map.
        let g = base[k].map(|v| 0.15 + 0.35 * v);
        let p = precip_colour(w.precip_mm_day, w.snow_share).unwrap_or(g);
        canvas.put(x + size as i32 + 4, y, rgb(to_u8(p)));
    }
    // Isobars every 4 hPa on the right map.
    let band = |p: f64| ((p - 1013.25) / 4.0).floor() as i64;
    for k in 0..n * n {
        let (i, j) = (k % n, k / n);
        let b = band(samples[k].0.pressure_hpa);
        let right = band(samples[j * n + (i + 1) % n].0.pressure_hpa);
        let down = band(samples[((j + 1) % n) * n + i].0.pressure_hpa);
        if b != right || b != down {
            let c = if b < 0 { [255, 255, 255] } else { [40, 40, 40] };
            canvas.put(i as i32 + size as i32 + 4, j as i32 + header as i32, rgb(c));
        }
    }
    let day = t_days.rem_euclid(365.0);
    let label = format!(
        "day {:.0}  {:02}:{:02} at x=0   systems {}",
        day.floor(),
        (day.fract() * 24.0).floor(),
        ((day.fract() * 24.0).fract() * 60.0).floor(),
        st.systems.len()
    );
    canvas.text(4, 4, &label, 1, rgb([230, 230, 230]));
    canvas.img
}

fn animate(
    dir: &Path,
    day: f64,
    days: f64,
    step_hours: f64,
    size: u32,
    sheet: usize,
    out: &Path,
) -> anyhow::Result<()> {
    let (world, model) = load(dir)?;
    let base = ground(&world, size)?;
    let frames_dir = out.join("frames");
    std::fs::create_dir_all(&frames_dir)?;
    let count = (days * 24.0 / step_hours).round() as usize;
    let t0 = Instant::now();
    let mut images = Vec::with_capacity(count);
    for f in 0..count {
        let t = day + f as f64 * step_hours / 24.0;
        let img = frame(&model, &base, size, t);
        img.save(frames_dir.join(format!("f{f:03}.png")))?;
        images.push(img);
    }
    println!(
        "{count} frames of {}×{}: {:.2} s",
        2 * size + 4,
        size + 16,
        t0.elapsed().as_secs_f64()
    );

    // Animated GIF.
    let file = std::fs::File::create(out.join("weather.gif"))?;
    let mut enc = GifEncoder::new_with_speed(file, 10);
    enc.set_repeat(Repeat::Infinite)?;
    for img in &images {
        let rgba = RgbaImage::from_fn(img.width(), img.height(), |x, y| {
            let p = img.get_pixel(x, y).0;
            image::Rgba([p[0], p[1], p[2], 255])
        });
        enc.encode_frame(Frame::from_parts(
            rgba,
            0,
            0,
            Delay::from_numer_denom_ms(200, 1),
        ))?;
    }
    drop(enc);

    // Contact sheet: `sheet` frames at half size, 2 per row.
    let picks: Vec<usize> = (0..sheet.min(count))
        .map(|k| k * count / sheet.min(count))
        .collect();
    let (w, h) = (images[0].width() / 2, images[0].height() / 2);
    let cols = 2u32;
    let rows = (picks.len() as u32).div_ceil(cols);
    let mut s = RgbImage::from_pixel(cols * (w + 4), rows * (h + 4), image::Rgb([0, 0, 0]));
    for (k, &f) in picks.iter().enumerate() {
        let small =
            image::imageops::resize(&images[f], w, h, image::imageops::FilterType::Triangle);
        let (ox, oy) = ((k as u32 % cols) * (w + 4), (k as u32 / cols) * (h + 4));
        image::imageops::overlay(&mut s, &small, i64::from(ox), i64::from(oy));
    }
    s.save(out.join("sheet.png"))?;
    println!("written to {}", out.display());
    Ok(())
}

fn climatology(dir: &Path, times: usize, out: &Path) -> anyhow::Result<()> {
    let (_world, model) = load(dir)?;
    let res = model.climate.res;
    let cell = WORLD_SIZE_F64 / res as f64;
    let t0 = Instant::now();
    let per_time: Vec<Vec<(f32, f32, f32)>> = (0..times)
        .into_par_iter()
        .map(|k| {
            let t = k as f64 * 365.0 / times as f64 + 0.37 * k as f64 % 1.0;
            let st = model.state_at_days(t);
            (0..res * res)
                .map(|c| {
                    let (x, z) = (
                        (c % res) as f64 * cell + cell / 2.0,
                        (c / res) as f64 * cell + cell / 2.0,
                    );
                    let w = st.sample(x, z);
                    (
                        w.cover_low as f32,
                        (w.precip_mm_day * 365.0) as f32,
                        f32::from(u8::from(w.precip_mm_day > 0.0)),
                    )
                })
                .collect()
        })
        .collect();
    let secs = t0.elapsed().as_secs_f64();
    println!(
        "{} samples in {:.2} s ({:.2} µs each)",
        times * res * res,
        secs,
        secs * 1e6 / (times * res * res) as f64
    );
    let n = times as f64;
    let mut cover = vec![0.0; res * res];
    let mut rain = vec![0.0; res * res];
    let mut wet = vec![0.0; res * res];
    for v in &per_time {
        for (c, s) in v.iter().enumerate() {
            cover[c] += f64::from(s.0) / n;
            rain[c] += f64::from(s.1) / n;
            wet[c] += f64::from(s.2) / n;
        }
    }
    let want_c: Vec<f64> = model.climate.cloud_cover.iter().map(|h| h.x0).collect();
    let want_p: Vec<f64> = model
        .climate
        .precipitation
        .iter()
        .map(|h| h.x0.max(0.0))
        .collect();
    let mut errs_c: Vec<f64> = (0..res * res).map(|c| cover[c] - want_c[c]).collect();
    let mut ratios: Vec<f64> = (0..res * res)
        .filter(|&c| want_p[c] > 50.0)
        .map(|c| rain[c] / want_p[c])
        .collect();
    errs_c.sort_by(f64::total_cmp);
    ratios.sort_by(f64::total_cmp);
    let pct = |v: &[f64], p: f64| v[((v.len() - 1) as f64 * p) as usize];
    println!(
        "low cover − climate: p5 {:+.3}  median {:+.3}  p95 {:+.3}",
        pct(&errs_c, 0.05),
        pct(&errs_c, 0.5),
        pct(&errs_c, 0.95)
    );
    println!(
        "precipitation / climate (cells > 50 mm): p5 {:.2}  median {:.2}  p95 {:.2}",
        pct(&ratios, 0.05),
        pct(&ratios, 0.5),
        pct(&ratios, 0.95)
    );
    let within = ratios.iter().filter(|&&r| (r - 1.0).abs() < 0.2).count();
    println!(
        "cells within ±20 %: {:.0} %",
        100.0 * within as f64 / ratios.len() as f64
    );
    let total_w: f64 = rain.iter().sum();
    let total_c: f64 = want_p.iter().sum();
    println!("world total: weather / climate = {:.3}", total_w / total_c);

    // Maps: climate precipitation, weather precipitation, ratio, wet time share.
    let s = res as u32 * 3;
    let mut canvas = Canvas::new(4 * s + 12, s + 16, rgb([20, 20, 24]));
    let pmax = 3_000.0;
    for c in 0..res * res {
        let (i, j) = ((c % res) as i32 * 3, (c / res) as i32 * 3 + 16);
        let pc = |p: f64| {
            let t = (p / pmax).min(1.0) as f32;
            rgb(to_u8(lerp3([0.95, 0.9, 0.7], [0.05, 0.2, 0.6], t)))
        };
        let ratio = if want_p[c] > 50.0 {
            rain[c] / want_p[c]
        } else {
            1.0
        };
        let r = ((ratio - 1.0) / 0.5).clamp(-1.0, 1.0) as f32;
        let rc = if r < 0.0 {
            lerp3([0.95, 0.95, 0.95], [0.8, 0.3, 0.1], -r)
        } else {
            lerp3([0.95, 0.95, 0.95], [0.1, 0.3, 0.8], r)
        };
        let wc = lerp3(
            [0.1, 0.1, 0.1],
            [0.6, 0.9, 1.0],
            (wet[c] / 0.6).min(1.0) as f32,
        );
        for d in 0..9 {
            let (dx, dy) = (d % 3, d / 3);
            canvas.put(i + dx, j + dy, pc(want_p[c]));
            canvas.put(i + dx + s as i32 + 4, j + dy, pc(rain[c]));
            canvas.put(i + dx + 2 * (s as i32 + 4), j + dy, rgb(to_u8(rc)));
            canvas.put(i + dx + 3 * (s as i32 + 4), j + dy, rgb(to_u8(wc)));
        }
    }
    canvas.text(4, 4, "climate precipitation", 1, rgb([230, 230, 230]));
    canvas.text(
        s as i32 + 8,
        4,
        "weather precipitation",
        1,
        rgb([230, 230, 230]),
    );
    canvas.text(2 * s as i32 + 12, 4, "ratio", 1, rgb([230, 230, 230]));
    canvas.text(3 * s as i32 + 16, 4, "wet time", 1, rgb([230, 230, 230]));
    canvas.save(&out.join("climatology.png"))?;
    println!("written to {}", out.join("climatology.png").display());
    Ok(())
}
