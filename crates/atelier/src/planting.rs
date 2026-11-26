//! Planting the plot with one species: three rows (smallest, target and largest size of the
//! species), each with the four orientations (and as many variants), then a stand at the biome's real density drawn
//! like the game's vegetation cells (`cell_draw`). Trees are stamped by the chunk generator's
//! rule: a model block goes into the air above the ground, the trunk wins over the leaves.

use std::collections::BTreeMap;

use nascio_chunk::block::{AIR, BlockId};
use nascio_voxel::vegetation::{Part, SpeciesModels, cell_draw, rotate};

use crate::plot::{Change, Plot};

/// A planted tree: trunk's first column `(x, z)`, first block above the ground `base`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub x: i32,
    pub z: i32,
    pub base: i32,
    pub height: i32,
    pub rot: u8,
    /// Which of the models of its height.
    pub variant: u8,
}

impl Placed {
    /// The tree's blocks in plot coordinates, with their part (the game's stamping, alone).
    pub fn blocks(&self, m: &SpeciesModels) -> Vec<([i32; 3], Part)> {
        m.model(self.height, self.variant)
            .iter()
            .map(|&(dx, dy, dz, part)| {
                let (dx, dz) = rotate(dx, dz, self.rot, m.trunk_width);
                ([self.x + dx, self.base + dy, self.z + dz], part)
            })
            .collect()
    }

    /// Box of the tree's blocks, `(lo, hi)` included.
    pub fn bounds(&self, m: &SpeciesModels) -> ([i32; 3], [i32; 3]) {
        let mut lo = [self.x, self.base, self.z];
        let mut hi = lo;
        for (p, _) in self.blocks(m) {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo, hi)
    }
}

/// What to plant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// First air block above the ground.
    pub ground_y: i32,
    /// Free border around the rows, blocks.
    pub margin: i32,
    /// Density of the stand (share of the cells holding a tree), side of its cells and free
    /// blocks between trunks (the game's `plant_cell_m` and `plant_trunk_gap`).
    pub density: f64,
    pub cell: i32,
    pub gap: i32,
    /// Hash salt of the stand's cells.
    pub salt: u64,
    /// Columns kept free, `[x0, z0, x1, z1]` (ends excluded): a tree reaching them is not
    /// planted.
    pub free: [i32; 4],
}

/// Whether column `(x, z)` is in `rect` (`[x0, z0, x1, z1]`, ends excluded).
pub fn in_rect(rect: [i32; 4], x: i32, z: i32) -> bool {
    (rect[0]..rect[2]).contains(&x) && (rect[1]..rect[3]).contains(&z)
}

/// The trees of the rows and of the stand, in a fixed order.
pub fn layout(m: &SpeciesModels, size: [i32; 3], l: &Layout) -> Vec<Placed> {
    let reach = m.reach();
    let w = m.trunk_width;
    // Rows: one tree per orientation, spaced so that crowns do not touch.
    let step = (2 * reach + w + 2).max(4);
    let mut out = Vec::new();
    let x0 = l.margin + reach;
    let mut z = l.margin + reach;
    for size_draw in [0.0, 0.5, 1.0] {
        let height = m.height(size_draw);
        for rot in 0..4u8 {
            let t = Placed {
                x: x0 + i32::from(rot) * step,
                z,
                base: l.ground_y,
                height,
                rot,
                // Spread over the variants (which may go by age).
                variant: (i32::from(rot) * (m.variants() - 1) / 3) as u8,
            };
            if clear_of(m, &t, l.free) {
                out.push(t);
            }
        }
        z += step;
    }
    // The stand: the rest of the plot, beyond the rows.
    let gap = l.gap.max(1);
    let cell = l.cell.max(w + gap);
    let z_stand = z - reach;
    for cj in z_stand.div_euclid(cell) + 1..size[2] / cell {
        for ci in 0..size[0] / cell {
            let d = cell_draw(l.salt, i64::from(ci), i64::from(cj));
            if d.u >= l.density {
                continue;
            }
            let (ox, oz) = d.offset(cell, gap, w);
            let t = Placed {
                x: ci * cell + ox,
                z: cj * cell + oz,
                base: l.ground_y,
                height: m.height(d.size),
                rot: d.rot,
                variant: d.variant,
            };
            if clear_of(m, &t, l.free) {
                out.push(t);
            }
        }
    }
    out
}

/// Whether a tree stays out of `rect`'s columns.
fn clear_of(m: &SpeciesModels, t: &Placed, rect: [i32; 4]) -> bool {
    let (lo, hi) = t.bounds(m);
    hi[0] < rect[0] || lo[0] >= rect[2] || hi[2] < rect[1] || lo[2] >= rect[3]
}

