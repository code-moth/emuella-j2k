// SPDX-License-Identifier: Apache-2.0
//! A served image cut into data-bins (T.808 A.3): the main header, each tile's header, each
//! precinct's packets, each tile's tile-parts, and metadata-bin 0.
//!
//! # The codestream the JPP data-bins describe
//!
//! The header and precinct data-bins are those of the served codestream transcoded,
//! transparently to the client, so that it has no packed packet headers, as the NOTE to
//! A.3.2.1 allows: one tile-part a tile, packet headers in their packets, no SOP marker
//! segments, and no pointer or length marker segments. In that codestream:
//!
//! - the main header data-bin (A.3.5) is every marker segment of the original main header
//!   from SOC, except TLM, PLM and PPM;
//! - a tile header data-bin (A.3.3) is every marker segment of the tile's tile-part headers
//!   except SOT (which A.3.3 excludes), SOD (optional there), PLT and PPT; POC is kept;
//! - a precinct data-bin (A.3.2.1) is the precinct's packets, layer 0 on, each with its
//!   header (taken back from PPM or PPT where the original packed it) and without SOP: the
//!   contiguous bytes the precinct has in a CPRL, PCRL or RPCL codestream.
//!
//! PPM and PPT go because the headers they carried are in the packets. TLM, PLM and PLT go
//! because they give the lengths of the original tile-parts and packets, which no longer
//! match: tile-parts are rebuilt, PPM/PPT-held headers move into packets and SOP is dropped,
//! so only markers that matched the transcoded bytes could stay, and a client rebuilds the
//! tile-parts itself. Every marker segment kept stays valid: COD's SOP flag only allows SOP
//! (T.800 Table A.13), EPH stays after each packet header where COD asks for it, and the
//! progression (COD, POC) orders the packets a client puts back from the precinct bins.
//!
//! JPT-stream tile data-bins (A.3.4) are the original tile-parts unchanged, so a codestream
//! with PPM, whose tile-parts lack their packet headers, is not served as a JPT-stream.

use emuella_j2k_engine::{self as engine, ComponentLayout, Header};

use crate::boxes;
use crate::stream::{self, BinKey};
use crate::{Error, Result};

/// One precinct's data-bin: its packets, layer 0 on, and where each ends.
#[derive(Debug, Clone, Default)]
pub struct PrecinctBin {
    pub data: Vec<u8>,
    pub layer_ends: Vec<usize>,
}

/// One tile's bins.
pub struct TileBins {
    /// The tile header data-bin.
    pub header: Vec<u8>,
    /// The tile data-bin: its tile-parts as they are (JPT-stream).
    pub tile_parts: Vec<u8>,
    pub layers: u16,
    pub components: Vec<ComponentLayout>,
    pub mct: bool,
    pub array_mct: bool,
    /// Each component's precincts in data-bin order: resolution 0 on, raster order in each.
    pub precincts: Vec<Vec<PrecinctBin>>,
}

impl TileBins {
    /// A precinct's sequence number in its tile-component (A.3.2.1's `s`).
    pub fn sequence(&self, comp: usize, res: usize, precinct: u32) -> u64 {
        let before: u64 = self.components[comp].resolutions[..res]
            .iter()
            .map(|r| u64::from(r.precincts_across) * u64::from(r.precincts_down))
            .sum();
        before + u64::from(precinct)
    }
}

/// An image ready to serve.
pub struct Target {
    /// Its identifier: a hash of its bytes.
    pub tid: String,
    pub header: Header,
    pub main_header: Vec<u8>,
    /// Metadata-bin 0: a JP2 family file's top-level boxes, the codestream's box replaced by
    /// a placeholder (A.3.6.2); empty for a raw codestream, which A.3.6.1 still asks for.
    pub metadata: Vec<u8>,
    pub tiles: Vec<Option<TileBins>>,
    /// The fewest levels any tile-component has: the most `fsiz` may discard.
    pub max_reduce: u32,
    /// Whether the main header had PPM, so tile-parts alone (JPT-stream) lack packet headers.
    pub packed_main: bool,
}

/// The in-class identifier of precinct `s` of component `c` of tile `t` (A.3.2.1).
pub fn precinct_id(t: u64, c: u64, s: u64, components: u64, tiles: u64) -> u64 {
    t + (c + s * components) * tiles
}

/// FNV-1a over the bytes, as the target's identifier.
fn identify(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("emj{h:016x}{:x}", bytes.len())
}

