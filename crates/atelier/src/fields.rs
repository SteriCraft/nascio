//! The fields of a species as the panel shows them: one descriptor per field of
//! `nascio_voxel::vegetation::Species`, with its bounds (those `Species::validate` checks). A
//! field added to `Species` only needs a line here.

use std::ops::RangeInclusive;

use nascio_voxel::vegetation::{Ground, Shape, Species, bounds};

/// A numeric field.
pub struct NumField {
    pub key: &'static str,
    /// Label in the panel (French, like the rest of the interface).
    pub label: &'static str,
    pub range: RangeInclusive<f64>,
    /// Drag speed.
    pub speed: f64,
    /// Whole numbers only.
    pub integer: bool,
    pub get: fn(&Species) -> f64,
    pub set: fn(&mut Species, f64),
}

const fn whole(r: RangeInclusive<i32>) -> RangeInclusive<f64> {
    (*r.start() as f64)..=(*r.end() as f64)
}

pub const NUM_FIELDS: &[NumField] = &[
    NumField {
        key: "height_m",
        label: "Hauteur visée (m)",
        range: bounds::HEIGHT_M,
        speed: 0.1,
        integer: false,
        get: |s| s.height_m,
        set: |s, v| s.height_m = v,
    },
    NumField {
        key: "size_jitter",
        label: "Écart de taille",
        range: bounds::SIZE_JITTER,
        speed: 0.005,
        integer: false,
        get: |s| s.size_jitter,
        set: |s, v| s.size_jitter = v,
    },
    NumField {
        key: "trunk_share",
        label: "Part de fût nu",
        range: bounds::TRUNK_SHARE,
        speed: 0.005,
        integer: false,
        get: |s| s.trunk_share,
        set: |s, v| s.trunk_share = v,
    },
    NumField {
        key: "crown_radius_m",
        label: "Rayon de couronne (m)",
        range: bounds::CROWN_RADIUS_M,
        speed: 0.05,
        integer: false,
        get: |s| s.crown_radius_m,
        set: |s, v| s.crown_radius_m = v,
    },
    NumField {
        key: "apex_share",
        label: "Pointe (apex_share)",
        range: bounds::APEX_SHARE,
        speed: 0.005,
        integer: false,
        get: |s| s.apex_share,
        set: |s, v| s.apex_share = v,
    },
    NumField {
        key: "trunk_width",
        label: "Largeur du tronc",
        range: whole(bounds::TRUNK_WIDTH),
        speed: 0.05,
        integer: true,
        get: |s| f64::from(s.trunk_width),
        set: |s, v| s.trunk_width = v.round() as i32,
    },
    NumField {
        key: "tier_gap",
        label: "Espacement des étages",
        range: whole(bounds::TIER_GAP),
        speed: 0.05,
        integer: true,
        get: |s| f64::from(s.tier_gap),
        set: |s, v| s.tier_gap = v.round() as i32,
    },
    NumField {
        key: "dense_share",
        label: "Part dense (haut)",
        range: bounds::DENSE_SHARE,
        speed: 0.005,
        integer: false,
        get: |s| s.dense_share,
        set: |s, v| s.dense_share = v,
    },
    NumField {
        key: "tuft_density",
        label: "Densité des touffes",
        range: bounds::TUFT_DENSITY,
        speed: 0.002,
        integer: false,
        get: |s| s.tuft_density,
        set: |s, v| s.tuft_density = v,
    },
];

/// French names of the shapes and grounds (the lists come from the types).
pub fn shape_label(s: Shape) -> &'static str {
    match s {
        Shape::Conic => "conique",
        Shape::Column => "colonne",
        Shape::Tiered => "étagée",
    }
}

pub fn ground_label(g: Ground) -> &'static str {
    match g {
        Ground::Soil => "sol (arbre)",
        Ground::Sand => "sable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nascio_voxel::block::Blocks;
    use nascio_voxel::vegetation::default_species;

    #[test]
    fn every_numeric_field_round_trips_and_its_bounds_are_enforced() {
        let b = Blocks::builtin();
        for f in NUM_FIELDS {
            let mut s = default_species()[0].clone();
            let v = (f.get)(&s);
            (f.set)(&mut s, v);
            assert_eq!(s, default_species()[0], "{}", f.key);
            (f.set)(&mut s, *f.range.end() + 1.0);
            let e = s.validate(&b).unwrap_err();
            assert!(e.starts_with(f.key), "{}: {e}", f.key);
            (f.set)(&mut s, *f.range.start());
            assert!(s.validate(&b).is_ok(), "{} at its lower bound", f.key);
        }
    }
}