/// Stamps trees into the plot (the generator's rule: into the air above the ground, the trunk
/// over the leaves where two trees overlap); returns the changes.
pub fn stamp(plot: &mut Plot, m: &SpeciesModels, trees: &[Placed], ground_y: i32) -> Vec<Change> {
    let mut cells: BTreeMap<[i32; 3], Part> = BTreeMap::new();
    for t in trees {
        for (p, part) in t.blocks(m) {
            if p[1] < ground_y {
                continue;
            }
            let e = cells.entry(p).or_insert(part);
            if part > *e {
                *e = part;
            }
        }
    }
    let mut out = Vec::new();
    for (p, part) in cells {
        if plot.get(p) == AIR {
            out.extend(plot.set(p, m.block(part)));
        }
    }
    out
}

/// The tree whose blocks include `p`, if any (the last planted wins).
pub fn tree_at(trees: &[Placed], m: &SpeciesModels, p: [i32; 3]) -> Option<Placed> {
    trees
        .iter()
        .rev()
        .find(|t| t.blocks(m).iter().any(|(q, _)| *q == p))
        .copied()
}

/// Blocks a model puts, by id (for tests and the panel).
pub fn count(plot: &Plot, id: BlockId) -> usize {
    plot.blocks().iter().filter(|&&b| b == id).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nascio_voxel::block::Blocks;
    use nascio_voxel::vegetation::reference_species;

    fn spruce() -> SpeciesModels {
        SpeciesModels::new(&reference_species()[0], &Blocks::builtin()).unwrap()
    }

    fn lay(density: f64) -> Layout {
        Layout {
            ground_y: 20,
            margin: 4,
            density,
            cell: 8,
            gap: 2,
            salt: 7,
            free: [0; 4],
        }
    }

    #[test]
    fn no_tree_reaches_the_free_zone() {
        let m = spruce();
        let free = [64, 0, 128, 48];
        let l = Layout { free, ..lay(1.0) };
        let trees = layout(&m, [128, 128, 128], &l);
        assert!(trees.len() > 12);
        for t in &trees {
            for (p, _) in t.blocks(&m) {
                assert!(!in_rect(free, p[0], p[2]), "{t:?}");
            }
        }
    }

    #[test]
    fn a_planted_tree_is_the_game_model_block_by_block() {
        let m = spruce();
        let b = Blocks::builtin();
        for rot in 0..4u8 {
            for h in [m.height(0.0), m.height(0.5), m.height(1.0)] {
                let mut plot = Plot::flat([4, 2, 4], 20, b.ids.grass, b.ids.dirt);
                let t = Placed {
                    x: 60,
                    z: 60,
                    base: 20,
                    height: h,
                    rot,
                    variant: 0,
                };
                stamp(&mut plot, &m, &[t], 20);
                // The game's model, turned by the game's rotation.
                let mut want: Vec<([i32; 3], BlockId)> = m
                    .model(h, 0)
                    .iter()
                    .map(|&(dx, dy, dz, part)| {
                        let (dx, dz) = rotate(dx, dz, rot, m.trunk_width);
                        ([60 + dx, 20 + dy, 60 + dz], m.block(part))
                    })
                    .collect();
                want.sort_unstable();
                let mut got = Vec::new();
                let [sx, sy, sz] = plot.size();
                for y in 20..sy {
                    for z in 0..sz {
                        for x in 0..sx {
                            let id = plot.get([x, y, z]);
                            if id != AIR {
                                got.push(([x, y, z], id));
                            }
                        }
                    }
                }
                got.sort_unstable();
                assert_eq!(got, want, "rot {rot}, height {h}");
            }
        }
    }

    #[test]
    fn rows_hold_three_sizes_and_four_orientations_and_the_stand_follows_density() {
        let m = spruce();
        let rows: Vec<_> = layout(&m, [128, 128, 128], &lay(0.0));
        assert_eq!(rows.len(), 12);
        let heights: std::collections::BTreeSet<_> = rows.iter().map(|t| t.height).collect();
        assert_eq!(heights.len(), 3);
        assert_eq!(*heights.first().unwrap(), m.height(0.0));
        assert_eq!(*heights.last().unwrap(), m.height(1.0));
        let all = layout(&m, [128, 128, 128], &lay(0.33));
        let stand = all.len() - 12;
        assert!(stand > 20, "stand of {stand}");
        assert_eq!(
            layout(&m, [128, 128, 128], &lay(0.33)),
            all,
            "deterministic"
        );
        // Trunks of the stand (one block wide) keep two free blocks between them.
        for (i, a) in all.iter().enumerate().skip(12) {
            for b in &all[i + 1..] {
                assert!((a.x - b.x).abs() > 2 || (a.z - b.z).abs() > 2);
            }
        }
        let mut plot = Plot::flat([4, 4, 4], 20, 3, 4);
        let changes = stamp(&mut plot, &m, &all, 20);
        assert!(!changes.is_empty());
        let t = all[5];
        assert_eq!(tree_at(&all, &m, [t.x, t.base, t.z]), Some(t));
    }
}
