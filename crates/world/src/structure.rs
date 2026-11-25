//! Hand-made structures (spec §5.1): one text TOML file per structure (`structures/<name>.toml`),
//! readable and diffable in git. A structure is a box of blocks with an anchor (the block put at
//! the placement point: the foot of the trunk for a tree), a palette of block names, and its
//! blocks in horizontal layers, bottom up: one string per row (`z`), one palette character per
//! block (`x`), `.` for nothing (the place keeps its block).
//!
//! Engine-agnostic: the structure workshop writes these files and the generator will read them.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::blocks::BlockRegistry;

/// Character of an empty cell (the place keeps its block).
pub const VOID: char = '.';
/// Largest structure, blocks (x, y, z).
pub const MAX_SIZE: [i32; 3] = [128, 256, 128];
/// Palette characters, in the order they are handed out.
const PALETTE_CHARS: &str =
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789#@$%&*+=?!~^<>";

/// A structure: `cells` indexed `x + sx (z + sz y)`, each a block name or nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Structure {
    pub name: String,
    /// Anchor inside the box, `[x, y, z]`.
    pub anchor: [i32; 3],
    /// Box size `[sx, sy, sz]`.
    pub size: [i32; 3],
    cells: Vec<Option<String>>,
}

/// The file as written (serde side).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    anchor: [i32; 3],
    size: [i32; 3],
    palette: BTreeMap<String, String>,
    #[serde(rename = "layer", default)]
    layers: Vec<FileLayer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileLayer {
    y: i32,
    rows: Vec<String>,
}

impl Structure {
    /// An empty structure (every cell void).
    pub fn empty(name: &str, size: [i32; 3], anchor: [i32; 3]) -> anyhow::Result<Self> {
        check_box(size, anchor)?;
        let n = (size[0] * size[1] * size[2]) as usize;
        Ok(Self {
            name: name.to_string(),
            anchor,
            size,
            cells: vec![None; n],
        })
    }

    fn index(&self, x: i32, y: i32, z: i32) -> usize {
        (x + self.size[0] * (z + self.size[2] * y)) as usize
    }

    fn inside(&self, x: i32, y: i32, z: i32) -> bool {
        (0..self.size[0]).contains(&x)
            && (0..self.size[1]).contains(&y)
            && (0..self.size[2]).contains(&z)
    }

    /// Block at `(x, y, z)` of the box (`None`: void or outside).
    pub fn get(&self, x: i32, y: i32, z: i32) -> Option<&str> {
        if !self.inside(x, y, z) {
            return None;
        }
        self.cells[self.index(x, y, z)].as_deref()
    }

    /// Sets a cell (outside the box: ignored).
    pub fn set(&mut self, x: i32, y: i32, z: i32, block: Option<&str>) {
        if self.inside(x, y, z) {
            let i = self.index(x, y, z);
            self.cells[i] = block.map(str::to_string);
        }
    }

    /// Non-void blocks as `(dx, dy, dz, name)`, offsets from the anchor, in a fixed order
    /// (`y`, then `z`, then `x`).
    pub fn blocks(&self) -> Vec<(i32, i32, i32, &str)> {
        let [sx, sy, sz] = self.size;
        let [ax, ay, az] = self.anchor;
        let mut v = Vec::new();
        for y in 0..sy {
            for z in 0..sz {
                for x in 0..sx {
                    if let Some(b) = &self.cells[self.index(x, y, z)] {
                        v.push((x - ax, y - ay, z - az, b.as_str()));
                    }
                }
            }
        }
        v
    }

    /// Block names used, sorted.
    pub fn block_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.cells.iter().flatten().map(String::as_str).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The blocks resolved in a registry, as `(dx, dy, dz, id)` from the anchor; an error names
    /// the first missing block.
    pub fn resolve(&self, registry: &BlockRegistry) -> anyhow::Result<Vec<(i32, i32, i32, u16)>> {
        let mut ids = BTreeMap::new();
        for n in self.block_names() {
            let id = registry
                .id(n)
                .ok_or_else(|| anyhow::anyhow!("structure {}: unknown block {n}", self.name))?;
            ids.insert(n, id);
        }
        Ok(self
            .blocks()
            .into_iter()
            .map(|(x, y, z, n)| (x, y, z, ids[n]))
            .collect())
    }

