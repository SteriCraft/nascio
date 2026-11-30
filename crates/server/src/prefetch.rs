//! Columns built ahead, while no player waits for one ([`ColumnCache::idle`]):
//! - around the spawn sites (`prefetch_spawn_m`), once at start, into the disk cache: the
//!   first players to arrive there find them built, after a restart too;
//! - ahead of the players moving fast (`prefetch_speed`): the columns of their full ring
//!   around where they will be in `prefetch_ahead_s` seconds, into the memory cache.
//!
//! At most half the builders work for it at once: a column asked by a player waits for one
//! build at most.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nascio_core::consts::{CHUNK_SIZE, WORLD_SIZE_F64};
use nascio_core::torus;
use nascio_protocol::far::{self, FULL};
use tokio::task::JoinSet;

use crate::columns::wrap_column;
use crate::net::Shared;

/// Columns queued ahead of the players at most (the newest wins).
const MAX_AHEAD: usize = 4_096;

/// Column of a world position.
fn column_of(x: f64, z: f64) -> (i32, i32) {
    let cs = f64::from(CHUNK_SIZE);
    wrap_column(
        (x.rem_euclid(WORLD_SIZE_F64) / cs).floor() as i32,
        (z.rem_euclid(WORLD_SIZE_F64) / cs).floor() as i32,
    )
}

/// The columns within `radius_m` of column `c`, at their ring's level, closest first.
fn around(c: (i32, i32), radius_m: u32, rings: &[far::Ring]) -> Vec<(i32, i32, u8)> {
    let r = radius_m.div_ceil(CHUNK_SIZE as u32) as i32;
    let mut out: Vec<(i32, (i32, i32, u8))> = Vec::new();
    for dz in -r..=r {
        for dx in -r..=r {
            let d2 = dx * dx + dz * dz;
            if d2 > r * r {
                continue;
            }
            if let Some(level) = far::level_of(rings, dx, dz) {
                let (x, z) = wrap_column(c.0 + dx, c.1 + dz);
                out.push((d2, (x, z, level)));
            }
        }
    }
    out.sort_unstable();
    out.into_iter().map(|e| e.1).collect()
}

/// Runs until the server stops.
pub async fn run(shared: Arc<Shared>) {
    let cfg = &shared.cfg;
    let cache = shared.cache.clone();
    let workers = (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).max(1);
    // Around the spawn sites, each site in turn, closest columns first.
    let mut sites: VecDeque<(i32, i32, u8)> = VecDeque::new();
    if cfg.prefetch_spawn_m > 0 {
        let points: Vec<_> = shared
            .spawns
            .fixed
            .into_iter()
            .chain(shared.spawns.sites.iter().copied())
            .collect();
        let rings: Vec<Vec<(i32, i32, u8)>> = points
            .iter()
            .map(|p| {
                around(
                    column_of(f64::from(p.x), f64::from(p.z)),
                    cfg.prefetch_spawn_m.min(cfg.chunk_radius_m),
                    &cfg.rings,
                )
            })
            .collect();
        let mut seen = BTreeSet::new();
        let longest = rings.iter().map(Vec::len).max().unwrap_or(0);
        for i in 0..longest {
            for r in &rings {
                if let Some(&k) = r.get(i)
                    && seen.insert(k)
                {
                    sites.push_back(k);
                }
            }
        }
    }
    let total = sites.len();
    let started = Instant::now();
    let mut announced = total == 0;
    let mut ahead: VecDeque<(i32, i32, u8)> = VecDeque::new();
    // Last position of each player and when it was seen.
    let mut last: BTreeMap<u32, ([f64; 3], Instant)> = BTreeMap::new();
    let mut scanned = Instant::now();
    let mut flight: JoinSet<anyhow::Result<bool>> = JoinSet::new();
    let full_radius = cfg
        .rings
        .iter()
        .find(|r| r.cell == FULL)
        .map_or(0, |r| r.until_m);
    loop {
        if shared.cache.disk_bytes().is_none() && cfg.disk_cache_mb > 0 {
            // The server stopped (its disk cache is closed).
            return;
        }
        tokio::select! {
            Some(done) = flight.join_next(), if !flight.is_empty() => {
                if let Ok(Ok(true)) = done {
                    shared.prefetched.fetch_add(1, Ordering::Relaxed);
                }
                continue;
            }
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
        // Ahead of the players moving fast, once a second.
        if cfg.prefetch_speed > 0.0 && scanned.elapsed() >= Duration::from_secs(1) {
            scanned = Instant::now();
            let now = Instant::now();
            let players: Vec<(u32, [f64; 3])> = shared
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .map(|s| {
                    let pos = s.link.view.lock().unwrap_or_else(|e| e.into_inner()).pos;
                    (s.id, pos)
                })
                .collect();
            let mut fresh = Vec::new();
            for &(id, pos) in &players {
                if let Some((before, at)) = last.get(&id) {
                    let dt = (now - *at).as_secs_f64().max(1e-3);
                    let vx = torus::delta_f64(before[0], pos[0]) / dt;
                    let vz = torus::delta_f64(before[2], pos[2]) / dt;
                    if vx.hypot(vz) > cfg.prefetch_speed {
                        let t = cfg.prefetch_ahead_s;
                        let target = column_of(pos[0] + vx * t, pos[2] + vz * t);
                        let here = column_of(pos[0], pos[2]);
                        let r = full_radius.div_ceil(CHUNK_SIZE as u32) as i32;
                        // The full columns there that are not full columns here.
                        fresh.extend(around(target, full_radius, &cfg.rings).into_iter().filter(
                            |&(x, z, _)| {
                                let dx = torus::delta_chunks(here.0, x);
                                let dz = torus::delta_chunks(here.1, z);
                                dx * dx + dz * dz > r * r
                            },
                        ));
                    }
                }
                last.insert(id, (pos, now));
            }
            last.retain(|id, _| players.iter().any(|p| p.0 == *id));
            if !fresh.is_empty() {
                fresh.truncate(MAX_AHEAD);
                ahead = fresh.into();
            }
        }
        while flight.len() < workers && cache.idle() {
            if let Some((x, z, level)) = ahead.pop_front() {
                if cache.in_memory(x, z, level) {
                    continue;
                }
                let cache = cache.clone();
                flight.spawn(async move {
                    if level == FULL {
                        cache.get_built(x, z).await?;
                    } else {
                        cache.get_far_built(x, z, level).await?;
                    }
                    Ok(true)
                });
            } else if let Some((x, z, level)) = sites.pop_front() {
                let cache = cache.clone();
                flight.spawn(async move { cache.warm(x, z, level).await });
            } else {
                break;
            }
        }
        if !announced && sites.is_empty() && flight.is_empty() {
            announced = true;
            crate::say!(
                "spawn sites ready: {total} columns checked in {:.0} s",
                started.elapsed().as_secs_f64()
            );
        }
    }
}
