//! Loading order of the columns around a moving point (server sends, client meshing): the
//! nearest first, those ahead before those on the sides, and those on the sides before those
//! behind. "Ahead" is the direction of the motion, or of the gaze when it stands still.
//!
//! A column at distance `d` (in columns) and angle `θ` from the direction counts as
//! `near + (d − near) · (1 + weight · (1 − cos θ))` columns away, beyond `near`: with
//! `weight` 1, a column on the side waits for those ahead up to twice as far, one behind for
//! those up to three times as far. Within `near`, the distance alone (the ground under the
//! feet first, whatever the direction).
//!
//! Directions are rounded to [`SECTORS`] sectors, with a margin before changing sector
//! ([`Steer`]): an order is computed again only when the direction really turns.

use serde::{Deserialize, Serialize};

use crate::fmath::DetMath;

/// Sectors of the directions (22.5° each).
pub const SECTORS: u8 = 16;

/// How strongly the direction orders the loading (server and client configuration).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ahead {
    /// 0: nearest first all around (no direction); 1: a column on the side counts twice as
    /// far as one ahead, behind three times.
    pub weight: f64,
    /// Within this distance, the distance alone, m.
    pub near_m: f64,
    /// Below this horizontal speed the gaze gives the direction, m/s.
    pub moving_m_s: f64,
}

impl Default for Ahead {
    fn default() -> Self {
        Self {
            weight: 1.0,
            near_m: 64.0,
            moving_m_s: 2.0,
        }
    }
}

/// Unit vector `(x, z)` of the middle of sector `s`.
pub fn sector_dir(s: u8) -> (f64, f64) {
    let a = std::f64::consts::TAU * f64::from(s) / f64::from(SECTORS);
    let (s, c) = a.det_sin_cos();
    (c, s)
}

/// Angle of `(x, z)` in sectors, in `[0, SECTORS)` (not rounded).
fn sectors_of(x: f64, z: f64) -> f64 {
    (z.det_atan2(x) / std::f64::consts::TAU * f64::from(SECTORS)).rem_euclid(f64::from(SECTORS))
}

/// Unit vector `(x, z)` ahead of a gaze of heading `yaw` (radians; 0 looks to −z, π/2 to +x).
pub fn yaw_dir(yaw: f64) -> (f64, f64) {
    let (s, c) = yaw.det_sin_cos();
    (s, -c)
}

/// The sector followed, changed only once the direction leaves it by more than a margin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steer {
    pub sector: Option<u8>,
}

/// Margin beyond the half-width of a sector before changing, in sectors.
const MARGIN: f64 = 0.15;

impl Steer {
    /// Follows direction `(x, z)` (any length; 0: no direction); true if the sector changed.
    pub fn follow(&mut self, x: f64, z: f64) -> bool {
        let next = if x == 0.0 && z == 0.0 {
            None
        } else {
            let a = sectors_of(x, z);
            match self.sector {
                Some(s) => {
                    let n = f64::from(SECTORS);
                    let off = (a - f64::from(s) + n / 2.0).rem_euclid(n) - n / 2.0;
                    if off.abs() <= 0.5 + MARGIN {
                        Some(s)
                    } else {
                        Some((a.round() as u32 % u32::from(SECTORS)) as u8)
                    }
                }
                None => Some((a.round() as u32 % u32::from(SECTORS)) as u8),
            }
        };
        let changed = next != self.sector;
        self.sector = next;
        changed
    }
}

/// Order key of the column at offset `(dx, dz)` columns of `column_m` metres, for the
/// direction of sector `sector` (`None`: nearest first). Smaller goes first; equal distances
/// keep a fixed order.
pub fn key(
    dx: i32,
    dz: i32,
    sector: Option<u8>,
    ahead: &Ahead,
    column_m: f64,
) -> (u64, i64, i32, i32) {
    let d2 = i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz);
    let d = (d2 as f64).sqrt();
    let eff = match sector {
        Some(s) if ahead.weight > 0.0 && d > 0.0 => {
            let near = ahead.near_m / column_m;
            if d <= near {
                d
            } else {
                let (ux, uz) = sector_dir(s);
                let cos = (f64::from(dx) * ux + f64::from(dz) * uz) / d;
                near + (d - near) * (1.0 + ahead.weight * (1.0 - cos))
            }
        }
        _ => d,
    };
    ((eff * 1_024.0) as u64, d2, dz, dx)
}

/// Sorts column offsets in loading order (see the module).
pub fn sort(offsets: &mut [(i32, i32)], sector: Option<u8>, ahead: &Ahead, column_m: f64) {
    offsets.sort_by_cached_key(|&(dx, dz)| key(dx, dz, sector, ahead, column_m));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc(r: i32) -> Vec<(i32, i32)> {
        (-r..=r)
            .flat_map(|dz| (-r..=r).map(move |dx| (dx, dz)))
            .filter(|&(dx, dz)| dx * dx + dz * dz <= r * r)
            .collect()
    }

    fn rank(v: &[(i32, i32)], o: (i32, i32)) -> usize {
        v.iter().position(|&p| p == o).unwrap()
    }

    #[test]
    fn without_a_direction_the_nearest_go_first() {
        let mut v = disc(20);
        sort(&mut v, None, &Ahead::default(), 32.0);
        let d2 = |&(x, z): &(i32, i32)| x * x + z * z;
        assert!(v.windows(2).all(|w| d2(&w[0]) <= d2(&w[1])));
    }

    #[test]
    fn ahead_before_the_sides_before_behind() {
        let mut v = disc(40);
        // Sector 0 points to +x.
        sort(&mut v, Some(0), &Ahead::default(), 32.0);
        let (ahead, side, behind) = (rank(&v, (30, 0)), rank(&v, (0, 30)), rank(&v, (-30, 0)));
        assert!(ahead < side && side < behind, "{ahead} {side} {behind}");
        // A column on the side waits for those ahead up to twice as far (beyond `near`).
        assert!(rank(&v, (0, 12)) > rank(&v, (20, 0)));
        assert!(rank(&v, (0, 12)) < rank(&v, (24, 0)));
        // The ground around the point first, whatever the direction.
        assert!(rank(&v, (-2, 0)) < rank(&v, (5, 0)));
        // Every column is there once.
        assert_eq!(v.len(), disc(40).len());
    }

    #[test]
    fn the_sector_changes_only_beyond_its_margin() {
        let mut s = Steer::default();
        assert!(s.follow(1.0, 0.0));
        assert_eq!(s.sector, Some(0));
        // 15° off: still sector 0 (half a sector is 11.25°, the margin brings it to 14.6°).
        let a = 14.0_f64.to_radians();
        assert!(!s.follow(a.det_cos(), a.det_sin()));
        let a = 16.0_f64.to_radians();
        assert!(s.follow(a.det_cos(), a.det_sin()));
        assert_eq!(s.sector, Some(1));
        // Across angle 0: sector 15.
        let a = (-30.0_f64).to_radians();
        assert!(s.follow(a.det_cos(), a.det_sin()));
        assert_eq!(s.sector, Some(15));
        assert!(s.follow(0.0, 0.0));
        assert_eq!(s.sector, None);
    }

    #[test]
    fn the_gaze_looks_where_the_walk_goes() {
        // Heading 0 walks to −z, π/2 to +x (`nascio_physics`, `wish`).
        let (x, z) = yaw_dir(0.0);
        assert!(x.abs() < 1e-9 && (z + 1.0).abs() < 1e-9);
        let (x, z) = yaw_dir(std::f64::consts::FRAC_PI_2);
        assert!((x - 1.0).abs() < 1e-9 && z.abs() < 1e-9);
    }
}