    /// The structure turned by `rot` quarter turns about the vertical axis through its anchor,
    /// in the same direction as the plants (`nascio_voxel::vegetation::rotate`: `(x, z)` →
    /// `(−z, x)` per turn). The box is rebuilt around the turned blocks.
    pub fn rotated(&self, rot: u8) -> Self {
        let rot = rot % 4;
        if rot == 0 {
            return self.clone();
        }
        let [sx, sy, sz] = self.size;
        let [ax, ay, az] = self.anchor;
        let turn = |mut x: i32, mut z: i32| {
            for _ in 0..rot {
                (x, z) = (-z, x);
            }
            (x, z)
        };
        // Box corners relative to the anchor, turned: the new box's minimum.
        let corners =
            [(0, 0), (sx - 1, 0), (0, sz - 1), (sx - 1, sz - 1)].map(|(x, z)| turn(x - ax, z - az));
        let min_x = corners.iter().map(|c| c.0).min().unwrap_or(0);
        let min_z = corners.iter().map(|c| c.1).min().unwrap_or(0);
        let (nsx, nsz) = if rot % 2 == 1 { (sz, sx) } else { (sx, sz) };
        let mut out = Self {
            name: self.name.clone(),
            anchor: [-min_x, ay, -min_z],
            size: [nsx, sy, nsz],
            cells: vec![None; self.cells.len()],
        };
        for y in 0..sy {
            for z in 0..sz {
                for x in 0..sx {
                    if let Some(b) = &self.cells[self.index(x, y, z)] {
                        let (tx, tz) = turn(x - ax, z - az);
                        let i = out.index(tx - min_x, y, tz - min_z);
                        out.cells[i] = Some(b.clone());
                    }
                }
            }
        }
        out
    }

    /// Checks name, box, anchor and that no name is empty.
    pub fn validate(&self) -> anyhow::Result<()> {
        check_name(&self.name)?;
        check_box(self.size, self.anchor)?;
        anyhow::ensure!(
            self.cells.len() == (self.size[0] * self.size[1] * self.size[2]) as usize,
            "structure {}: cells do not fill the box",
            self.name
        );
        anyhow::ensure!(
            self.cells.iter().flatten().all(|b| !b.trim().is_empty()),
            "structure {}: empty block name",
            self.name
        );
        Ok(())
    }

    /// Reads a structure file.
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        let f: File = toml::from_str(s)?;
        check_name(&f.name)?;
        check_box(f.size, f.anchor)?;
        let [sx, sy, sz] = f.size;
        let mut palette = BTreeMap::new();
        for (k, v) in &f.palette {
            let mut chars = k.chars();
            let c = match (chars.next(), chars.next()) {
                (Some(c), None) => c,
                _ => anyhow::bail!(
                    "structure {}: palette key {k:?} is not one character",
                    f.name
                ),
            };
            anyhow::ensure!(
                c != VOID,
                "structure {}: {VOID:?} is reserved for void",
                f.name
            );
            anyhow::ensure!(
                !v.trim().is_empty(),
                "structure {}: empty block name for {k}",
                f.name
            );
            palette.insert(c, v.clone());
        }
        let mut st = Self::empty(&f.name, f.size, f.anchor)?;
        let mut seen = vec![false; sy as usize];
        for layer in &f.layers {
            anyhow::ensure!(
                (0..sy).contains(&layer.y),
                "structure {}: layer y = {} outside 0..{sy}",
                f.name,
                layer.y
            );
            anyhow::ensure!(
                !seen[layer.y as usize],
                "structure {}: layer {} twice",
                f.name,
                layer.y
            );
            seen[layer.y as usize] = true;
            anyhow::ensure!(
                layer.rows.len() == sz as usize,
                "structure {}: layer {} has {} rows instead of {sz}",
                f.name,
                layer.y,
                layer.rows.len()
            );
            for (z, row) in layer.rows.iter().enumerate() {
                let chars: Vec<char> = row.chars().collect();
                anyhow::ensure!(
                    chars.len() == sx as usize,
                    "structure {}: layer {} row {z} has {} blocks instead of {sx}",
                    f.name,
                    layer.y,
                    chars.len()
                );
                for (x, c) in chars.into_iter().enumerate() {
                    if c == VOID {
                        continue;
                    }
                    let name = palette.get(&c).ok_or_else(|| {
                        anyhow::anyhow!("structure {}: {c:?} is not in the palette", f.name)
                    })?;
                    st.set(x as i32, layer.y, z as i32, Some(name));
                }
            }
        }
        Ok(st)
    }

    /// Writes the structure file: palette characters handed out in sorted name order, every
    /// layer written (an all-void layer too, so the file shows the whole box).
    pub fn to_toml(&self) -> anyhow::Result<String> {
        self.validate()?;
        let names = self.block_names();
        let chars: Vec<char> = PALETTE_CHARS.chars().collect();
        anyhow::ensure!(
            names.len() <= chars.len(),
            "structure {}: {} blocks, at most {} in a palette",
            self.name,
            names.len(),
            chars.len()
        );
        let key: BTreeMap<&str, char> = names.iter().copied().zip(chars.iter().copied()).collect();
        let q = |s: &str| toml::Value::String(s.to_string()).to_string();
        let [sx, sy, sz] = self.size;
        let [ax, ay, az] = self.anchor;
        let mut out = String::new();
        out.push_str(&format!("name = {}\n", q(&self.name)));
        out.push_str(&format!("anchor = [{ax}, {ay}, {az}]\n"));
        out.push_str(&format!("size = [{sx}, {sy}, {sz}]\n\n[palette]\n"));
        for n in &names {
            out.push_str(&format!("{} = {}\n", q(&key[n].to_string()), q(n)));
        }
        for y in 0..sy {
            out.push_str(&format!("\n[[layer]]\ny = {y}\nrows = [\n"));
            for z in 0..sz {
                let row: String = (0..sx)
                    .map(|x| {
                        self.cells[self.index(x, y, z)]
                            .as_deref()
                            .map_or(VOID, |n| key[n])
                    })
                    .collect();
                out.push_str(&format!("  \"{row}\",\n"));
            }
            out.push_str("]\n");
        }
        Ok(out)
    }
}

