//! River water in the chunks: the rivers of the final hydrology as meandering splines, with a
//! game gauge, a channel carved under a surface that never rises downstream, flat banks and a
//! valley of bounded side slope (audit M7, anomalies b and d; decision of 2026-11-17).
//!
//! - **Network.** Water from `min_width_m` (physical width) on; downstream of a water cell
//!   every land cell keeps water down to its lake or the sea. Cells under permanent ice
//!   (`frozen`) carry no water: a river starts below its glacier.
//! - **Gauge.** Game gauge (default): width and depth by Strahler order of the water network
//!   (`order_width_m`, `order_depth_m`, the last entry for higher orders), so that rivers
//!   need bridges and carry boats whatever the size of the world. Physical gauge (option): the
//!   `river_width` and `river_depth` layers (hydraulic geometry, < 1 m deep in a 100 km world).
//! - **Surface.** The surface of a cell starts at its ground height, is capped by its upstream
//!   cells (never rises downstream) and is at least the level of the lake or sea it reaches;
//!   it is interpolated along the trace and rounded to whole blocks.
//! - **Trace.** Chains of cells follow the main stem (highest order, then widest). The cell
//!   centres, smoothed (`smooth_passes`), are joined by a Catmull-Rom spline, the valley axis.
//!   Meanders (decision of 2026-12-01) cut it into bends of random length (wavelength drawn in
//!   `meander_wavelength` widths), each a sine-generated curve with a Kinoshita skew whose
//!   angle is set per inflection point by the river's maturity (setting and size, from
//!   `meander_angle_deg[0]` to `[1]`, spread by `meander_jitter` and swung slowly along the
//!   river by `meander_swing`); the part due to maturity fades out on steep reaches (gradient
//!   from `meander_flat` to `meander_steep`). Loops may turn back up the
//!   valley. Bends are flattened beyond `meander_max_amplitude` widths, inside sharp valley
//!   bends, and where the river would touch itself. A tributary ends exactly on the
//!   meandering main stem; its own meanders fade out over its last wavelength.
//! - **Profile.** Inside the channel the ground is lowered under the water (parabolic profile,
//!   at least one block); the banks (`bank_m`) are level with the water; beyond them the ground
//!   stays within `valley_slope` (m/m) of the water level up to `valley_height_m` above or
//!   below it: no vertical canyons, no dykes.

use nascio_core::consts::WORLD_SIZE_F64;
use nascio_core::fmath::DetMath;
use nascio_core::torus::{delta_f64, wrap_f64};
use nascio_world::erosion::flow::{D8, NO_DIR};
use nascio_world::grid::PeriodicGrid;
use nascio_world::rng::mix64;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Width and depth of the rivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gauge {
    /// By Strahler order (game gauge).
    Game,
    /// The hydraulic geometry of the world layers.
    Physical,
}

/// Parameters of the river water.
#[derive(Clone, Debug)]
pub struct RiverParams {
    pub min_width_m: f64,
    pub bank_m: f64,
    pub smooth_passes: usize,
    pub gauge: Gauge,
    pub min_order: u8,
    pub order_width_m: Vec<f64>,
    pub order_depth_m: Vec<f64>,
    /// Valley wavelength of the meanders, in channel widths, drawn per pair of bends.
    pub meander_wavelength: [f64; 2],
    /// Heading deviation at the inflection points, degrees: young river (kept on steep
    /// reaches), mature river.
    pub meander_angle_deg: [f64; 2],
    /// Random spread of that angle per inflection point (fraction).
    pub meander_jitter: f64,
    /// Slow swing of that angle along the river (fraction), over several bends: calmer and
    /// more tortuous reaches.
    pub meander_swing: f64,
    /// Kinoshita skewness of the bends, at most.
    pub meander_skew: f64,
    /// Lateral offset of a bend at most this many channel widths.
    pub meander_max_amplitude: f64,
    /// Maturity share of the smallest rivers (full two Strahler orders above them).
    pub meander_small: f64,
    pub meander_flat: f64,
    pub meander_steep: f64,
    /// Gravel bars: on this share of the bends tighter than `bar_radius` widths, one and a
    /// half channel widths wide within `bar_width_m`.
    pub bar_share: f64,
    pub bar_radius: f64,
    pub bar_width_m: [f64; 2],
    pub valley_slope: f64,
    pub valley_height_m: f64,
}

/// One segment of the trace, from `a` to `a + d`.
#[derive(Clone, Copy, Debug)]
struct Seg {
    ax: f64,
    az: f64,
    dx: f32,
    dz: f32,
    /// Half width, depth (m) and water surface (m) at both ends.
    half: [f32; 2],
    depth: [f32; 2],
    level: [f32; 2],
    /// Distance along the river to the sea, m (negative past the coast, infinite for a
    /// river that ends in a lake).
    sea: [f32; 2],
    /// Width of a gravel bar beyond the channel at both ends, m: on the left of the segment
    /// when positive, on the right when negative.
    bar: [f32; 2],
}

/// The river at one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RiverHit {
    /// In the channel: water fills `bed < y < water_top`.
    Channel { water_top: i32, bed: i32 },
    /// On a bank: the top block is `top`, level with the water.
    Bank { top: i32 },
    /// In the valley, `d` metres beyond the bank: the ground stays within `slope · d` of the
    /// bank height `top + 0.5`.
    Valley { top: i32, d: f64 },
    /// On a gravel bar (a pebble beach on the inside of a bend): the top block is `top`,
    /// under the water near the channel (water fills `top < y < water_top`), level with it
    /// farther, a block above it at the back.
    Bar { top: i32, water_top: i32 },
}

/// The river at one column, and where the column lies with respect to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiverAt {
    pub hit: RiverHit,
    /// Distance along the river to the sea, m (negative past the coast, infinite for a river
    /// that ends in a lake).
    pub sea: f64,
    /// In the channel: distance to its edge, m (0 elsewhere).
    pub shore: f64,
    /// Beside a gravel bar: distance beyond its back, m (0 in the water on its side, infinite
    /// elsewhere).
    pub past_bar: f64,
}

/// Side of the spatial index cells, m (divides `WORLD_SIZE`).
const INDEX_CELL: f64 = 50.0;
/// Side of the cells of the obstacle index used while laying the traces, m (divides
/// `WORLD_SIZE`, wider than the largest reach of an obstacle).
const OBSTACLE_CELL: f64 = 100.0;
/// Rivers at least this wide at the coast split into two distributaries before the sea, and
/// into three from [`DELTA_THREE_M`] (m)…
const DELTA_TWO_M: f64 = 26.0;
const DELTA_THREE_M: f64 = 40.0;
/// …this many widths before the coast, the side arms opening at [`DELTA_ANGLE`] to the main
/// one.
const DELTA_SPLIT_WIDTHS: f64 = 10.0;
const DELTA_ANGLE: f64 = 0.5;
/// Widest gravel bar, m (the reach of the index).
const BAR_MAX_M: f64 = 16.0;
/// A mouth runs on until the ground of the grid lies this far under the water (the detail of
/// the chunks may raise it by a metre or so), then two more steps, m.
const MOUTH_DEPTH_M: f64 = 2.5;
/// Longest prolongation of a river mouth into the sea or a lake, m.
const MOUTH_MAX_M: f64 = 400.0;
/// Points of the main stem searched on each side of a confluence.
const CONFLUENCE_WINDOW: usize = 200;
/// A tributary is alongside its main stem where a cell of it lies within this many cells…
const ALONGSIDE_CELLS: i64 = 2;
/// …and merges with it when its last this many cells are.
const ALONGSIDE_RUN: usize = 3;

/// Another river, while a trace is laid: a point and how far it reaches.
#[derive(Clone, Copy, Debug)]
struct Obstacle {
    x: f64,
    z: f64,
    reach: f64,
    chain: u32,
    /// A point of a laid trace (else the cell centre of a chain not laid yet).
    laid: bool,
    /// Distance along its river to the end of its chain, m.
    to_end: f64,
}

/// The river traces of a world, with a spatial index.
#[derive(Clone, Debug)]
pub struct Rivers {
    segs: Vec<Seg>,
    /// `(cell, segment)` pairs, sorted: the segments that may reach each index cell.
    index: Vec<(u32, u32)>,
    res: usize,
    bank: f64,
    valley_r: f64,
    valley_slope: f64,
}

/// A point of a chain in coordinates unwrapped from the chain's first node.
#[derive(Clone, Copy, Debug)]
struct Node {
    x: f64,
    z: f64,
    half: f64,
    depth: f64,
    level: f64,
    /// How freely the river meanders here, 0 to 1 (setting and size, not slope).
    mature: f64,
}

/// Steps of the tabulated bend curve.
const BEND_STEPS: usize = 128;
/// Largest heading deviation at an inflection point, radians (115°): beyond, the loops of a
/// sine-generated curve close on themselves.
const MAX_ANGLE: f64 = 2.0;

/// One bend of a meander, between two inflection points, on a chord of unit length along +x.
/// The heading follows a sine-generated curve (Langbein) whose deviation goes from `w0` at the
/// first inflection to `w1` at the second, plus the skewness term of Kinoshita (bends leaning
/// along the valley): `θ(σ) = w(σ) cos πσ + skew · w(σ)³ sin 3πσ`.
struct Bend {
    /// `BEND_STEPS + 1` points, evenly spaced along the curve, from `(0, 0)` to `(1, 0)`.
    pts: Vec<(f64, f64)>,
    /// Curve length per unit of chord.
    arc: f64,
}

/// Per step of a bend: the blend from `w0` to `w1`, `cos πσ` and `sin 3πσ`.
type BendTable = Vec<(f64, f64, f64)>;

/// Per step of a bend of `steps` steps: the blend from `w0` to `w1`, `cos πσ` and `sin 3πσ`
/// at the step's middle `σ` (they do not depend on the angles).
fn bend_table(steps: usize) -> BendTable {
    (0..steps)
        .map(|i| {
            let s = (i as f64 + 0.5) / steps as f64;
            let phi = std::f64::consts::PI * s;
            (
                s * s * (3.0 - 2.0 * s),
                phi.det_cos(),
                (3.0 * phi).det_sin(),
            )
        })
        .collect()
}

/// [`bend_table`] for [`BEND_STEPS`] and for the coarse curve of [`Bend::peak`].
fn bend_tables() -> &'static (BendTable, BendTable) {
    static T: std::sync::OnceLock<(BendTable, BendTable)> = std::sync::OnceLock::new();
    T.get_or_init(|| (bend_table(BEND_STEPS), bend_table(BEND_STEPS / 4)))
}