impl Target {
    /// Index a raw codestream or a JP2 family file.
    pub fn new(file: &[u8]) -> Result<Self> {
        let (codestream, metadata) = boxes::split_file(file)?;
        let cs = engine::parse(codestream)?;
        // Data-bins are the codestream's, so its components, as SIZ states them (Part 2's
        // component transform may make the image others).
        let mut header = cs.header.clone();
        header.components = cs.codestream_components().to_vec();
        let main_header = engine::main_header_bin(&cs)?;
        let packed_main = boxes::has_marker(codestream, 0xff60);
        let count = header.components.len();
        let mut tiles = Vec::with_capacity(header.tile_count() as usize);
        let mut max_reduce = u32::MAX;
        for t in 0..header.tile_count() {
            let tp = match engine::tile_packets(&cs, t) {
                Ok(tp) => tp,
                Err(engine::Error::Request(_)) => {
                    tiles.push(None);
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let layout = tp.layout;
            let mut precincts: Vec<Vec<PrecinctBin>> = layout
                .components
                .iter()
                .map(|c| {
                    let n: u64 = c
                        .resolutions
                        .iter()
                        .map(|r| u64::from(r.precincts_across) * u64::from(r.precincts_down))
                        .sum();
                    vec![PrecinctBin::default(); n as usize]
                })
                .collect();
            for comp in &layout.components {
                max_reduce = max_reduce.min(comp.resolutions.len() as u32 - 1);
            }
            let mut bins = TileBins {
                header: tp.header,
                tile_parts: tp.tile_parts,
                layers: layout.layers,
                components: layout.components.clone(),
                mct: layout.mct,
                array_mct: layout.array_mct,
                precincts: Vec::new(),
            };
            for p in tp.packets {
                let c = usize::from(p.key.component);
                let s = bins.sequence(c, usize::from(p.key.resolution), p.key.precinct) as usize;
                let bin = &mut precincts[c][s];
                bin.data.extend_from_slice(&p.bytes);
                bin.layer_ends.push(bin.data.len());
            }
            bins.precincts = precincts;
            debug_assert_eq!(bins.precincts.len(), count);
            tiles.push(Some(bins));
        }
        if max_reduce == u32::MAX {
            max_reduce = 0;
        }
        Ok(Self {
            tid: identify(file),
            header,
            main_header,
            metadata: metadata.unwrap_or_default(),
            tiles,
            max_reduce,
            packed_main,
        })
    }

    pub fn tile_count(&self) -> u64 {
        u64::from(self.header.tile_count())
    }

    /// The bytes of a bin, where the target has it.
    pub fn bin(&self, key: BinKey) -> Option<&[u8]> {
        if key.codestream != 0 {
            return None;
        }
        match key.class {
            stream::MAIN_HEADER if key.id == 0 => Some(&self.main_header),
            stream::METADATA if key.id == 0 => Some(&self.metadata),
            stream::TILE_HEADER => Some(
                &self
                    .tiles
                    .get(usize::try_from(key.id).ok()?)?
                    .as_ref()?
                    .header,
            ),
            stream::TILE => Some(
                &self
                    .tiles
                    .get(usize::try_from(key.id).ok()?)?
                    .as_ref()?
                    .tile_parts,
            ),
            stream::PRECINCT => self.precinct(key.id).map(|p| p.data.as_slice()),
            _ => None,
        }
    }

    /// A precinct data-bin by its in-class identifier.
    pub fn precinct(&self, id: u64) -> Option<&PrecinctBin> {
        let tiles = self.tile_count();
        let comps = self.header.components.len() as u64;
        let t = id % tiles;
        let rest = id / tiles;
        let (c, s) = (rest % comps, rest / comps);
        let tile = self.tiles.get(t as usize)?.as_ref()?;
        tile.precincts
            .get(c as usize)?
            .get(usize::try_from(s).ok()?)
    }
}

/// The indices below `n` an index set may hold, in order: one, a span, or all.
fn candidates(i: crate::model::Index, n: u64) -> std::ops::Range<u64> {
    use crate::model::Index;
    match i {
        Index::One(a) => a.min(n)..a.saturating_add(1).min(n),
        Index::Range(a, b) => a.min(n)..b.saturating_add(1).min(n),
        Index::Omitted | Index::Any => 0..n,
    }
}

impl crate::model::Resolver for Target {
    fn bins_of(&self, class: u8) -> Vec<u64> {
        let present = |t: &usize| self.tiles[*t].is_some();
        match class {
            stream::MAIN_HEADER | stream::METADATA => vec![0],
            stream::TILE_HEADER | stream::TILE => (0..self.tiles.len())
                .filter(present)
                .map(|t| t as u64)
                .collect(),
            stream::PRECINCT => self.precincts(&crate::model::Implicit {
                tile: crate::model::Index::Omitted,
                component: crate::model::Index::Omitted,
                resolution: crate::model::Index::Omitted,
                position: crate::model::Index::Omitted,
            }),
            _ => Vec::new(),
        }
    }

    fn precincts(&self, want: &crate::model::Implicit) -> Vec<u64> {
        let tiles_n = self.tile_count();
        let comps_n = self.header.components.len() as u64;
        let across = u64::from(self.header.tiles_across);
        let mut out = Vec::new();
        for t in candidates(want.tile, self.tiles.len() as u64) {
            let Some(tile) = &self.tiles[t as usize] else {
                continue;
            };
            if !want.tile.contains_2d(t, across) {
                continue;
            }
            for c in candidates(want.component, tile.components.len() as u64) {
                let comp = &tile.components[c as usize];
                let c = c as usize;
                for r in candidates(want.resolution, comp.resolutions.len() as u64) {
                    let r = r as usize;
                    let res = &comp.resolutions[r];
                    let pa = u64::from(res.precincts_across);
                    let n = pa * u64::from(res.precincts_down);
                    for p in
                        candidates(want.position, n).filter(|&p| want.position.contains_2d(p, pa))
                    {
                        let s = tile.sequence(c, r, p as u32);
                        out.push(precinct_id(t, c as u64, s, comps_n, tiles_n));
                    }
                }
            }
        }
        out
    }

    fn layer_bytes(&self, id: u64, layers: u16) -> u64 {
        self.precinct(id)
            .map_or(0, |p| match usize::from(layers).checked_sub(1) {
                None => 0,
                Some(l) => p
                    .layer_ends
                    .get(l)
                    .or(p.layer_ends.last())
                    .map_or(0, |&e| e as u64),
            })
    }
}

impl From<engine::Error> for Error {
    fn from(e: engine::Error) -> Self {
        Error::Engine(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers() {
        // Three tiles, two components: the precincts of a tile-component step by six.
        assert_eq!(precinct_id(1, 0, 0, 2, 3), 1);
        assert_eq!(precinct_id(1, 1, 0, 2, 3), 4);
        assert_eq!(precinct_id(1, 0, 1, 2, 3), 7);
    }
}
