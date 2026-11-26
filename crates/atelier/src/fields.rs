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
    NumField {
        key: "clump_size",
        label: "Taille des touffes",
        range: bounds::CLUMP_SIZE,
        speed: 0.005,
        integer: false,
        get: |s| s.clump_size,
        set: |s, v| s.clump_size = v,
    },
    NumField {
        key: "branch_min",
        label: "Branches (min)",
        range: whole(bounds::BRANCH_MIN),
        speed: 0.05,
        integer: true,
        get: |s| f64::from(s.branch_min),
        set: |s, v| s.branch_min = v.round() as i32,
    },
    NumField {
        key: "branch_max",
        label: "Branches (max)",
        range: whole(bounds::BRANCH_MAX),
        speed: 0.05,
        integer: true,
        get: |s| f64::from(s.branch_max),
        set: |s, v| s.branch_max = v.round() as i32,
    },
    NumField {
        key: "branch_crown",
        label: "Feuillu des branches",
        range: bounds::BRANCH_CROWN,
        speed: 0.005,
        integer: false,
        get: |s| s.branch_crown,
        set: |s, v| s.branch_crown = v,
    },
    NumField {
        key: "crown_low",
        label: "Couronne la plus basse",
        range: bounds::CROWN_LOW,
        speed: 0.005,
        integer: false,
        get: |s| s.crown_low,
        set: |s, v| s.crown_low = v,
    },
    NumField {
        key: "limb_rise",
        label: "Montée des branches",
        range: bounds::LIMB_RISE,
        speed: 0.005,
        integer: false,
        get: |s| s.limb_rise,
        set: |s, v| s.limb_rise = v,
    },
    NumField {
        key: "crown_bump",
        label: "Bosses du dessus",
        range: bounds::CROWN_BUMP,
        speed: 0.02,
        integer: false,
        get: |s| s.crown_bump,
        set: |s, v| s.crown_bump = v,
    },
    NumField {
        key: "leaf_hang_m",
        label: "Rideaux de feuilles (m)",
        range: bounds::LEAF_HANG_M,
        speed: 0.05,
        integer: false,
        get: |s| s.leaf_hang_m,
        set: |s, v| s.leaf_hang_m = v,
    },
    NumField {
        key: "trunk_lean_deg",
        label: "Penché max. (°)",
        range: bounds::TRUNK_LEAN_DEG,
        speed: 0.25,
        integer: false,
        get: |s| s.trunk_lean_deg,
        set: |s, v| s.trunk_lean_deg = v,
    },
    NumField {
        key: "max_age",
        label: "Âge maximal (0 : sans âge)",
        range: bounds::MAX_AGE,
        speed: 1.0,
        integer: false,
        get: |s| s.max_age,
        set: |s, v| s.max_age = v,
    },
    NumField {
        key: "mature_age",
        label: "Âge adulte",
        range: bounds::MATURE_AGE,
        speed: 0.5,
        integer: false,
        get: |s| s.mature_age,
        set: |s, v| s.mature_age = v,
    },
    NumField {
        key: "wide_age",
        label: "Âge du tronc de 2",
        range: bounds::WIDE_AGE,
        speed: 0.5,
        integer: false,
        get: |s| s.wide_age,
        set: |s, v| s.wide_age = v,
    },
    NumField {
        key: "old_age",
        label: "Âge du tronc de 3",
        range: bounds::OLD_AGE,
        speed: 0.5,
        integer: false,
        get: |s| s.old_age,
        set: |s, v| s.old_age = v,
    },
    NumField {
        key: "young_loss",
        label: "Perte des jeunes",
        range: bounds::YOUNG_LOSS,
        speed: 0.005,
        integer: false,
        get: |s| s.young_loss,
        set: |s, v| s.young_loss = v,
    },
    NumField {
        key: "young_fade",
        label: "Durée de cette perte",
        range: bounds::YOUNG_FADE,
        speed: 0.25,
        integer: false,
        get: |s| s.young_fade,
        set: |s, v| s.young_fade = v,
    },
    NumField {
        key: "variants",
        label: "Variantes par hauteur",
        range: whole(bounds::VARIANTS),
        speed: 0.05,
        integer: true,
        get: |s| f64::from(s.variants),
        set: |s, v| s.variants = v.round() as i32,
    },
];

/// Whether a shape's model depends on a numeric field (the panel hides the others).
pub fn used(key: &str, shape: Shape) -> bool {
    match key {
        "trunk_share" => !matches!(shape, Shape::Column | Shape::Palm),
        "crown_radius_m" => shape != Shape::Column,
        "apex_share" => matches!(shape, Shape::Conic | Shape::Tiered),
        "dense_share" => matches!(shape, Shape::Tiered | Shape::Branched),
        "tier_gap" | "tuft_density" => shape == Shape::Tiered,
        "clump_size" => matches!(shape, Shape::Branched | Shape::Spreading | Shape::Layered),
        "branch_min" | "branch_max" | "variants" => matches!(
            shape,
            Shape::Branched | Shape::Spreading | Shape::Layered | Shape::Palm
        ),
        "limb_rise" | "trunk_lean_deg" => matches!(shape, Shape::Spreading | Shape::Palm),
        "branch_crown" => shape == Shape::Branched,
        "crown_low" | "crown_bump" | "leaf_hang_m" | "max_age" | "mature_age" | "wide_age"
        | "old_age" | "young_loss" | "young_fade" => shape == Shape::Spreading,
        _ => true,
    }
}

/// French names of the shapes and grounds (the lists come from the types).
pub fn shape_label(s: Shape) -> &'static str {
    match s {
        Shape::Conic => "conique",
        Shape::Column => "colonne",
        Shape::Tiered => "étagée",
        Shape::Branched => "ramifiée",
        Shape::Spreading => "étalée",
        Shape::Layered => "en plateaux",
        Shape::Palm => "palmier",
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
    use nascio_voxel::vegetation::reference_species;

    #[test]
    fn hidden_fields_do_not_change_the_model() {
        let b = Blocks::builtin();
        for shape in Shape::ALL {
            let mut s = reference_species()[0].clone();
            s.shape = shape;
            let models = |s: &Species| {
                let m = nascio_voxel::vegetation::SpeciesModels::new(s, &b).unwrap();
                [0.0, 0.5, 0.99].map(|d| m.model(m.height(d), 0).to_vec())
            };
            let want = models(&s);
            for f in NUM_FIELDS.iter().filter(|f| !used(f.key, shape)) {
                let mut t = s.clone();
                (f.set)(&mut t, *f.range.end());
                assert_eq!(models(&t), want, "{shape:?} {}", f.key);
            }
        }
    }

    #[test]
    fn every_numeric_field_round_trips_and_its_bounds_are_enforced() {
        let b = Blocks::builtin();
        for f in NUM_FIELDS {
            let mut s = reference_species()[0].clone();
            let v = (f.get)(&s);
            (f.set)(&mut s, v);
            assert_eq!(s, reference_species()[0], "{}", f.key);
            (f.set)(&mut s, *f.range.end() + 1.0);
            let e = s.validate(&b).unwrap_err();
            assert!(e.starts_with(f.key), "{}: {e}", f.key);
            (f.set)(&mut s, *f.range.start());
            assert!(s.validate(&b).is_ok(), "{} at its lower bound", f.key);
        }
    }
}