/// The curve of a bend on `table`, before its chord is turned onto +x.
fn bend_curve(w0: f64, w1: f64, skew: f64, table: &[(f64, f64, f64)]) -> Vec<(f64, f64)> {
    let ds = 1.0 / table.len() as f64;
    let mut pts = Vec::with_capacity(table.len() + 1);
    let (mut x, mut y) = (0.0f64, 0.0f64);
    pts.push((x, y));
    for &(blend, c, s3) in table {
        let w = w0 + (w1 - w0) * blend;
        let (sin, cos) = (w * c + skew * w * w * w * s3).det_sin_cos();
        x += cos * ds;
        y += sin * ds;
        pts.push((x, y));
    }
    pts
}

impl Bend {
    fn new(w0: f64, w1: f64, skew: f64) -> Self {
        let pts = bend_curve(w0, w1, skew, &bend_tables().0);
        let (x, y) = *pts.last().expect("bend point");
        // Different end angles tilt the chord a little: turn it back onto +x.
        let len = x.det_hypot(y).max(0.05);
        let (c, s) = (x / len, y / len);
        let pts: Vec<(f64, f64)> = pts
            .into_iter()
            .map(|(px, py)| ((px * c + py * s) / len, (py * c - px * s) / len))
            .collect();
        Self {
            pts,
            arc: 1.0 / len,
        }
    }

    /// Largest lateral offset per unit of chord, on a coarse curve (for the amplitude caps).
    fn peak(w0: f64, w1: f64, skew: f64) -> f64 {
        let pts = bend_curve(w0, w1, skew, &bend_tables().1);
        let (x, y) = *pts.last().expect("bend point");
        let len = x.det_hypot(y).max(0.05);
        let (c, s) = (x / len, y / len);
        pts.iter().fold(0.0f64, |m, &(px, py)| {
            m.max(((py * c - px * s) / len).abs())
        })
    }

    /// Point at fraction `t` (0 to 1) of the curve length.
    fn at(&self, t: f64) -> (f64, f64) {
        let f = t.clamp(0.0, 1.0) * BEND_STEPS as f64;
        let i = (f.floor() as usize).min(BEND_STEPS - 1);
        let r = f - i as f64;
        let (a, b) = (self.pts[i], self.pts[i + 1]);
        (a.0 + (b.0 - a.0) * r, a.1 + (b.1 - a.1) * r)
    }
}

/// The valley axis of a chain (the smoothed trace before meanders), by arc length.
struct Axis {
    nodes: Vec<Node>,
    /// Arc length at each node, m.
    s: Vec<f64>,
    /// Unit normal at each node (left of the flow).
    normal: Vec<(f64, f64)>,
    /// Curvature at each node, 1/m.
    curv: Vec<f64>,
}

impl Axis {
    fn new(nodes: Vec<Node>) -> Self {
        let n = nodes.len();
        let mut s = vec![0.0f64; n];
        for j in 1..n {
            let (a, b) = (nodes[j - 1], nodes[j]);
            s[j] = s[j - 1] + (b.x - a.x).det_hypot(b.z - a.z);
        }
        let normal = (0..n)
            .map(|j| {
                let (a, b) = (nodes[j.saturating_sub(1)], nodes[(j + 1).min(n - 1)]);
                let (tx, tz) = (b.x - a.x, b.z - a.z);
                let l = tx.det_hypot(tz);
                if l > 1e-9 {
                    (-tz / l, tx / l)
                } else {
                    (0.0, 0.0)
                }
            })
            .collect();
        let curv = (0..n)
            .map(|j| {
                if j == 0 || j + 1 >= n {
                    return 0.0;
                }
                let (a, b, c) = (nodes[j - 1], nodes[j], nodes[j + 1]);
                let (ux, uz, vx, vz) = (b.x - a.x, b.z - a.z, c.x - b.x, c.z - b.z);
                let l = 0.5 * (ux.det_hypot(uz) + vx.det_hypot(vz));
                if l < 1e-9 {
                    return 0.0;
                }
                (ux * vz - uz * vx).det_atan2(ux * vx + uz * vz).abs() / l
            })
            .collect();
        Self {
            nodes,
            s,
            normal,
            curv,
        }
    }

    fn length(&self) -> f64 {
        *self.s.last().expect("axis node")
    }

    /// Segment holding arc length `u` and the fraction along it (outside 0..1 beyond the ends).
    fn locate(&self, u: f64) -> (usize, f64) {
        let n = self.s.len();
        if n < 2 {
            return (0, 0.0);
        }
        let j = self.s.partition_point(|&v| v <= u).clamp(1, n - 1) - 1;
        let len = self.s[j + 1] - self.s[j];
        (
            j,
            if len > 1e-9 {
                (u - self.s[j]) / len
            } else {
                0.0
            },
        )
    }

    /// Position (extrapolated beyond the ends) and unit normal at arc length `u`.
    fn frame(&self, u: f64) -> (f64, f64, f64, f64) {
        let (j, t) = self.locate(u);
        let (a, b) = (self.nodes[j], self.nodes[(j + 1).min(self.nodes.len() - 1)]);
        let (na, nb) = (
            self.normal[j],
            self.normal[(j + 1).min(self.nodes.len() - 1)],
        );
        let tc = t.clamp(0.0, 1.0);
        let (nx, nz) = (na.0 + (nb.0 - na.0) * tc, na.1 + (nb.1 - na.1) * tc);
        let l = nx.det_hypot(nz).max(1e-9);
        (a.x + (b.x - a.x) * t, a.z + (b.z - a.z) * t, nx / l, nz / l)
    }

    /// Attributes at arc length `u` (clamped to the axis).
    fn attr(&self, u: f64) -> Node {
        let (j, t) = self.locate(u);
        let (a, b) = (self.nodes[j], self.nodes[(j + 1).min(self.nodes.len() - 1)]);
        let t = t.clamp(0.0, 1.0);
        let l = |p: f64, q: f64| p + (q - p) * t;
        Node {
            x: l(a.x, b.x),
            z: l(a.z, b.z),
            half: l(a.half, b.half),
            depth: l(a.depth, b.depth),
            level: l(a.level, b.level),
            mature: l(a.mature, b.mature),
        }
    }

    /// Water gradient between arc lengths `u0` and `u1` (clamped), m/m.
    fn gradient(&self, u0: f64, u1: f64) -> f64 {
        let (u0, u1) = (u0.max(0.0), u1.min(self.length()));
        if u1 - u0 < 1e-6 {
            return 0.0;
        }
        (self.attr(u0).level - self.attr(u1).level).max(0.0) / (u1 - u0)
    }

    /// Mean curvature between arc lengths `u0` and `u1`, 1/m.
    fn mean_curvature(&self, u0: f64, u1: f64) -> f64 {
        let (lo, hi) = (
            self.s.partition_point(|&v| v < u0),
            self.s.partition_point(|&v| v <= u1),
        );
        if hi <= lo {
            return self.curv[self.locate(0.5 * (u0 + u1)).0];
        }
        self.curv[lo..hi].iter().sum::<f64>() / (hi - lo) as f64
    }
}

/// A point of a meandering trace: position (chain coordinates) and arc length on the axis.
#[derive(Clone, Copy, Debug)]
struct PathPoint {
    x: f64,
    z: f64,
    u: f64,
    bend: usize,
}

/// Uniform value in `[0, 1)` from a hash.
fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// The meandering trace of a chain along its valley axis (decision of 2026-12-01). The axis is
/// cut into bends of random length (`meander_wavelength`, in channel widths, per pair of
/// bends); each inflection point gets its own angle, from the river's maturity, the slope, a
/// random spread and, for a tributary (`tapered`), a fade over its last wavelength. The bends
/// alternate sides and keep their ends on the axis, so the trace ends exactly where the axis
/// does. Bends wider than `meander_max_amplitude` widths, or than the bend of the valley
/// allows, are flattened; bends that come near another part of the river are flattened until
/// they keep clear of it, or of another river (`blocked`: a point of the trace, in chain
/// coordinates, and its reach).
fn meander(
    axis: &Axis,
    tapered: bool,
    seed: u64,
    p: &RiverParams,
    blocked: &dyn Fn(&PathPoint, f64) -> bool,
) -> Vec<PathPoint> {
    let total = axis.length();
    let rnd = |salt: u64, i: usize| unit(mix64(seed ^ mix64(salt ^ ((i as u64) << 8))));
    let width = |u: f64| 2.0 * axis.attr(u).half.max(0.5);
    let [wl0, wl1] = p.meander_wavelength;
    let tau = std::f64::consts::TAU;
    // Inflection points: half a wavelength apart, stretched to end exactly at the mouth.
    let mut bounds = vec![0.0f64];
    let mut u = 0.0;
    while u < total {
        let i = bounds.len();
        u += 0.5 * width(u) * (wl0 + (wl1 - wl0) * rnd(1, i));
        bounds.push(u);
    }
    let stretch = if u > 0.0 { total / u } else { 0.0 };
    bounds.iter_mut().for_each(|b| *b *= stretch);
    let nb = bounds.len() - 1;
    if nb == 0 {
        let (x, z, _, _) = axis.frame(0.0);
        return vec![PathPoint {
            x,
            z,
            u: 0.0,
            bend: 0,
        }];
    }
    let [a0, a1] = p.meander_angle_deg.map(f64::to_radians);
    let mut omega: Vec<f64> = bounds
        .iter()
        .enumerate()
        .map(|(v, &u)| {
            let w = width(u);
            let lambda = 0.5 * (wl0 + wl1) * w;
            let grad = axis.gradient(u - 0.5 * lambda, u + 0.5 * lambda);
            let flat = 1.0 - nascio_core::math::smoothstep(p.meander_flat, p.meander_steep, grad);
            // Over half the shortest wavelength: a short straight reach before the end.
            let taper = if tapered {
                nascio_core::math::smoothstep(0.0, 0.5 * wl0 * w, total - u)
            } else {
                1.0
            };
            let spread = 1.0 + p.meander_jitter * (2.0 * rnd(2, v) - 1.0);
            // Two slow waves of incommensurate periods, about 5 and 8 bends long.
            let b = v as f64;
            let swing = 1.0
                + p.meander_swing
                    * (0.6 * (tau * (b / 5.3 + rnd(5, 0))).det_sin()
                        + 0.4 * (tau * (b / 8.1 + rnd(6, 0))).det_sin());
            // The slope flattens the meanders of maturity, not the wander of a young river.
            ((a0 + (a1 - a0) * axis.attr(u).mature * flat) * taper * spread * swing.max(0.0))
                .clamp(0.0, MAX_ANGLE)
        })
        .collect();
    let skew: Vec<f64> = (0..nb).map(|i| p.meander_skew * rnd(3, i)).collect();
    let side = if rnd(4, 0) < 0.5 { 1.0 } else { -1.0 };
    // Amplitude caps: channel widths, and the bend of the valley axis (no fold inside it).
    let mut keep = vec![1.0f64; nb];
    for i in 0..nb {
        let (ua, ub) = (bounds[i], bounds[i + 1]);
        let lv = ub - ua;
        let w = width(0.5 * (ua + ub));
        let k = axis.mean_curvature(ua - 0.5 * lv, ub + 0.5 * lv);
        let cap = (p.meander_max_amplitude * w).min(0.6 / k.max(1e-9));
        let mut f = 1.0;
        for _ in 0..16 {
            if Bend::peak(omega[i] * f, omega[i + 1] * f, skew[i]) * lv <= cap {
                break;
            }
            f *= 0.85;
        }
        keep[i] = f;
    }
    for (v, o) in omega.iter_mut().enumerate() {
        let before = if v > 0 { keep[v - 1] } else { 1.0 };
        let after = if v < nb { keep[v] } else { 1.0 };
        *o *= before.min(after);
    }
    // The bends, rebuilt only where their angles change.
    let mut bends: Vec<Option<(f64, f64, Bend)>> = (0..nb).map(|_| None).collect();
    let mut build = |omega: &[f64]| {
        let mut out = Vec::new();
        for i in 0..nb {
            let (ua, ub) = (bounds[i], bounds[i + 1]);
            let lv = ub - ua;
            let fresh =
                !matches!(&bends[i], Some((a, b, _)) if *a == omega[i] && *b == omega[i + 1]);
            if fresh {
                bends[i] = Some((
                    omega[i],
                    omega[i + 1],
                    Bend::new(omega[i], omega[i + 1], skew[i]),
                ));
            }
            let b = &bends[i].as_ref().expect("bend").2;
            let sign = if i % 2 == 0 { side } else { -side };
            let ds = (0.6 * width(0.5 * (ua + ub))).clamp(3.0, 24.0);
            let m = (b.arc * lv / ds).ceil().max(1.0) as usize;
            for t in 0..m {
                let (bx, by) = b.at(t as f64 / m as f64);
                let u = ua + bx * lv;
                let (x, z, nx, nz) = axis.frame(u);
                let lat = sign * by * lv;
                out.push(PathPoint {
                    x: x + nx * lat,
                    z: z + nz * lat,
                    u,
                    bend: i,
                });
            }
        }
        let (x, z, _, _) = axis.frame(total);
        out.push(PathPoint {
            x,
            z,
            u: total,
            bend: nb - 1,
        });
        out
    };
    let mut path = build(&omega);
    for _ in 0..6 {
        let mut bad = crowded(&path, axis, p.bank_m, nb);
        // Every other point: they are less than a channel width apart.
        for q in path.iter().step_by(2) {
            if !bad[q.bend] && blocked(q, axis.attr(q.u).half + p.bank_m + 0.5) {
                bad[q.bend] = true;
            }
        }
        if !bad.iter().any(|&b| b) {
            break;
        }
        for (i, _) in bad.iter().enumerate().filter(|(_, b)| **b) {
            omega[i] *= 0.7;
            omega[i + 1] *= 0.7;
        }
        path = build(&omega);
    }
    path
}

