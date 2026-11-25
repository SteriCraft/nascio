//! Block textures of the workshop: a simple rewrite of the client's loader (same folder, same
//! naming rule and same tints, plus the faces and tints that `blocks.toml` declares), without
//! the client's coverage-preserving foliage mips (duplication on purpose, `decisions.md`).

use std::path::{Path, PathBuf};

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDataOrder, TextureDimension, TextureFormat, TextureViewDescriptor,
    TextureViewDimension,
};
use nascio_atelier::blocks_file::{ExtraBlocks, Tint};
use nascio_chunk::block::{BlockTextures, Blocks, FaceTexture, FaceTint, srgb_to_linear};

pub const TEXTURE_SIZE: u32 = 32;
pub const MIP_LEVELS: u32 = 6;
/// The client's spruce green (sRGB), a fixed tint of the spruce leaves.
const SPRUCE_GREEN: [u8; 3] = [40, 70, 42];
const ALIASES: [(&str, &str); 1] = [("snow_layer", "snow")];
const BOTTOM: [(&str, &str); 2] = [("grass", "dirt"), ("podzol", "dirt")];

/// `textures/` next to the executable, as the client.
pub fn default_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.join("textures")))
        .unwrap_or_else(|| PathBuf::from("textures"))
}

/// Loaded textures: the array's layers (all mips, sRGB RGBA8) and one entry per block.
pub struct TextureSet {
    pub layers: Vec<Vec<u8>>,
    pub table: Vec<BlockTextures>,
}

fn lin(v: u8) -> f32 {
    srgb_to_linear(f32::from(v) / 255.0)
}

fn to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

fn read(path: &Path) -> Option<image::RgbaImage> {
    let img = image::open(path).ok()?.to_rgba8();
    if img.width() == TEXTURE_SIZE && img.height() == TEXTURE_SIZE {
        Some(img)
    } else {
        warn!(
            "texture {}: not {TEXTURE_SIZE}x{TEXTURE_SIZE}, ignored",
            path.display()
        );
        None
    }
}

/// Level 0 and its mips. Opaque: alpha forced to 255 over the mean colour. Cut out: alpha kept,
/// mips averaged by alpha.
fn build_layer(img: &image::RgbaImage, cutout: bool) -> Vec<u8> {
    let (mut sum, mut weight) = ([0.0f32; 3], 0.0f32);
    for p in img.pixels() {
        let a = f32::from(p[3]) / 255.0;
        for c in 0..3 {
            sum[c] += lin(p[c]) * a;
        }
        weight += a;
    }
    let mean = sum.map(|s| if weight > 0.0 { s / weight } else { 0.0 });
    let mut level: Vec<u8> = Vec::new();
    for p in img.pixels() {
        let a = f32::from(p[3]) / 255.0;
        for c in 0..3 {
            let v = if cutout {
                if p[3] > 0 { lin(p[c]) } else { mean[c] }
            } else {
                lin(p[c]) * a + mean[c] * (1.0 - a)
            };
            level.push(to_srgb(v));
        }
        level.push(if cutout { p[3] } else { 255 });
    }
    let mut out = level.clone();
    let mut edge = TEXTURE_SIZE as usize;
    while edge > 1 {
        let ne = edge / 2;
        let mut next = Vec::with_capacity(ne * ne * 4);
        for y in 0..ne {
            for x in 0..ne {
                let t = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .map(|(dx, dy)| ((2 * y + dy) * edge + 2 * x + dx) * 4);
                let w = t.map(|i| f32::from(level[i + 3]) / 255.0 + 1e-4);
                let total: f32 = w.iter().sum();
                for c in 0..3 {
                    let v: f32 = t.iter().zip(w).map(|(&i, w)| lin(level[i + c]) * w).sum();
                    next.push(to_srgb(v / total));
                }
                let a: f32 = t.iter().map(|&i| f32::from(level[i + 3])).sum::<f32>() / 4.0;
                next.push(a.round() as u8);
            }
        }
        out.extend_from_slice(&next);
        level = next;
        edge = ne;
    }
    out
}

fn mean_luminance(layer: &[u8]) -> f32 {
    let p = &layer[layer.len() - 4..];
    0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2])
}

