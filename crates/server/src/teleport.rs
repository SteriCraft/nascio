//! Teleportation: the arguments of the `teleport` command (console and chat) and the height
//! where a player lands when none is given.
//!
//! The simulation keeps the request until the columns around the target are there, then puts
//! the player at the surface (or at the height asked) and lets the usual placement find the
//! nearest free place (`free_place`); with none, the request fails.

use nascio_chunk::BlockId;
use nascio_chunk::mesh::LAYER_H;
use nascio_physics::{Shape, Shapes};

use nascio_core::consts::WORLD_SIZE;

/// Highest height that may be asked, m (either way).
pub const MAX_Y: f64 = 20_000.0;

/// Who asked a teleportation: told how it went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    Console,
    /// A player online, by session id.
    Player(u32),
}

/// A teleportation waiting for its columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Teleport {
    /// Target, world metres (wrapped).
    pub x: f64,
    pub z: f64,
    /// Height of the feet; `None`: on the highest block that is not air (trees and water
    /// count).
    pub y: Option<f64>,
    pub by: Asker,
}

/// The arguments of `teleport [name] <x> <z> [y]`: the name (if given), then x, z, y. With
/// three words, a first word that is not a number is the name.
pub fn parse<'a>(args: &[&'a str]) -> Option<(Option<&'a str>, f64, f64, Option<f64>)> {
    let num = |w: &str| {
        w.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && v.abs() <= 1e9)
    };
    let (name, rest) = match args.len() {
        2 => (None, args),
        3 if num(args[0]).is_none() => (Some(args[0]), &args[1..]),
        3 => (None, args),
        4 => (Some(args[0]), &args[1..]),
        _ => return None,
    };
    let x = num(rest[0])?;
    let z = num(rest[1])?;
    let y = match rest.get(2) {
        Some(w) => Some(num(w).filter(|y| y.abs() <= MAX_Y)?),
        None => None,
    };
    Some((name, wrap(x), wrap(z), y))
}

/// A horizontal coordinate on the torus, within `[0, WORLD_SIZE)`.
fn wrap(v: f64) -> f64 {
    nascio_core::torus::wrap_f64(v).clamp(0.0, f64::from(WORLD_SIZE) - 1e-9)
}

/// Height of the feet on the highest block of a column that is not air, scanning down from
/// `top` to `bottom` (included); a fluid counts (the player arrives at its surface), a layer
/// carries the feet at its top. `None`: nothing but air (or unknown cells) there.
pub fn surface(
    shapes: &Shapes,
    top: i32,
    bottom: i32,
    block: impl Fn(i32) -> Option<BlockId>,
) -> Option<f64> {
    (bottom..=top).rev().find_map(|y| {
        let id = block(y)?;
        match shapes.get(id) {
            Shape::Empty => None,
            Shape::Full | Shape::Fluid => Some(f64::from(y) + 1.0),
            Shape::Layer => Some(f64::from(y) + f64::from(LAYER_H)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_with_and_without_a_name() {
        assert_eq!(parse(&["10", "20"]), Some((None, 10.0, 20.0, None)));
        assert_eq!(
            parse(&["10", "20", "65.5"]),
            Some((None, 10.0, 20.0, Some(65.5)))
        );
        assert_eq!(
            parse(&["bob", "10", "20"]),
            Some((Some("bob"), 10.0, 20.0, None))
        );
        assert_eq!(
            parse(&["bob", "10", "20", "7"]),
            Some((Some("bob"), 10.0, 20.0, Some(7.0)))
        );
        // Across the seam: wrapped.
        assert_eq!(parse(&["-1", "100001"]), Some((None, 99_999.0, 1.0, None)));
        for bad in [
            &["10"][..],
            &["a", "b"],
            &["10", "nan"],
            &["10", "20", "1e6"],
            &["bob", "10", "x"],
            &["a", "b", "c", "d", "e"],
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_surface_counts_trees_water_and_layers() {
        // 0 air, 1 stone, 2 water, 3 snow layer, 4 leaves.
        let shapes = Shapes::from_shapes(vec![
            Shape::Empty,
            Shape::Full,
            Shape::Fluid,
            Shape::Layer,
            Shape::Full,
        ]);
        let column = |cells: &'static [(i32, BlockId)]| {
            move |y: i32| Some(cells.iter().find(|c| c.0 == y).map_or(0, |c| c.1))
        };
        // Ground at 10, a crown up to 30.
        assert_eq!(
            surface(&shapes, 63, 0, column(&[(10, 1), (29, 4), (30, 4)])),
            Some(31.0)
        );
        // A lake: on the water.
        assert_eq!(
            surface(&shapes, 63, 0, column(&[(5, 1), (6, 2), (7, 2)])),
            Some(8.0)
        );
        assert_eq!(
            surface(&shapes, 63, 0, column(&[(5, 1), (6, 3)])),
            Some(6.0 + f64::from(LAYER_H))
        );
        assert_eq!(surface(&shapes, 63, 0, column(&[])), None);
        // Unknown cells are skipped, not taken for ground.
        assert_eq!(surface(&shapes, 10, 0, |_| None), None);
    }
}