/// The side arms of a small delta (decision of 2026-12-01): where a wide river reaches the
/// sea, one or two distributaries leave it [`DELTA_SPLIT_WIDTHS`] widths before open water
/// (the end of its trace carried into the sea) and head [`DELTA_ANGLE`] radians to its side (Hermite curves, then carried into the
/// sea like the main mouth), with 0.6 of its width; the main arm narrows to 0.7. Between them,
/// the banks at water level make low islands. Each arm: points, attributes and distance to
/// the sea, in chain coordinates.
#[allow(clippy::type_complexity)]
fn distributaries(
    path: &[PathPoint],
    attrs: &mut [Node],
    sea: &[f64],
    coast: usize,
    ground: &PeriodicGrid<f32>,
    origin: (f64, f64),
    seed: u64,
) -> Vec<(Vec<PathPoint>, Vec<Node>, Vec<f64>)> {
    let width = 2.0 * attrs[coast].half;
    let last = path.len() - 1;
    if width < DELTA_TWO_M || last < 3 {
        return Vec::new();
    }
    // The split: DELTA_SPLIT_WIDTHS widths before open water (the end of the trace carried
    // into the sea), measured back along the trace.
    let mut back = 0.0;
    let mut split = last;
    while split > 1 && back < DELTA_SPLIT_WIDTHS * width {
        back += (path[split].x - path[split - 1].x).det_hypot(path[split].z - path[split - 1].z);
        split -= 1;
    }
    let unit = |a: PathPoint, b: PathPoint| {
        let (x, z) = (b.x - a.x, b.z - a.z);
        let l = x.det_hypot(z).max(1e-9);
        (x / l, z / l)
    };
    let ts = unit(path[split - 1], path[split + 1]);
    let ps = (path[split].x, path[split].z);
    // The arms open around the straight line to the main mouth.
    let to_mouth = unit(path[split], path[last]);
    let reach = (path[last].x - ps.0).det_hypot(path[last].z - ps.1);
    let end_of = |side: f64| {
        let (sa, ca) = (side * DELTA_ANGLE).det_sin_cos();
        let (bx, bz) = to_mouth;
        let te = (ca * bx - sa * bz, sa * bx + ca * bz);
        (te, (ps.0 + te.0 * reach, ps.1 + te.1 * reach))
    };
    // One arm: on the side away from the main mouth (the main arm may bend towards the
    // other); ties broken by the seed.
    let sides: Vec<f64> = if width >= DELTA_THREE_M {
        vec![-1.0, 1.0]
    } else {
        let away = |side: f64| {
            let (_, e) = end_of(side);
            (e.0 - path[last].x).det_hypot(e.1 - path[last].z)
        };
        let (l, r) = (away(-1.0), away(1.0));
        if l > r || (l == r && unit_draw(seed) < 0.5) {
            vec![-1.0]
        } else {
            vec![1.0]
        }
    };
    let start = attrs[split];
    let end_level = attrs[last].level;
    let mut arms = Vec::new();
    for side in sides {
        let (te, e) = end_of(side);
        let len = (e.0 - ps.0).det_hypot(e.1 - ps.1);
        let ds = (0.6 * width).clamp(3.0, 24.0);
        let steps = (1.2 * len / ds).ceil().max(2.0) as usize;
        let mut pts = Vec::with_capacity(steps + 1);
        let mut at = Vec::with_capacity(steps + 1);
        for k in 0..=steps {
            let s = k as f64 / steps as f64;
            let (s2, s3) = (s * s, s * s * s);
            let (h00, h10, h01, h11) = (
                2.0 * s3 - 3.0 * s2 + 1.0,
                s3 - 2.0 * s2 + s,
                -2.0 * s3 + 3.0 * s2,
                s3 - s2,
            );
            pts.push(PathPoint {
                x: h00 * ps.0 + h10 * len * ts.0 + h01 * e.0 + h11 * len * te.0,
                z: h00 * ps.1 + h10 * len * ts.1 + h01 * e.1 + h11 * len * te.1,
                u: path[split].u + s * len,
                bend: path[split].bend,
            });
            // From the main arm's width at the split to 0.6 of it.
            let f = 1.0 - 0.4 * s.min(0.3) / 0.3;
            at.push(Node {
                half: start.half * f,
                depth: (start.depth * f).max(1.0),
                level: start.level,
                ..start
            });
        }
        // An arm that does not reach open water is dropped.
        if !extend_mouth(&mut pts, &mut at, ground, origin) {
            continue;
        }
        // Distance to the sea: from the split's to the main mouth's at the end of the Hermite
        // part (both arms end as far out); the surface follows it down to the sea's at the
        // coast, like the main arm (a surface still above the sea there would be cut off).
        let mut arc = 0.0;
        let mut d = Vec::with_capacity(pts.len());
        let (d0, d1) = (sea[split], sea[last]);
        for (k, q) in pts.iter().enumerate() {
            if k > 0 {
                arc += (q.x - pts[k - 1].x).det_hypot(q.z - pts[k - 1].z);
            }
            let dk = d0 + (d1 - d0) * arc / len.max(1e-9);
            d.push(dk);
            let f = if d0 > 0.0 {
                (dk / d0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            at[k].level = end_level + (start.level - end_level) * f;
        }
        arms.push((pts, at, d));
    }
    // The main arm narrows past the split.
    for (k, a) in attrs.iter_mut().enumerate().skip(split) {
        let s = ((k - split) as f64 / 6.0).min(1.0);
        a.half *= 1.0 - 0.3 * s;
    }
    arms
}

fn unit_draw(seed: u64) -> f64 {
    unit(mix64(seed ^ 0xDE17_A000))
}

/// Gravel bars of a trace (decision of 2026-12-01): pebble beaches on the inside of tight
/// bends, where a river leaves its gravel (point bars). A bend qualifies when its tightest
/// radius is under `bar_radius` channel widths, away from the ends of the trace (confluence,
/// sea), and a share `bar_share` of them get one, drawn from the seed. The bar spans the
/// middle 70 % of the bend on its inner side, widest at the apex: one and a half channel
/// widths within `bar_width_m`. Per point: the bar width, positive on the left of the flow.
fn gravel_bars(
    path: &[PathPoint],
    attrs: &[Node],
    sea: &[f64],
    seed: u64,
    p: &RiverParams,
) -> Vec<f64> {
    let n = path.len();
    let mut bar = vec![0.0f64; n];
    if n < 5 || p.bar_share <= 0.0 {
        return bar;
    }
    // Signed curvature (positive: turning left).
    let curv: Vec<f64> = (0..n)
        .map(|j| {
            if j == 0 || j + 1 == n {
                return 0.0;
            }
            let (a, b, c) = (path[j - 1], path[j], path[j + 1]);
            let (ux, uz, vx, vz) = (b.x - a.x, b.z - a.z, c.x - b.x, c.z - b.z);
            let l = 0.5 * (ux.det_hypot(uz) + vx.det_hypot(vz));
            if l < 1e-9 {
                return 0.0;
            }
            (ux * vz - uz * vx).det_atan2(ux * vx + uz * vz) / l
        })
        .collect();
    // Runs of points turning the same way: the bends of the trace.
    let mut j = 1;
    while j + 1 < n {
        let sign = curv[j].signum();
        let start = j;
        while j + 1 < n && curv[j].signum() == sign {
            j += 1;
        }
        let end = j;
        if sign == 0.0 || end - start < 4 {
            continue;
        }
        let tight = (start..end).fold(0.0f64, |m, k| m.max(curv[k].abs()));
        let w = 2.0 * attrs[(start + end) / 2].half;
        let far = |k: usize| sea[k] > 3.0 * w || !sea[k].is_finite();
        let away = start > 2 && end + 3 < n && far(start) && far(end);
        let drawn = unit(mix64(seed ^ 0xBA25_0000 ^ ((start as u64) << 20)));
        if !(away && tight * p.bar_radius * w > 1.0 && drawn < p.bar_share) {
            continue;
        }
        let width = (1.5 * w).clamp(p.bar_width_m[0], p.bar_width_m[1].min(BAR_MAX_M));
        for (k, b) in bar.iter_mut().enumerate().take(end).skip(start) {
            let t = (k - start) as f64 / (end - start) as f64;
            // The middle 70 % of the bend, widest at the apex.
            let s = ((t - 0.15) / 0.7).clamp(0.0, 1.0);
            *b = sign * width * (std::f64::consts::PI * s).det_sin();
        }
    }
    bar
}

/// A laid trace, as later chains see it: absolute points, half width and water surface.
#[derive(Clone, Debug, Default)]
struct Trace {
    pts: Vec<(f64, f64)>,
    half: Vec<f64>,
    level: Vec<f64>,
    /// Distance along the river to the sea, m (see [`Seg::sea`]).
    sea: Vec<f64>,
}

/// Heading of a tributary into its main stem, from the main stem's flow, radians.
const CONFLUENCE_ANGLE: f64 = std::f64::consts::FRAC_PI_4;

/// Ends a tributary on its main stem the way rivers meet (decision of 2026-12-01): the trace
/// is cut where it first comes within reach of the main channel (its half width, the banks
/// and two tributary widths), then a cubic Hermite curve takes it from there to the main
/// stem's centre line a little downstream, arriving from its own side and heading downstream
/// at [`CONFLUENCE_ANGLE`] to the main flow. A tributary thus never crosses its main stem nor
/// enters it against the current. `path` and `attrs` are in chain coordinates (origin
/// `(x0, z0)`); `at` is the point of `main` nearest to the junction cell.
fn confluence(
    path: &mut Vec<PathPoint>,
    attrs: &mut Vec<Node>,
    main: &Trace,
    (x0, z0): (f64, f64),
    at: usize,
    bank: f64,
) -> Option<usize> {
    let n = main.pts.len();
    if n < 2 || path.len() < 2 {
        return None;
    }
    let local = |i: usize| {
        let (x, z) = main.pts[i];
        (delta_f64(x0, x), delta_f64(z0, z))
    };
    let tangent = |i: usize| {
        let (a, b) = (local(i.saturating_sub(1)), local((i + 1).min(n - 1)));
        let (tx, tz) = (b.0 - a.0, b.1 - a.1);
        let l = tx.det_hypot(tz).max(1e-9);
        (tx / l, tz / l)
    };
    let (lo, hi) = (
        at.saturating_sub(CONFLUENCE_WINDOW),
        (at + CONFLUENCE_WINDOW).min(n - 1),
    );
    let width = 2.0 * attrs[attrs.len().saturating_sub(2)].half.max(0.5);
    let nearest = |q: &PathPoint| {
        (lo..=hi)
            .map(|i| {
                let (mx, mz) = local(i);
                ((q.x - mx).det_hypot(q.z - mz), i)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .expect("window")
    };
    // First point of the tributary within reach of the main channel (points outside the box
    // of the main stem's window and its widest reach are skipped at once).
    let widest = (lo..=hi).fold(0.0f64, |m, i| m.max(main.half[i])) + bank + 2.0 * width;
    let (mut x0b, mut x1b, mut z0b, mut z1b) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for i in lo..=hi {
        let (x, z) = local(i);
        (x0b, x1b, z0b, z1b) = (x0b.min(x), x1b.max(x), z0b.min(z), z1b.max(z));
    }
    let (cut, jn) = path
        .iter()
        .enumerate()
        .filter(|(_, q)| {
            q.x > x0b - widest && q.x < x1b + widest && q.z > z0b - widest && q.z < z1b + widest
        })
        .find_map(|(j, q)| {
            let (d, i) = nearest(q);
            (d < main.half[i] + bank + 2.0 * width).then_some((j, i))
        })
        .unwrap_or_else(|| (path.len() - 1, nearest(&path[path.len() - 1]).1));
    let pc = (path[cut].x, path[cut].z);
    let pm = local(jn);
    let t = tangent(jn);
    let cross = t.0 * (pc.1 - pm.1) - t.1 * (pc.0 - pm.0);
    let side = if cross >= 0.0 { 1.0 } else { -1.0 };
    // The arrival point: downstream by about the distance to the main stem (45°).
    let h = (pc.0 - pm.0).det_hypot(pc.1 - pm.1);
    let mut jp = jn;
    let mut run = 0.0;
    while jp + 1 < n && run < h {
        let (a, b) = (local(jp), local(jp + 1));
        run += (b.0 - a.0).det_hypot(b.1 - a.1);
        jp += 1;
    }
    let q = local(jp);
    let tq = tangent(jp);
    let (sa, ca) = CONFLUENCE_ANGLE.det_sin_cos();
    // Into the channel from the tributary's side: away from the left normal when on the left.
    let d_end = (ca * tq.0 + sa * side * tq.1, ca * tq.1 - sa * side * tq.0);
    let (a, b) = (
        path[cut.saturating_sub(1)],
        path[(cut + 1).min(path.len() - 1)],
    );
    let mut t0 = (b.x - a.x, b.z - a.z);
    let l0 = t0.0.det_hypot(t0.1);
    t0 = if l0 > 1e-9 {
        (t0.0 / l0, t0.1 / l0)
    } else {
        d_end
    };
    if t0.0 * d_end.0 + t0.1 * d_end.1 < 0.3 {
        let (x, z) = (t0.0 + 2.0 * d_end.0, t0.1 + 2.0 * d_end.1);
        let l = x.det_hypot(z).max(1e-9);
        t0 = (x / l, z / l);
    }
    let len = (q.0 - pc.0).det_hypot(q.1 - pc.1);
    let ds = (0.6 * width).clamp(3.0, 24.0);
    let steps = (1.3 * len / ds).ceil().max(1.0) as usize;
    let (u0, u1) = (path[cut].u, path[path.len() - 1].u);
    let bend = path[path.len() - 1].bend;
    let start = attrs[cut];
    path.truncate(cut + 1);
    attrs.truncate(cut + 1);
    let mut lvl = start.level;
    for k in 1..=steps {
        let s = k as f64 / steps as f64;
        let (s2, s3) = (s * s, s * s * s);
        let (h00, h10, h01, h11) = (
            2.0 * s3 - 3.0 * s2 + 1.0,
            s3 - 2.0 * s2 + s,
            -2.0 * s3 + 3.0 * s2,
            s3 - s2,
        );
        path.push(PathPoint {
            x: h00 * pc.0 + h10 * len * t0.0 + h01 * q.0 + h11 * len * d_end.0,
            z: h00 * pc.1 + h10 * len * t0.1 + h01 * q.1 + h11 * len * d_end.1,
            u: u0 + (u1 - u0) * s,
            bend,
        });
        lvl = lvl.min(start.level + (main.level[jp] - start.level) * s);
        attrs.push(Node {
            level: lvl,
            ..start
        });
    }
    Some(jp)
}

/// Carries a river that reaches the sea or a lake on into it (decision of 2026-12-01): the
/// trace ends at the first cell of open water of the grid, but the shore of the chunks may lie
/// further out over a flat (a sediment fan), and the channel must reach water. The trace goes
/// straight on along its last heading until the ground of the grid lies [`MOUTH_DEPTH_M`] under
/// the water surface (open water, whatever the detail of the chunks), and two steps more, at
/// most [`MOUTH_MAX_M`] further, opening into a mouth:
/// twice as wide every four widths, at most three times, and shallower down to one block.
/// Whether it reached open water.
fn extend_mouth(
    path: &mut Vec<PathPoint>,
    attrs: &mut Vec<Node>,
    ground: &PeriodicGrid<f32>,
    (x0, z0): (f64, f64),
) -> bool {
    let n = path.len();
    if n < 2 {
        return false;
    }
    let (a, b) = (path[n - 2], path[n - 1]);
    let (tx, tz) = (b.x - a.x, b.z - a.z);
    let l = tx.det_hypot(tz);
    if l < 1e-9 {
        return false;
    }
    let (tx, tz) = (tx / l, tz / l);
    let last = attrs[n - 1];
    let ds = (1.2 * last.half).clamp(3.0, 24.0);
    let steps = (MOUTH_MAX_M / ds).ceil() as usize;
    // The first step over deep enough ground; two more steps then.
    let mut deep = None;
    for k in 1..=steps {
        let d = k as f64 * ds;
        let (x, z) = (b.x + tx * d, b.z + tz * d);
        path.push(PathPoint {
            x,
            z,
            u: b.u + d,
            bend: b.bend,
        });
        let flare = (1.0 + d / (8.0 * last.half.max(0.5))).min(3.0);
        attrs.push(Node {
            half: last.half * flare,
            depth: (last.depth / flare).max(1.0),
            ..last
        });
        let g = ground.sample_bilinear(wrap_f64(x0 + x), wrap_f64(z0 + z));
        if deep.is_none() && g < last.level - MOUTH_DEPTH_M {
            deep = Some(k);
        }
        if deep.is_some_and(|d| k >= d + 2) {
            return true;
        }
    }
    deep.is_some()
}

/// The bends of a trace where two parts of the river, far apart along it, come closer than
/// their channels and banks: loops that touch or cross.
fn crowded(path: &[PathPoint], axis: &Axis, bank: f64, bends: usize) -> Vec<bool> {
    let mut bad = vec![false; bends];
    let reach: Vec<f64> = path
        .iter()
        .map(|q| axis.attr(q.u).half + bank + 0.5)
        .collect();
    let mut arc = vec![0.0f64; path.len()];
    for j in 1..path.len() {
        let (a, b) = (path[j - 1], path[j]);
        arc[j] = arc[j - 1] + (b.x - a.x).det_hypot(b.z - a.z);
    }
    let cell = 2.0 * reach.iter().fold(1.0f64, |m, &r| m.max(r));
    let key = |q: &PathPoint| ((q.x / cell).floor() as i64, (q.z / cell).floor() as i64);
    let mut grid: Vec<((i64, i64), usize)> = path.iter().map(key).zip(0..).collect();
    grid.sort_unstable();
    // Every other point on one side of the pairs: they are less than a channel width apart.
    for (j, q) in path.iter().enumerate().step_by(2) {
        let (ci, cj) = key(q);
        for dj in -1..=1 {
            for di in -1..=1 {
                let c = (ci + di, cj + dj);
                let lo = grid.partition_point(|e| e.0 < c);
                for &(_, k) in grid[lo..].iter().take_while(|e| e.0 == c) {
                    if k <= j {
                        continue;
                    }
                    let lim = reach[j] + reach[k];
                    let o = path[k];
                    if arc[k] - arc[j] > 3.0 * lim && (o.x - q.x).det_hypot(o.z - q.z) < lim {
                        bad[q.bend] = true;
                        bad[o.bend] = true;
                    }
                }
            }
        }
    }
    bad
}

impl Rivers {
    /// Builds the traces from the hydrology layers (all on the elevation grid). `ground` is the
    /// eroded elevation; `lake_level` the lake surface per cell (`-∞` off lakes); `frozen`
    /// marks the cells under permanent ice; `maturity` tells how freely the river of a cell
    /// meanders from its setting, 0 to 1 (age of the relief, alluvium, climate, valley).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dir: &PeriodicGrid<u8>,
        width: &PeriodicGrid<f32>,
        depth: &PeriodicGrid<f32>,
        ground: &PeriodicGrid<f32>,
        lake_level: &PeriodicGrid<f32>,
        frozen: &[bool],
        maturity: &(dyn Fn(usize) -> f64 + Sync),
        p: &RiverParams,
    ) -> Self {
        let res = dir.width();
        let cell = dir.cell_size();
        let n = res * res;
        let d = dir.data();
        let lake = |k: usize| lake_level.data()[k];
        let step = |k: usize, code: u8| {
            let (i, j) = ((k % res) as i64, (k / res) as i64);
            let (di, dj) = D8[usize::from(code)];
            dir.index(i + di, j + dj)
        };
        let down = |k: usize| (d[k] != NO_DIR).then(|| step(k, d[k]));
        // Land river cells (not lake, not sea, not under ice).
        let land = |k: usize| d[k] != NO_DIR && !lake(k).is_finite() && !frozen[k];
        // Strahler order on the whole drainage network of the land (upstream first).
        let mut indeg = vec![0u8; n];
        for k in (0..n).filter(|&k| land(k)) {
            if let Some(m) = down(k).filter(|&m| land(m)) {
                indeg[m] += 1;
            }
        }
        let mut net: Vec<usize> = (0..n).filter(|&k| land(k) && indeg[k] == 0).collect();
        let mut head = 0;
        while head < net.len() {
            if let Some(m) = down(net[head]).filter(|&m| land(m)) {
                indeg[m] -= 1;
                if indeg[m] == 0 {
                    net.push(m);
                }
            }
            head += 1;
        }
        let mut strahler = vec![0u8; n];
        let mut top_in = vec![(0u8, 0u8); n];
        for &k in &net {
            let (o, c) = top_in[k];
            strahler[k] = match (o, c) {
                (0, _) => 1,
                (o, c) if c >= 2 => o.saturating_add(1),
                (o, _) => o,
            };
            if let Some(m) = down(k).filter(|&m| land(m)) {
                let s = strahler[k];
                let t = &mut top_in[m];
                if s > t.0 {
                    *t = (s, 1);
                } else if s == t.0 {
                    t.1 = t.1.saturating_add(1);
                }
            }
        }
        let min_w = p.min_width_m as f32;
        let wet = |k: usize| match p.gauge {
            Gauge::Game => strahler[k] >= p.min_order,
            Gauge::Physical => width.data()[k] >= min_w,
        };
        let mut water = vec![false; n];
        for k in 0..n {
            if !(land(k) && wet(k)) || water[k] {
                continue;
            }
            // Downstream of a water cell, the river keeps water down to its lake or the sea.
            let mut cur = k;
            loop {
                water[cur] = true;
                match down(cur) {
                    Some(m) if land(m) && !water[m] => cur = m,
                    _ => break,
                }
            }
        }
        let wdown = |k: usize| down(k).filter(|&m| water[m]);
        // Topological order, upstream first (Kahn, FIFO from the sources in index order).
        let mut indeg = vec![0u8; n];
        for k in (0..n).filter(|&k| water[k]) {
            if let Some(m) = wdown(k) {
                indeg[m] += 1;
            }
        }
        let mut order: Vec<usize> = (0..n).filter(|&k| water[k] && indeg[k] == 0).collect();
        let mut head = 0;
        while head < order.len() {
            if let Some(m) = wdown(order[head]) {
                indeg[m] -= 1;
                if indeg[m] == 0 {
                    order.push(m);
                }
            }
            head += 1;
        }
        // Surface: ground, capped from upstream, at least the level of the receiving water.
        let mut level: Vec<f32> = ground.data().to_vec();
        for &k in &order {
            if let Some(m) = wdown(k) {
                level[m] = level[m].min(level[k]);
            }
        }
        let mut end = vec![0.0f32; n];
        for &k in order.iter().rev() {
            end[k] = match down(k) {
                Some(m) if water[m] => end[m],
                Some(m) if lake(m).is_finite() => lake(m),
                _ => 0.0,
            };
            level[k] = level[k].max(end[k]);
        }
        let table = |v: &[f64], o: u8| {
            let i = usize::from(o).saturating_sub(usize::from(p.min_order));
            v[i.min(v.len() - 1)]
        };
        let phys_w = |k: usize| f64::from(width.data()[k].max(min_w));
        let (gw, gd): (Vec<f64>, Vec<f64>) = (0..n)
            .map(|k| {
                if !water[k] {
                    return (0.0, 0.0);
                }
                match p.gauge {
                    Gauge::Game => (
                        table(&p.order_width_m, strahler[k]),
                        table(&p.order_depth_m, strahler[k]),
                    ),
                    Gauge::Physical => (phys_w(k), f64::from(depth.data()[k].max(0.0))),
                }
            })
            .unzip();
        // Main upstream cell: highest order, then widest physically, then first in index order.
        let mut up = vec![u32::MAX; n];
        for k in (0..n).filter(|&k| water[k]) {
            if let Some(m) = wdown(k) {
                let better = up[m] == u32::MAX || {
                    let u = up[m] as usize;
                    (strahler[k], phys_w(k)) > (strahler[u], phys_w(u))
                };
                if better {
                    up[m] = k as u32;
                }
            }
        }
        // Offsets from the cell centres, smoothed towards the upstream and downstream cells.
        let offset_to = |k: usize, m: usize| {
            let (ki, kj) = ((k % res) as f64, (k / res) as f64);
            let (mi, mj) = ((m % res) as f64, (m / res) as f64);
            let r = res as f64;
            let dw = |a: f64, b: f64| {
                let v = (b - a).rem_euclid(r);
                if v > r / 2.0 { v - r } else { v }
            };
            (dw(ki, mi) * cell, dw(kj, mj) * cell)
        };
        let mut off = vec![(0.0f64, 0.0f64); n];
        for _ in 0..p.smooth_passes {
            let prev = off.clone();
            for &k in &order {
                let (Some(m), u) = (wdown(k), up[k]) else {
                    continue;
                };
                if u == u32::MAX {
                    continue;
                }
                let u = u as usize;
                let (ux, uz) = offset_to(k, u);
                let (mx, mz) = offset_to(k, m);
                off[k] = (
                    0.5 * prev[k].0 + 0.25 * (ux + prev[u].0) + 0.25 * (mx + prev[m].0),
                    0.5 * prev[k].1 + 0.25 * (uz + prev[u].1) + 0.25 * (mz + prev[m].1),
                );
            }
        }
        let centre = |k: usize| {
            let (cx, cz) = dir.cell_center(k % res, k / res);
            (wrap_f64(cx + off[k].0), wrap_f64(cz + off[k].1))
        };

        // Chains along the main stems, from each source (index order).
        let mut chain_of = vec![u32::MAX; n];
        let mut chains: Vec<Vec<usize>> = Vec::new();
        for &k in order.iter().filter(|&&k| up[k] == u32::MAX) {
            let mut c = vec![k];
            let mut cur = k;
            while let Some(m) = wdown(cur).filter(|&m| up[m] as usize == cur) {
                c.push(m);
                cur = m;
            }
            for &q in &c {
                chain_of[q] = chains.len() as u32;
            }
            chains.push(c);
        }
        // A tributary is laid out after the chain it joins (hops to the mouth, then index).
        let junction = |c: &[usize]| wdown(*c.last().expect("non-empty chain"));
        let mut hops = vec![u32::MAX; chains.len()];
        for i in 0..chains.len() {
            let mut path = vec![i];
            let mut h = 0;
            let mut cur = i;
            while let Some(m) = junction(&chains[cur]) {
                let next = chain_of[m] as usize;
                if hops[next] != u32::MAX {
                    h = hops[next] + 1;
                    break;
                }
                path.push(next);
                cur = next;
            }
            for (a, &c) in path.iter().rev().enumerate() {
                hops[c] = h + a as u32;
            }
        }
        let mut sequence: Vec<usize> = (0..chains.len()).collect();
        sequence.sort_by_key(|&c| (hops[c], c));

        // Maturity grows with the size of the river (Strahler order above the first wet one).
        let size = |k: usize| {
            let o = f64::from(strahler[k].saturating_sub(p.min_order));
            p.meander_small + (1.0 - p.meander_small) * (o / 2.0).min(1.0)
        };
        let mature: Vec<f64> = (0..n)
            .into_par_iter()
            .map(|k| {
                if water[k] {
                    maturity(k).clamp(0.0, 1.0) * size(k)
                } else {
                    0.0
                }
            })
            .collect();
        // The chain each chain flows into.
        let into: Vec<u32> = chains
            .iter()
            .map(|c| junction(c).map_or(u32::MAX, |m| chain_of[m]))
            .collect();
        // A tributary that runs alongside the river it joins merges with it where that run
        // starts: two channels side by side cannot both meander. `kept` cells of each chain
        // are laid; the others flow into `merged` (a cell of the main stem beside them).
        let beside = |k: usize, j: u32| {
            let (ki, kj) = ((k % res) as i64, (k / res) as i64);
            let mut best: Option<(i64, usize)> = None;
            for dj in -ALONGSIDE_CELLS..=ALONGSIDE_CELLS {
                for di in -ALONGSIDE_CELLS..=ALONGSIDE_CELLS {
                    let m = dir.index(ki + di, kj + dj);
                    let d = di * di + dj * dj;
                    if water[m] && chain_of[m] == j && best.is_none_or(|b| d < b.0) {
                        best = Some((d, m));
                    }
                }
            }
            best.map(|b| b.1)
        };
        let mut kept: Vec<usize> = chains.iter().map(Vec::len).collect();
        let mut merged = vec![u32::MAX; n];
        let mut cut_into = vec![u32::MAX; chains.len()];
        for (ci, c) in chains.iter().enumerate() {
            if into[ci] == u32::MAX {
                continue;
            }
            let mut first = None;
            for i in (0..c.len()).rev() {
                match beside(c[i], into[ci]) {
                    Some(m) => first = Some((i, m)),
                    None => break,
                }
            }
            if let Some((i, m)) = first.filter(|f| c.len() - f.0 >= ALONGSIDE_RUN) {
                kept[ci] = i + 1;
                cut_into[ci] = m as u32;
                for &k in &c[i + 1..] {
                    merged[k] = m as u32;
                }
            }
        }
        // The cell a river reaching `m` ends on: `m`, or the main stem it merged into.
        let landing = |mut m: usize| {
            for _ in 0..64 {
                match merged[m] {
                    u32::MAX => break,
                    t => m = t as usize,
                }
            }
            m
        };
        // The cell each chain ends on, and its chain.
        let ends_on: Vec<Option<usize>> = (0..chains.len())
            .map(|ci| match cut_into[ci] {
                u32::MAX => junction(&chains[ci]).map(landing),
                m => Some(landing(m as usize)),
            })
            .collect();
        let target: Vec<u32> = ends_on
            .iter()
            .map(|e| e.map_or(u32::MAX, |m| chain_of[m]))
            .collect();
        // Displaced (meandering) position of every chain node, absolute.
        let mut placed: Vec<Option<(f64, f64)>> = vec![None; n];
        // Other rivers a trace must keep clear of: the laid traces, and the cell centres of the
        // chains not laid yet (absolute position, reach, chain, laid trace or not).
        let obs_key = |x: f64, z: f64| {
            let r = (WORLD_SIZE_F64 / OBSTACLE_CELL) as u32;
            let i = (wrap_f64(x) / OBSTACLE_CELL) as u32 % r;
            let j = (wrap_f64(z) / OBSTACLE_CELL) as u32 % r;
            j * r + i
        };
        let mut obstacles: BTreeMap<u32, Vec<Obstacle>> = BTreeMap::new();
        for (ci, c) in chains.iter().enumerate() {
            let c = &c[..kept[ci]];
            for (i, &k) in c.iter().enumerate() {
                let (x, z) = centre(k);
                obstacles.entry(obs_key(x, z)).or_default().push(Obstacle {
                    x,
                    z,
                    reach: 0.5 * gw[k] + p.bank_m + 0.75 * cell,
                    chain: ci as u32,
                    laid: false,
                    to_end: (c.len() - i) as f64 * cell,
                });
            }
        }
        let mut laid = vec![false; chains.len()];
        let mut traces: Vec<Trace> = vec![Trace::default(); chains.len()];
        // The point of its chain's trace nearest to each laid node.
        let mut trace_at = vec![u32::MAX; n];
        let mut segs = Vec::new();
        for &ci in &sequence {
            let c = &chains[ci][..kept[ci]];
            let (x0, z0) = centre(c[0]);
            let node = |k: usize, x: f64, z: f64, lvl: f32| Node {
                x,
                z,
                half: 0.5 * gw[k],
                depth: gd[k],
                level: f64::from(lvl),
                mature: mature[k],
            };
            let mut pts = vec![node(c[0], 0.0, 0.0, level[c[0]])];
            for w in c.windows(2) {
                let (k, m) = (w[0], w[1]);
                let last = *pts.last().expect("node");
                let (mx, mz) = offset_to(k, m);
                let (sx, sz) = (mx + off[m].0 - off[k].0, mz + off[m].1 - off[k].1);
                pts.push(node(m, last.x + sx, last.z + sz, level[m]));
            }
            let kn = *c.last().expect("node");
            let lastp = *pts.last().expect("node");
            let joins = ends_on[ci];
            match (joins, down(kn)) {
                (Some(m), _) => {
                    let (px, pz) = placed[m].unwrap_or_else(|| centre(m));
                    let (ax, az) = (wrap_f64(x0 + lastp.x), wrap_f64(z0 + lastp.z));
                    pts.push(Node {
                        x: lastp.x + delta_f64(ax, px),
                        z: lastp.z + delta_f64(az, pz),
                        // The tributary keeps its width into the main stem.
                        half: lastp.half,
                        depth: lastp.depth,
                        ..node(m, 0.0, 0.0, level[m])
                    });
                }
                (None, Some(m)) => {
                    let (mx, mz) = offset_to(kn, m);
                    pts.push(Node {
                        x: lastp.x + mx - off[kn].0,
                        z: lastp.z + mz - off[kn].1,
                        ..node(kn, 0.0, 0.0, end[kn])
                    });
                }
                (None, None) => {}
            }
            // Catmull-Rom samples of the valley axis, with the attributes interpolated; the
            // sample of each chain node is noted.
            let mut base: Vec<Node> = Vec::new();
            let mut node_at: Vec<(usize, usize)> = Vec::new();
            let np = pts.len();
            for i in 0..np.saturating_sub(1) {
                let p1 = pts[i];
                let p2 = pts[i + 1];
                let p0 = if i > 0 { pts[i - 1] } else { p1 };
                let p3 = if i + 2 < np { pts[i + 2] } else { p2 };
                let len = (p2.x - p1.x).det_hypot(p2.z - p1.z);
                let ds = (2.0 * p1.half).clamp(4.0, 40.0);
                let pieces = (len / ds).ceil().max(1.0) as usize;
                for s in 0..pieces {
                    let t = s as f64 / pieces as f64;
                    let cr = |a: f64, b: f64, cc: f64, dd: f64| {
                        let (t2, t3) = (t * t, t * t * t);
                        0.5 * (2.0 * b
                            + (cc - a) * t
                            + (2.0 * a - 5.0 * b + 4.0 * cc - dd) * t2
                            + (3.0 * b - a - 3.0 * cc + dd) * t3)
                    };
                    let l = |a: f64, b: f64| a + (b - a) * t;
                    if s == 0 && i < c.len() {
                        node_at.push((base.len(), c[i]));
                    }
                    base.push(Node {
                        x: cr(p0.x, p1.x, p2.x, p3.x),
                        z: cr(p0.z, p1.z, p2.z, p3.z),
                        half: l(p1.half, p2.half),
                        depth: l(p1.depth, p2.depth),
                        level: l(p1.level, p2.level),
                        mature: l(p1.mature, p2.mature),
                    });
                }
            }
            if let Some(&last) = pts.last() {
                base.push(last);
            }
            if base.len() < 2 {
                continue;
            }
            let axis = Axis::new(base);
            // A point of the trace is blocked by another river it comes too close to, except
            // around a confluence (the last stretch of a tributary, on either side).
            let total = axis.length();
            let blocked = |q: &PathPoint, reach: f64| {
                let (x, z) = (wrap_f64(x0 + q.x), wrap_f64(z0 + q.z));
                let near_end = |to_end: f64, lim: f64| to_end < 4.0 * lim;
                let r = (WORLD_SIZE_F64 / OBSTACLE_CELL) as i64;
                let (i, j) = ((x / OBSTACLE_CELL) as i64, (z / OBSTACLE_CELL) as i64);
                (-1..=1).any(|dj| {
                    (-1..=1).any(|di| {
                        let key = ((j + dj).rem_euclid(r) * r + (i + di).rem_euclid(r)) as u32;
                        obstacles.get(&key).is_some_and(|v| {
                            v.iter().any(|o| {
                                if o.chain as usize == ci || (!o.laid && laid[o.chain as usize]) {
                                    return false;
                                }
                                let lim = reach + o.reach;
                                if (target[o.chain as usize] as usize == ci
                                    && near_end(o.to_end, lim))
                                    || (target[ci] == o.chain && near_end(total - q.u, lim))
                                {
                                    return false;
                                }
                                delta_f64(o.x, x).det_hypot(delta_f64(o.z, z)) < lim
                            })
                        })
                    })
                })
            };
            let seed = mix64(0x6D65_616E ^ c[0] as u64);
            // Meanders fade out before any end: a confluence, the sea, a lake.
            let ends = joins.is_some() || down(kn).is_some();
            let mut path = meander(&axis, ends, seed, p, &blocked);
            // The surface never rises downstream, even where a loop turns back up the valley.
            let mut lvl = f64::INFINITY;
            let mut attrs: Vec<Node> = path
                .iter()
                .map(|q| {
                    let mut a = axis.attr(q.u);
                    lvl = lvl.min(a.level);
                    a.level = lvl;
                    a
                })
                .collect();
            // Distance to the sea at the end of the trace (where a river reaches the coast, or
            // where a tributary joins its main stem), and the index of that end.
            let mut sea_end = (f64::INFINITY, path.len() - 1);
            let mut at_sea = false;
            match (joins, down(kn)) {
                (Some(m), _) if trace_at[m] != u32::MAX => {
                    let main = &traces[chain_of[m] as usize];
                    let at = trace_at[m] as usize;
                    if let Some(jp) =
                        confluence(&mut path, &mut attrs, main, (x0, z0), at, p.bank_m)
                    {
                        sea_end = (main.sea[jp], path.len() - 1);
                    }
                }
                (None, Some(m)) => {
                    let coast = path.len() - 1;
                    let _ = extend_mouth(&mut path, &mut attrs, ground, (x0, z0));
                    if !lake(m).is_finite() {
                        sea_end = (0.0, coast);
                        at_sea = true;
                    }
                }
                _ => {}
            }
            let mut arc = vec![0.0f64; path.len()];
            for j in 1..path.len() {
                let (a, b) = (path[j - 1], path[j]);
                arc[j] = arc[j - 1] + (b.x - a.x).det_hypot(b.z - a.z);
            }
            let sea: Vec<f64> = arc
                .iter()
                .map(|&a| sea_end.0 + arc[sea_end.1] - a)
                .collect();
            // The water as laid in the chunks: the main arm narrows past a delta split (the
            // trace that tributaries see keeps its width), and the side arms are added.
            let mut seg_attrs = attrs.clone();
            let arms = if at_sea {
                let coast = sea_end.1;
                distributaries(&path, &mut seg_attrs, &sea, coast, ground, (x0, z0), seed)
            } else {
                Vec::new()
            };
            // Where each chain node lies on the trace: the nearest point within a wavelength
            // along the axis (a tributary then joins the main stem where it passes closest).
            let mut q = 0;
            for &(j, k) in &node_at {
                let (s, a) = (axis.s[j], axis.nodes[j]);
                let r = p.meander_wavelength[1] * 2.0 * a.half.max(0.5);
                while q + 1 < path.len() && path[q].u < s - r {
                    q += 1;
                }
                let best = path[q..]
                    .iter()
                    .enumerate()
                    .take_while(|(_, t)| t.u <= s + r)
                    .min_by(|(_, t), (_, o)| {
                        let d = |t: &PathPoint| (t.x - a.x).det_hypot(t.z - a.z);
                        d(t).total_cmp(&d(o))
                    })
                    .map_or(q, |(i, _)| q + i);
                let b = path[best];
                placed[k] = Some((wrap_f64(x0 + b.x), wrap_f64(z0 + b.z)));
                trace_at[k] = best as u32;
            }
            laid[ci] = true;
            traces[ci] = Trace {
                pts: path
                    .iter()
                    .map(|t| (wrap_f64(x0 + t.x), wrap_f64(z0 + t.z)))
                    .collect(),
                half: attrs.iter().map(|a| a.half).collect(),
                level: attrs.iter().map(|a| a.level).collect(),
                sea: sea.clone(),
            };
            // The trace as obstacles, a point every 16 m at least (their reach covers the gap).
            let mut next = 0.0;
            let mut arc = 0.0;
            for (j, t) in path.iter().enumerate() {
                if j > 0 {
                    let o = path[j - 1];
                    arc += (t.x - o.x).det_hypot(t.z - o.z);
                }
                if arc < next && j + 1 < path.len() {
                    continue;
                }
                next = arc + 16.0;
                let (x, z) = (wrap_f64(x0 + t.x), wrap_f64(z0 + t.z));
                obstacles.entry(obs_key(x, z)).or_default().push(Obstacle {
                    x,
                    z,
                    reach: axis.attr(t.u).half + p.bank_m + 12.0,
                    chain: ci as u32,
                    laid: true,
                    to_end: axis.length() - t.u,
                });
            }
            let bars = gravel_bars(&path, &seg_attrs, &sea, seed, p);
            let none = vec![
                0.0;
                path.len()
                    .max(arms.iter().map(|a| a.0.len()).max().unwrap_or(0))
            ];
            let pieces = std::iter::once((&path, &seg_attrs, &sea, &bars))
                .chain(arms.iter().map(|(p, a, d)| (p, a, d, &none)));
            for (path, attrs, sea, bar) in pieces {
                for j in 0..path.len().saturating_sub(1) {
                    let (a, b) = (attrs[j], attrs[j + 1]);
                    let (qa, qb) = (path[j], path[j + 1]);
                    let f = |v: f64| v as f32;
                    segs.push(Seg {
                        ax: wrap_f64(x0 + qa.x),
                        az: wrap_f64(z0 + qa.z),
                        dx: f(qb.x - qa.x),
                        dz: f(qb.z - qa.z),
                        half: [f(a.half), f(b.half)],
                        depth: [f(a.depth), f(b.depth)],
                        level: [f(a.level), f(b.level)],
                        sea: [f(sea[j]), f(sea[j + 1])],
                        bar: [f(bar[j]), f(bar[j + 1])],
                    });
                }
            }
        }
        let valley_r = if p.valley_slope > 0.0 {
            p.valley_height_m / p.valley_slope
        } else {
            0.0
        };
        let ires = (WORLD_SIZE_F64 / INDEX_CELL).round() as usize;
        let mut index = Vec::new();
        for (s, g) in segs.iter().enumerate() {
            let r = f64::from(g.half[0].max(g.half[1])) + p.bank_m + valley_r + BAR_MAX_M + 1.0;
            let (x0, x1) = (
                g.ax + f64::from(g.dx.min(0.0)),
                g.ax + f64::from(g.dx.max(0.0)),
            );
            let (z0, z1) = (
                g.az + f64::from(g.dz.min(0.0)),
                g.az + f64::from(g.dz.max(0.0)),
            );
            let ci = |v: f64| (v / INDEX_CELL).floor() as i64;
            let wrap_i = |v: i64| v.rem_euclid(ires as i64) as usize;
            for j in ci(z0 - r)..=ci(z1 + r) {
                for i in ci(x0 - r)..=ci(x1 + r) {
                    index.push(((wrap_i(j) * ires + wrap_i(i)) as u32, s as u32));
                }
            }
        }
        index.sort_unstable();
        index.dedup();
        Self {
            segs,
            index,
            res: ires,
            bank: p.bank_m,
            valley_r,
            valley_slope: p.valley_slope,
        }
    }

    /// Number of trace segments.
    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    /// Maximum side slope of the valleys, m/m.
    pub fn valley_slope(&self) -> f64 {
        self.valley_slope
    }

    /// The river at world position `(x, z)` (column centre), if any.
    pub fn at(&self, x: f64, z: f64) -> Option<RiverHit> {
        self.at_info(x, z).map(|h| h.hit)
    }

    /// [`Self::at`], with where the column lies with respect to the river ([`RiverAt`]).
    pub fn at_info(&self, x: f64, z: f64) -> Option<RiverAt> {
        let i = (wrap_f64(x) / INDEX_CELL).floor() as usize % self.res;
        let j = (wrap_f64(z) / INDEX_CELL).floor() as usize % self.res;
        let key = (j * self.res + i) as u32;
        let lo = self.index.partition_point(|e| e.0 < key);
        // (rank, segment, position along it, distance / half width, bar width, beyond edge)
        let mut best: Option<(f64, &Seg, f64, f64, f64, f64)> = None;
        for &(c, s) in &self.index[lo..] {
            if c != key {
                break;
            }
            let g = &self.segs[s as usize];
            let (px, pz) = (delta_f64(g.ax, x), delta_f64(g.az, z));
            let (dx, dz) = (f64::from(g.dx), f64::from(g.dz));
            let len2 = dx * dx + dz * dz;
            let t = if len2 > 0.0 {
                ((px * dx + pz * dz) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (ex, ez) = (px - t * dx, pz - t * dz);
            let half = f64::from(g.half[0]) + (f64::from(g.half[1]) - f64::from(g.half[0])) * t;
            // Cheap reject before the square root.
            let reach = half + self.bank + self.valley_r + BAR_MAX_M;
            if ex * ex + ez * ez > reach * reach {
                continue;
            }
            let dist = ex.det_hypot(ez);
            let e = dist - half;
            // On the side of a gravel bar, the bar comes first: the bank and the valley start
            // beyond it. Rank: in a channel (negative), then on a bar (tiny), then by the
            // distance beyond the bank line.
            let bar = f64::from(g.bar[0]) + (f64::from(g.bar[1]) - f64::from(g.bar[0])) * t;
            let left = dx * ez - dz * ex > 0.0;
            let bar_w = if bar != 0.0 && (bar > 0.0) == left {
                bar.abs()
            } else {
                0.0
            };
            let rank = if e <= 0.0 {
                e
            } else if e < bar_w {
                1e-6 * e / bar_w
            } else {
                e - bar_w + 1e-6
            };
            if best.is_none_or(|b| rank < b.0) {
                best = Some((rank, g, t, dist / half.max(1e-3), bar_w, e));
            }
        }
        let (_, g, t, frac, bar_w, e) = best?;
        let lerp = |v: [f32; 2]| f64::from(v[0]) + (f64::from(v[1]) - f64::from(v[0])) * t;
        let water_top = lerp(g.level).round() as i32;
        let sea = if g.sea[0].is_finite() && g.sea[1].is_finite() {
            lerp(g.sea)
        } else {
            f64::INFINITY
        };
        let at = |hit, shore, past_bar| {
            Some(RiverAt {
                hit,
                sea,
                shore,
                past_bar,
            })
        };
        if e <= 0.0 {
            let blocks = (lerp(g.depth) * (1.0 - frac * frac)).ceil().max(1.0) as i32;
            let hit = RiverHit::Channel {
                water_top,
                bed: water_top - 1 - blocks,
            };
            // The water on the side of a bar counts as by the bar (no trunk there).
            let past_bar = if bar_w > 0.0 { 0.0 } else { f64::INFINITY };
            return at(hit, -e, past_bar);
        }
        if e < bar_w {
            // Under one block of water over its inner third, level with the water over the
            // next, one block above it at the back (rising towards the floodplain).
            let top = if e < bar_w / 3.0 {
                water_top - 2
            } else if e < 2.0 * bar_w / 3.0 {
                water_top - 1
            } else {
                water_top
            };
            return at(RiverHit::Bar { top, water_top }, 0.0, f64::INFINITY);
        }
        // Beyond a bar, the bank and the valley start at its back.
        let past_bar = if bar_w > 0.0 {
            e - bar_w
        } else {
            f64::INFINITY
        };
        let e = e - bar_w;
        if e > self.bank + self.valley_r {
            return None;
        }
        if e > self.bank {
            let hit = RiverHit::Valley {
                top: water_top - 1,
                d: e - self.bank,
            };
            return at(hit, 0.0, past_bar);
        }
        at(RiverHit::Bank { top: water_top - 1 }, 0.0, past_bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(angle: f64) -> RiverParams {
        RiverParams {
            min_width_m: 1.5,
            bank_m: 2.0,
            smooth_passes: 2,
            gauge: Gauge::Game,
            min_order: 1,
            order_width_m: vec![6.0, 10.0],
            order_depth_m: vec![2.0, 3.0],
            meander_wavelength: [10.0, 18.0],
            meander_angle_deg: [0.0, angle],
            meander_jitter: 0.0,
            meander_swing: 0.0,
            meander_skew: 0.03,
            meander_max_amplitude: 10.0,
            meander_small: 1.0,
            meander_flat: 0.005,
            meander_steep: 0.03,
            bar_share: 0.0,
            bar_radius: 3.5,
            bar_width_m: [3.0, 8.0],
            valley_slope: 0.6,
            valley_height_m: 12.0,
        }
    }

    /// A straight river along +x on row 0 of a 32 m grid (crossing the x seam), falling
    /// `fall` m per cell from x = 2000 m to the sea, with (`pit`) a pit that must not raise the
    /// surface downstream.
    fn straight(p: &RiverParams, fall: f32, pit: bool) -> Rivers {
        straight_to(p, fall, pit, 0)
    }

    /// [`straight`] reaching the sea over a flat `shelf` cells wide, 0.5 m under water.
    fn straight_to(p: &RiverParams, fall: f32, pit: bool, shelf: usize) -> Rivers {
        let res = (WORLD_SIZE_F64 / 32.0) as usize;
        let cell = 32.0;
        let len = 70usize;
        let start = res - 40;
        let on = |i: usize| (i + res - start) % res < len;
        let dir = PeriodicGrid::from_fn(
            res,
            res,
            cell,
            |i, j| {
                if j == 0 && on(i) { 0 } else { NO_DIR }
            },
        );
        let width = PeriodicGrid::from_fn(
            res,
            res,
            cell,
            |i, j| {
                if j == 0 && on(i) { 4.0 } else { 0.0 }
            },
        );
        let depth = width.map(|&w| w / 2.0);
        let ground = PeriodicGrid::from_fn(res, res, cell, |i, j| {
            let s = (i + res - start) % res;
            if j == 0 && on(i) {
                if pit && s == 30 {
                    5.0
                } else {
                    10.0 + fall * (70 - s) as f32
                }
            } else if j == 0 && (len..len + shelf).contains(&s) {
                -0.5
            } else {
                -5.0
            }
        });
        Rivers::new(
            &dir,
            &width,
            &depth,
            &ground,
            &ground.map(|_| f32::NEG_INFINITY),
            &vec![false; res * res],
            &|_| 1.0,
            p,
        )
    }

    #[test]
    fn surface_never_rises_downstream_and_crosses_the_seam() {
        let r = straight(&params(0.0), 1.0, true);
        assert!(!r.is_empty());
        let z = 16.5;
        let mut prev = i32::MAX;
        let x0 = WORLD_SIZE_F64 - 40.0 * 32.0;
        for k in 0..(69 * 32) {
            let x = wrap_f64(x0 + 16.5 + f64::from(k));
            match r.at(x, z) {
                Some(RiverHit::Channel { water_top, bed }) => {
                    assert!(water_top <= prev, "rises at x = {x}");
                    // Game gauge, order 1: 2 m deep in the middle.
                    assert!(bed <= water_top - 3, "x = {x}");
                    prev = water_top;
                }
                other => panic!("no channel at x = {x}: {other:?}"),
            }
        }
        // After the pit (cell 30, 5 m) the surface stays at or below 5 m.
        assert!(prev <= 5);
    }

    #[test]
    fn channel_bank_valley_then_nothing() {
        let r = straight(&params(0.0), 1.0, true);
        let x = 500.5;
        assert!(matches!(r.at(x, 16.5), Some(RiverHit::Channel { .. })));
        assert!(matches!(r.at(x, 16.5 + 4.0), Some(RiverHit::Bank { .. })));
        assert!(matches!(
            r.at(x, 16.5 + 10.0),
            Some(RiverHit::Valley { .. })
        ));
        assert_eq!(r.at(x, 16.5 + 40.0), None);
    }

    /// On a gentle slope the trace meanders away from the straight line; on a steep one it
    /// stays close to it.
    #[test]
    fn meanders_on_gentle_slopes_only() {
        let off_axis = |r: &Rivers| {
            (0..2_000)
                .map(|k| {
                    let x = 200.5 + f64::from(k);
                    (-40..=40)
                        .map(|dz| 16.5 + f64::from(dz))
                        .filter(|&z| matches!(r.at(x, z), Some(RiverHit::Channel { .. })))
                        .map(|z| (z - 16.5).abs())
                        .fold(0.0f64, f64::max)
                })
                .fold(0.0f64, f64::max)
        };
        let gentle = straight(&params(75.0), 0.05, false);
        let steep = straight(&params(75.0), 3.0, false);
        assert!(off_axis(&gentle) > 12.0, "{}", off_axis(&gentle));
        assert!(off_axis(&steep) < 6.0, "{}", off_axis(&steep));
    }

    /// A straight valley axis along +x, `len` m long, falling `fall` m/m, of uniform width and
    /// maturity.
    fn axis(len: f64, half: f64, fall: f64, mature: f64) -> Axis {
        Axis::new(
            (0..=(len / 8.0) as usize)
                .map(|i| {
                    let x = i as f64 * 8.0;
                    Node {
                        x,
                        z: 0.0,
                        half,
                        depth: 2.0,
                        level: 100.0 - fall * x,
                        mature,
                    }
                })
                .collect(),
        )
    }

    fn sinuosity(path: &[PathPoint], axis: &Axis) -> f64 {
        let l: f64 = path
            .windows(2)
            .map(|w| (w[1].x - w[0].x).det_hypot(w[1].z - w[0].z))
            .sum();
        l / axis.length()
    }

    fn mature_params() -> RiverParams {
        RiverParams {
            meander_angle_deg: [15.0, 110.0],
            meander_jitter: 0.3,
            meander_swing: 0.5,
            ..params(0.0)
        }
    }

    /// With the default gauge, the narrowest river is at least 3 blocks wide.
    #[test]
    fn channels_are_at_least_three_blocks_wide() {
        let p = RiverParams {
            min_order: 1,
            ..crate::terrain::VoxelConfig::default().river_params()
        };
        assert!(p.order_width_m[0] >= 3.0 * 1.5);
        let r = straight(
            &RiverParams {
                meander_angle_deg: [0.0, 0.0],
                ..p
            },
            1.0,
            false,
        );
        // From 1 200 m before the x seam to 900 m after it.
        for k in 0..2_100 {
            let x = wrap_f64(-1_199.5 + f64::from(k));
            let wet = (-20..=20)
                .filter(|&dz| {
                    matches!(
                        r.at(x, 16.5 + f64::from(dz)),
                        Some(RiverHit::Channel { .. })
                    )
                })
                .count();
            assert!(wet >= 3, "{wet} blocks at x = {x}");
        }
    }

    /// A mature river on a flat floodplain meanders strongly, never touches itself, ends
    /// exactly at both ends of its axis, and is the same twice.
    #[test]
    fn mature_meanders_keep_clear_of_themselves() {
        let p = mature_params();
        let a = axis(6_000.0, 5.0, 0.0005, 1.0);
        let path = meander(&a, false, 7, &p, &|_, _| false);
        let bends = path.last().expect("path").bend + 1;
        assert!(!crowded(&path, &a, p.bank_m, bends).iter().any(|&b| b));
        let s = sinuosity(&path, &a);
        assert!(s > 1.5, "sinuosity {s}");
        let (first, last) = (path[0], *path.last().expect("path"));
        assert!(first.x.abs() < 1e-6 && first.z.abs() < 1e-6);
        assert!((last.x - a.length()).abs() < 1e-6 && last.z.abs() < 1e-6);
        let again = meander(&a, false, 7, &p, &|_, _| false);
        assert_eq!(path.len(), again.len());
        assert!(
            path.iter()
                .zip(&again)
                .all(|(p, q)| p.x.to_bits() == q.x.to_bits() && p.z.to_bits() == q.z.to_bits())
        );
    }

    /// A young river (maturity 0) barely wanders; another river in the way flattens the bends.
    #[test]
    fn young_or_hemmed_in_rivers_meander_less() {
        let p = mature_params();
        let young = axis(6_000.0, 5.0, 0.0005, 0.0);
        let s = sinuosity(&meander(&young, false, 7, &p, &|_, _| false), &young);
        assert!(s < 1.1, "sinuosity {s}");
        let a = axis(6_000.0, 5.0, 0.0005, 1.0);
        // A river along z = 30 m: the bends must stay clear of it.
        let path = meander(&a, false, 7, &p, &|q, r| q.z > 30.0 - r - 10.0);
        let worst = path.iter().fold(f64::MIN, |m, q| m.max(q.z));
        assert!(worst < 30.0, "reaches z = {worst}");
    }

    /// A tributary heading upstream into a straight main stem (along +x at z = 0, 10 m half
    /// width) is cut before the main channel and arrives downstream, at about 45°, without
    /// crossing it.
    #[test]
    fn tributaries_join_downstream_without_crossing() {
        let main = Trace {
            pts: (0..400)
                .map(|i| (1_000.0 + f64::from(i) * 4.0, 5_000.0))
                .collect(),
            half: vec![10.0; 400],
            level: vec![10.0; 400],
            sea: vec![f64::INFINITY; 400],
        };
        // From (2 000, 5 150) towards (1 600, 5 000): against the current, then a hook that
        // would cross the main channel.
        let (x0, z0) = (2_000.0, 5_150.0);
        let mut path: Vec<PathPoint> = (0..=60)
            .map(|i| {
                let s = f64::from(i) / 60.0;
                PathPoint {
                    x: -400.0 * s,
                    z: -150.0 * s - 40.0 * (s * 3.0).min(1.0) * s,
                    u: 200.0 * s,
                    bend: 0,
                }
            })
            .collect();
        let mut attrs = vec![
            Node {
                x: 0.0,
                z: 0.0,
                half: 3.0,
                depth: 1.5,
                level: 12.0,
                mature: 1.0,
            };
            path.len()
        ];
        confluence(&mut path, &mut attrs, &main, (x0, z0), 150, 2.0);
        let n = path.len();
        // Inside the main channel only at the very end.
        let inside = |q: &PathPoint| (z0 + q.z - 5_000.0).abs() < 10.0;
        let first = path.iter().position(inside).expect("reaches the main stem");
        assert!(
            path[first..].iter().all(inside),
            "leaves the main channel again"
        );
        assert!(
            path[..first].iter().all(|q| z0 + q.z > 5_000.0),
            "crosses the main stem"
        );
        // Arrives heading downstream (+x), at most 60° off the main flow.
        let (a, b) = (path[n - 2], path[n - 1]);
        let (dx, dz) = (b.x - a.x, b.z - a.z);
        assert!(dx > 0.5 * dx.det_hypot(dz), "arrival ({dx}, {dz})");
        // The surface never rises downstream and ends at the main stem's.
        assert!(attrs.windows(2).all(|w| w[1].level <= w[0].level));
        assert!((attrs[n - 1].level - 10.0).abs() < 1e-9);
    }

    /// A river reaching the sea over a shallow flat carries its channel across it, to open
    /// water, and no further.
    #[test]
    fn mouths_cross_shallow_flats_to_open_water() {
        let r = straight_to(&params(0.0), 1.0, false, 6);
        // The river ends at x = 960 m; the flat runs to 1 152 m, open water beyond.
        for x in [1_000.5, 1_100.5] {
            assert!(
                matches!(r.at(x, 16.5), Some(RiverHit::Channel { .. })),
                "no channel over the flat at x = {x}"
            );
        }
        assert_eq!(r.at(1_400.5, 16.5), None);
        // Past the coast, the distance to the sea is negative.
        let sea = r.at_info(1_100.5, 16.5).expect("channel").sea;
        assert!(sea < 0.0, "{sea}");
        let sea = r.at_info(500.5, 16.5).expect("channel").sea;
        assert!(sea > 400.0, "{sea}");
    }

    /// Gravel bars lie on the inside of tight bends, only when drawn, and never in the
    /// channel.
    #[test]
    fn gravel_bars_on_the_inside_of_bends() {
        let bars = |share: f64| {
            let p = RiverParams {
                bar_share: share,
                bar_radius: 6.0,
                ..params(110.0)
            };
            let r = straight(&p, 0.05, false);
            let mut n = 0;
            for k in 0..2_000 {
                for dz in -60..=60 {
                    let (x, z) = (wrap_f64(-1_199.5 + f64::from(k)), 16.5 + f64::from(dz));
                    if let Some(RiverHit::Bar { top, water_top }) = r.at(x, z) {
                        assert!((water_top - 2..=water_top).contains(&top));
                        n += 1;
                    }
                }
            }
            n
        };
        assert_eq!(bars(0.0), 0);
        assert!(bars(1.0) > 100, "{}", bars(1.0));
    }

    #[test]
    fn frozen_cells_carry_no_water() {
        let res = (WORLD_SIZE_F64 / 32.0) as usize;
        let dir = PeriodicGrid::from_fn(
            res,
            res,
            32.0,
            |i, j| {
                if j == 0 && i < 50 { 0 } else { NO_DIR }
            },
        );
        let width = dir.map(|&d| if d == 0 { 4.0 } else { 0.0 });
        let depth = width.clone();
        let ground = PeriodicGrid::from_fn(res, res, 32.0, |i, _| 100.0 - i as f32);
        let frozen: Vec<bool> = (0..res * res).map(|k| k % res < 20 && k < res).collect();
        let r = Rivers::new(
            &dir,
            &width,
            &depth,
            &ground,
            &ground.map(|_| f32::NEG_INFINITY),
            &frozen,
            &|_| 1.0,
            &params(0.0),
        );
        assert_eq!(r.at(10.0 * 32.0 + 16.5, 16.5), None);
        assert!(matches!(
            r.at(30.0 * 32.0 + 16.5, 16.5),
            Some(RiverHit::Channel { .. })
        ));
    }
}