/// Loads `dir`'s textures for `blocks` (`None`: no folder or no usable image).
pub fn load(dir: &Path, blocks: &Blocks, extra: &ExtraBlocks) -> Option<TextureSet> {
    if !dir.is_dir() {
        warn!("textures: {} is not a folder", dir.display());
        return None;
    }
    let mut layers: Vec<Vec<u8>> = Vec::new();
    let mut known: Vec<(String, Option<u16>)> = Vec::new();
    let mut table = vec![BlockTextures::default(); blocks.len()];
    let water = blocks.id("water").map(|id| blocks.linear(id));
    for (id, slot) in table.iter_mut().enumerate() {
        let def = blocks.def(id as u16);
        let name = def.name.as_str();
        if name == "air" {
            continue;
        }
        let declared = extra.find(name);
        let stem = ALIASES
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(name, |(_, s)| *s);
        let exists = |s: &str| dir.join(format!("{s}.png")).is_file();
        let pick = |faces: &[&str]| -> String {
            faces
                .iter()
                .map(|f| format!("{stem}{f}"))
                .find(|s| exists(s))
                .unwrap_or_else(|| stem.to_string())
        };
        let over = |f: fn(&nascio_atelier::blocks_file::ExtraBlock) -> &Option<String>| {
            declared.and_then(|d| f(d).clone())
        };
        let top = over(|d| &d.top).unwrap_or_else(|| pick(&["_top", "_end", "_side", ""]));
        let side = over(|d| &d.side).unwrap_or_else(|| pick(&["_side", ""]));
        let bottom =
            over(|d| &d.bottom).unwrap_or_else(|| match BOTTOM.iter().find(|(n, _)| *n == name) {
                Some((_, s)) => (*s).to_string(),
                None => pick(&["_bottom", "_end", "_side", ""]),
            });
        let cutout = blocks.is_foliage(id as u16);
        let mut face = |stem: &str| -> Option<FaceTexture> {
            let layer = match known.iter().find(|(s, _)| s == stem) {
                Some((_, l)) => *l,
                None => {
                    let l = read(&dir.join(format!("{stem}.png"))).map(|img| {
                        layers.push(build_layer(&img, cutout));
                        (layers.len() - 1) as u16
                    });
                    known.push((stem.to_string(), l));
                    l
                }
            }?;
            let k = 1.0 / mean_luminance(&layers[usize::from(layer)]).max(0.05);
            let fixed = |c: [u8; 3]| FaceTint::Fixed(c.map(|v| lin(v) * k));
            let tint = match (declared.map(|d| &d.tint), stem) {
                (Some(Tint::Climate), _) => FaceTint::Climate(k),
                (Some(Tint::Fixed(c)), _) => fixed(*c),
                (Some(Tint::None), _) => FaceTint::None,
                (None, "grass_top") => FaceTint::Climate(k),
                (None, "spruce_leaves") => fixed(SPRUCE_GREEN),
                (None, "water") => FaceTint::Fixed(water?.map(|c| c * k)),
                _ => FaceTint::None,
            };
            Some(FaceTexture { layer, tint })
        };
        *slot = BlockTextures {
            top: face(&top),
            side: face(&side),
            bottom: face(&bottom),
        };
    }
    if layers.is_empty() {
        warn!("textures: no usable image in {}", dir.display());
        return None;
    }
    info!("textures: {} layers from {}", layers.len(), dir.display());
    Some(TextureSet { layers, table })
}

/// One white layer (no texture loaded).
pub fn placeholder() -> TextureSet {
    let s = TEXTURE_SIZE as usize;
    let n: usize = (0..MIP_LEVELS).map(|k| (s >> k) * (s >> k) * 4).sum();
    TextureSet {
        layers: vec![vec![255; n]],
        table: Vec::new(),
    }
}

/// The array as a Bevy image.
pub fn to_image(set: &TextureSet) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: TEXTURE_SIZE,
            height: TEXTURE_SIZE,
            depth_or_array_layers: set.layers.len().max(2) as u32,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = MIP_LEVELS;
    let mut data = set.layers.concat();
    if set.layers.len() == 1 {
        // A one-layer array would be taken for a plain 2D texture: a second copy.
        data.extend_from_slice(&set.layers[0]);
    }
    image.data = Some(data);
    image.data_order = TextureDataOrder::LayerMajor;
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Nearest,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..Default::default()
    });
    image
}

/// Icon of each block (its side face, tinted; `grass` tinted by `grass`), 32×32 sRGB RGBA8.
pub fn icons(set: &TextureSet, blocks: &Blocks, grass: [f32; 3]) -> Vec<Option<Vec<u8>>> {
    let px = (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize;
    (0..blocks.len())
        .map(|id| {
            let t = set.table.get(id)?;
            let f = t.side.or(t.top)?;
            let tint = match f.tint {
                FaceTint::None => [1.0; 3],
                FaceTint::Fixed(c) => c,
                FaceTint::Climate(k) => grass.map(|c| c * k),
            };
            let mut out = set.layers[usize::from(f.layer)][..px].to_vec();
            for p in out.as_chunks_mut::<4>().0 {
                for c in 0..3 {
                    p[c] = to_srgb(lin(p[c]) * tint[c]);
                }
            }
            Some(out)
        })
        .collect()
}
