//! The aimed block: the first non-air block along a ray (voxel traversal), and the empty cell
//! in front of it (where a block is put).

/// First cell along `dir` from `origin` (plot coordinates, blocks are unit cubes at integer
/// corners) for which `solid` holds, within `max` m: `(block, cell before it)`.
pub fn cast(
    origin: [f32; 3],
    dir: [f32; 3],
    max: f32,
    solid: impl Fn([i32; 3]) -> bool,
) -> Option<([i32; 3], [i32; 3])> {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if len == 0.0 {
        return None;
    }
    let d = dir.map(|c| c / len);
    let mut cell = origin.map(|c| c.floor() as i32);
    let step: [i32; 3] = std::array::from_fn(|k| if d[k] > 0.0 { 1 } else { -1 });
    let delta: [f32; 3] = std::array::from_fn(|k| {
        if d[k] == 0.0 {
            f32::INFINITY
        } else {
            1.0 / d[k].abs()
        }
    });
    let mut next: [f32; 3] = std::array::from_fn(|k| {
        if d[k] == 0.0 {
            f32::INFINITY
        } else if d[k] > 0.0 {
            (cell[k] as f32 + 1.0 - origin[k]) * delta[k]
        } else {
            (origin[k] - cell[k] as f32) * delta[k]
        }
    });
    if solid(cell) {
        return Some((cell, cell));
    }
    loop {
        let k = (0..3)
            .min_by(|&a, &b| next[a].total_cmp(&next[b]))
            .unwrap_or(0);
        if next[k] > max {
            return None;
        }
        let before = cell;
        cell[k] += step[k];
        next[k] += delta[k];
        if solid(cell) {
            return Some((cell, before));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_first_block_and_the_cell_before() {
        let floor = |p: [i32; 3]| p[1] < 10;
        let (b, f) = cast([5.5, 15.5, 5.5], [0.0, -1.0, 0.0], 20.0, floor).unwrap();
        assert_eq!((b, f), ([5, 9, 5], [5, 10, 5]));
        let (b, f) = cast([0.5, 10.5, 0.5], [1.0, -0.2, 0.0], 50.0, floor).unwrap();
        assert_eq!(b[1], 9);
        assert_eq!(f[1], 10);
        assert!(cast([0.5, 15.5, 0.5], [0.0, 1.0, 0.0], 50.0, floor).is_none());
        assert!(cast([0.5, 15.5, 0.5], [0.0, -1.0, 0.0], 3.0, floor).is_none());
    }
}
