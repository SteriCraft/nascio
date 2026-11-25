//! Sessions: the whole plot saved to a file (`out/atelier/*.session`) and read back. The file
//! is a magic line, a TOML header (size, palette of block names), then the blocks as palette
//! indices (`u16`, little-endian, `x` fastest then `z` then `y`) compressed with zstd. Block
//! names keep a session readable when ids change (a block added to `blocks.toml`).

use std::collections::BTreeMap;

use nascio_chunk::block::{AIR, BlockRegistry};
use serde::{Deserialize, Serialize};

use crate::plot::Plot;

const MAGIC: &[u8] = b"NASCIO-ATELIER-SESSION 1\n";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    size: [i32; 3],
    palette: Vec<String>,
}

/// The plot as session bytes.
pub fn save(plot: &Plot, registry: &BlockRegistry) -> anyhow::Result<Vec<u8>> {
    let mut index: BTreeMap<u16, u16> = BTreeMap::new();
    for &b in plot.blocks() {
        let n = index.len() as u16;
        index.entry(b).or_insert(n);
    }
    let mut palette = vec![String::new(); index.len()];
    for (&id, &k) in &index {
        palette[usize::from(k)] = registry
            .blocks
            .get(usize::from(id))
            .map(|b| b.name.clone())
            .ok_or_else(|| anyhow::anyhow!("block id {id} not in the registry"))?;
    }
    let header = toml::to_string(&Header {
        size: plot.size(),
        palette,
    })?;
    let raw: Vec<u8> = plot
        .blocks()
        .iter()
        .flat_map(|b| index[b].to_le_bytes())
        .collect();
    let packed = zstd::encode_all(raw.as_slice(), 3)?;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&packed);
    Ok(out)
}

/// A plot from session bytes; names missing from `registry` become air (listed in the
/// returned warnings).
pub fn load(bytes: &[u8], registry: &BlockRegistry) -> anyhow::Result<(Plot, Vec<String>)> {
    let rest = bytes
        .strip_prefix(MAGIC)
        .ok_or_else(|| anyhow::anyhow!("not a workshop session"))?;
    anyhow::ensure!(rest.len() >= 4, "truncated session");
    let n = u32::from_le_bytes(rest[..4].try_into()?) as usize;
    anyhow::ensure!(rest.len() >= 4 + n, "truncated session");
    let header: Header = toml::from_str(std::str::from_utf8(&rest[4..4 + n])?)?;
    let raw = zstd::decode_all(&rest[4 + n..])?;
    let mut warnings = Vec::new();
    let ids: Vec<u16> = header
        .palette
        .iter()
        .map(|name| {
            registry.id(name).unwrap_or_else(|| {
                warnings.push(format!("unknown block {name}, replaced by air"));
                AIR
            })
        })
        .collect();
    anyhow::ensure!(raw.len() % 2 == 0, "odd block data");
    let blocks = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            let k = usize::from(u16::from_le_bytes(*c));
            ids.get(k)
                .copied()
                .ok_or_else(|| anyhow::anyhow!("palette index {k} out of range"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok((Plot::from_blocks(header.size, blocks)?, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_back() {
        let r = BlockRegistry::builtin();
        let (grass, dirt) = (r.id("grass").unwrap(), r.id("dirt").unwrap());
        let mut p = Plot::flat([2, 1, 2], 10, grass, dirt);
        p.fill([3, 10, 3], [6, 20, 8], r.id("spruce_log").unwrap());
        let bytes = save(&p, &r).unwrap();
        assert!(bytes.len() < 4000, "{} bytes", bytes.len());
        let (back, warnings) = load(&bytes, &r).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(back.blocks(), p.blocks());
        assert_eq!(back.size(), p.size());
        // A registry without the log: air, with a warning.
        let mut small = r.clone();
        let log = small.id("spruce_log").unwrap();
        small.blocks[usize::from(log)].name = "renamed".into();
        let (back, warnings) = load(&bytes, &small).unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(back.get([4, 12, 4]), AIR);
        assert!(load(b"garbage", &r).is_err());
    }
}