fn check_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        "structure name {name:?}: letters, digits, '_' and '-' only"
    );
    Ok(())
}

fn check_box(size: [i32; 3], anchor: [i32; 3]) -> anyhow::Result<()> {
    for k in 0..3 {
        anyhow::ensure!(
            (1..=MAX_SIZE[k]).contains(&size[k]),
            "structure size {size:?} outside 1..={:?}",
            MAX_SIZE
        );
        anyhow::ensure!(
            (0..size[k]).contains(&anchor[k]),
            "structure anchor {anchor:?} outside the box {size:?}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An L of logs with a leaf, anchored at the foot.
    fn sample() -> Structure {
        let mut s = Structure::empty("sample_tree", [3, 3, 2], [1, 0, 0]).unwrap();
        for y in 0..3 {
            s.set(1, y, 0, Some("spruce_log"));
        }
        s.set(2, 1, 0, Some("spruce_log"));
        s.set(0, 2, 1, Some("spruce_leaves"));
        s
    }

    #[test]
    fn writes_and_reads_back_identically() {
        let s = sample();
        let text = s.to_toml().unwrap();
        assert!(text.contains("\"a\" = \"spruce_leaves\""), "{text}");
        assert!(text.contains("  \".b.\",\n"), "{text}");
        let back = Structure::from_toml(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_toml().unwrap(), text);
    }

    #[test]
    fn four_turns_and_their_offsets() {
        let s = sample();
        let mut t = s.clone();
        for _ in 0..4 {
            t = t.rotated(1);
        }
        assert_eq!(t, s);
        assert_eq!(s.rotated(2).rotated(2), s);
        // Offsets from the anchor turn as (x, z) -> (-z, x), the anchor block stays put.
        let base: Vec<_> = s.blocks().into_iter().map(|b| (b.0, b.1, b.2)).collect();
        for r in 1..4u8 {
            let mut want: Vec<_> = base
                .iter()
                .map(|&(mut x, y, mut z)| {
                    for _ in 0..r {
                        (x, z) = (-z, x);
                    }
                    (x, y, z)
                })
                .collect();
            want.sort_unstable();
            let rs = s.rotated(r);
            let mut got: Vec<_> = rs.blocks().into_iter().map(|b| (b.0, b.1, b.2)).collect();
            got.sort_unstable();
            assert_eq!(got, want, "rot {r}");
            assert_eq!(rs.get(rs.anchor[0], 0, rs.anchor[2]), Some("spruce_log"));
            if r % 2 == 1 {
                assert_eq!(rs.size, [2, 3, 3]);
            }
        }
    }

    #[test]
    fn resolves_in_the_registry() {
        let r = BlockRegistry::builtin();
        let v = sample().resolve(&r).unwrap();
        assert_eq!(v.len(), 5);
        assert!(v.contains(&(0, 0, 0, r.id("spruce_log").unwrap())));
        let mut s = sample();
        s.set(0, 0, 0, Some("no_such_block"));
        assert!(s.resolve(&r).is_err());
    }

    #[test]
    fn bad_files_are_refused() {
        let good = sample().to_toml().unwrap();
        for (from, to) in [
            ("size = [3, 3, 2]", "size = [3, 3, 3]"),
            ("anchor = [1, 0, 0]", "anchor = [3, 0, 0]"),
            ("\".b.\"", "\".b\""),
            ("\".b.\"", "\".z.\""),
            ("\"a\" =", "\"aa\" ="),
            ("name = \"sample_tree\"", "name = \"bad name\""),
            ("y = 2", "y = 1"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good, "{from}");
            assert!(Structure::from_toml(&bad).is_err(), "{from} -> {to}");
        }
        assert!(Structure::empty("x", [0, 1, 1], [0, 0, 0]).is_err());
    }
}
