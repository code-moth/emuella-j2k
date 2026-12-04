// SPDX-License-Identifier: Apache-2.0
//! A codestream's structure as interactive access needs it (ISO/IEC 15444-9 data-bins): the main
//! header and each tile's header as marker segments, each tile's resolutions and precinct
//! partitions, its packets in order with their bytes, and the lengths of the packets a run of
//! one precinct's bytes holds.

use crate::markers::{self, TilePartPlace};
use crate::packets::{self, CompGrid, PacketId};
use crate::tile::{self, Streams, TileComp};
use crate::{Codestream, Error, Result, read_at};

const SOD: u16 = 0xff93;
const SOT: u16 = 0xff90;
const TLM: u16 = 0xff55;
const PLM: u16 = 0xff57;
const PLT: u16 = 0xff58;
const PPM: u16 = 0xff60;
const PPT: u16 = 0xff61;

/// A packet: its quality layer, resolution, component and precinct within the resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PacketKey {
    pub layer: u16,
    pub resolution: u8,
    pub component: u16,
    pub precinct: u32,
}

/// One resolution of a tile-component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionLayout {
    /// Its area on its own grid, `[x0, x1)` by `[y0, y1)`.
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    /// Precinct exponents: precincts are `2^ppx` by `2^ppy` on this grid, anchored at 0.
    pub ppx: u8,
    pub ppy: u8,
    /// Precincts across and down.
    pub precincts_across: u32,
    pub precincts_down: u32,
    /// Whether the level that makes this resolution from the one below splits across and
    /// down (both, but for resolution 0 and where Part 2's DFS says otherwise).
    pub split: (bool, bool),
}

/// One tile-component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentLayout {
    /// Resolutions from the lowest (0) up.
    pub resolutions: Vec<ResolutionLayout>,
    /// How far, in samples of a resolution, one level of the wavelet's synthesis reaches: a
    /// sample depends only on coefficients of the level below no further than this from it.
    pub support: u32,
}

/// A tile's geometry and packet order, from the main header and its tile header alone.
pub struct TileLayout {
    pub tile: u32,
    /// The tile on the reference grid.
    pub rect: (u32, u32, u32, u32),
    pub layers: u16,
    /// Whether components depend on each other: Part 1's colour transform on the first three.
    pub mct: bool,
    /// Whether Part 2's multiple component transform (array- or wavelet-based) may make any
    /// component from any other.
    pub array_mct: bool,
    /// Whether packet headers end with EPH.
    pub eph: bool,
    pub components: Vec<ComponentLayout>,
    /// Every packet in the tile's order.
    pub order: Vec<PacketKey>,
    comps: Vec<TileComp>,
    cb_styles: Vec<u16>,
}

/// One packet's bytes: SOP left out, a packed header (PPM or PPT) put back in front of its body.
#[derive(Debug, Clone)]
pub struct Packet {
    pub key: PacketKey,
    pub bytes: Vec<u8>,
}

/// A tile's header marker segments and its packets.
pub struct TilePackets {
    pub layout: TileLayout,
    /// The tile-parts' header marker segments in order, without SOT, SOD, PLT and PPT.
    pub header: Vec<u8>,
    /// The tile's tile-parts as they stand in the codestream, one after another.
    pub tile_parts: Vec<u8>,
    /// The packets present, in the tile's order: a tile cut short has fewer than its order.
    pub packets: Vec<Packet>,
}

/// The main header's marker segments from SOC on, without TLM, PLM and PPM: what stands for it
/// where packet headers are kept with their packets and tile-parts are made anew.
pub fn main_header_bin(cs: &Codestream<'_>) -> Result<Vec<u8>> {
    let bytes = read_at(&*cs.source, 0, cs.main_end as usize)?;
    let mut out = bytes[..2].to_vec();
    let mut at = 2;
    while at + 2 <= bytes.len() {
        let marker = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
        if (0xff30..=0xff3f).contains(&marker) {
            out.extend_from_slice(&bytes[at..at + 2]);
            at += 2;
            continue;
        }
        let len = bytes
            .get(at + 2..at + 4)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .ok_or_else(|| Error::Truncated("a main header marker segment".into()))?;
        let end = (at + 2 + len).min(bytes.len());
        if !matches!(marker, TLM | PLM | PPM) {
            out.extend_from_slice(&bytes[at..end]);
        }
        at = end;
    }
    Ok(out)
}

fn tile_header_bin(parts: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for bytes in parts {
        // Past SOT: Lsot 10, or 12 where it is extended (T.801 A.2.2).
        let mut at = 2 + bytes
            .get(2..4)
            .map_or(10, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
        while at + 2 <= bytes.len() {
            let marker = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
            if marker == SOD {
                break;
            }
            if (0xff30..=0xff3f).contains(&marker) {
                out.extend_from_slice(&bytes[at..at + 2]);
                at += 2;
                continue;
            }
            let len = bytes
                .get(at + 2..at + 4)
                .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                .ok_or_else(|| Error::Truncated("a tile-part header marker segment".into()))?;
            let end = (at + 2 + len).min(bytes.len());
            if !matches!(marker, PLT | PPT | SOT) {
                out.extend_from_slice(&bytes[at..end]);
            }
            at = end;
        }
    }
    Ok(out)
}

fn support(style: &markers::Style) -> u32 {
    match &style.kernel {
        // Each lifting step reaches as many sample pairs out as it has coefficients.
        Some(k) => 2 + k.steps.iter().map(|s| 2 * s.0.len() as u32).sum::<u32>(),
        // The 5-3's synthesis filters reach 1 and 2 samples, the 9-7's 3 and 4.
        None if style.reversible => 2,
        None => 4,
    }
}

/// Tile `tile`'s layout, from the main header and the tile's header: it reads no packet.
pub fn tile_layout(cs: &Codestream<'_>, tile: u32) -> Result<TileLayout> {
    if tile >= cs.header.tile_count() {
        return Err(Error::Request(format!("tile {tile} beyond the tile grid")));
    }
    let params = markers::tile_params(cs, tile)?;
    layout_of(cs, tile, &params)
}

fn layout_of(cs: &Codestream<'_>, tile: u32, params: &markers::TileParams) -> Result<TileLayout> {
    let rect = cs.header.tile_rect(tile);
    let mut comps = (0..cs.header.components.len())
        .map(|c| {
            tile::make_comp(
                cs.header.components[c],
                &params.styles[c],
                &params.quants[c],
                &params.prec_quants[c],
                rect,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let grids: Vec<CompGrid> = comps
        .iter_mut()
        .map(|c| {
            std::mem::replace(
                &mut c.grid,
                CompGrid {
                    dx: 1,
                    dy: 1,
                    res: Vec::new(),
                },
            )
        })
        .collect();
    let order = packets::order(
        &grids,
        rect,
        params.global.layers,
        params.global.order,
        &params.poc,
    )
    .into_iter()
    .map(|id| PacketKey {
        layer: id.layer,
        resolution: id.res,
        component: id.comp,
        precinct: id.precinct,
    })
    .collect();
    let components = comps
        .iter()
        .zip(&grids)
        .zip(&params.styles)
        .map(|((comp, grid), style)| ComponentLayout {
            resolutions: comp
                .res
                .iter()
                .zip(&grid.res)
                .map(|(r, g)| ResolutionLayout {
                    x0: g.x0,
                    y0: g.y0,
                    x1: g.x1,
                    y1: g.y1,
                    ppx: g.ppx,
                    ppy: g.ppy,
                    precincts_across: g.pw,
                    precincts_down: g.ph,
                    split: r.split,
                })
                .collect(),
            support: support(style),
        })
        .collect();
    for (comp, grid) in comps.iter_mut().zip(grids) {
        comp.grid = grid;
    }
    Ok(TileLayout {
        tile,
        rect,
        layers: params.global.layers,
        mct: params.global.mct,
        array_mct: params.global.part2_mct
            && params
                .part2_mct
                .as_ref()
                .or(cs.main.part2_mct.as_ref())
                .is_some_and(|s| !s.is_empty()),
        eph: params.global.eph,
        components,
        order,
        comps,
        cb_styles: params.styles.iter().map(|s| s.cb_style).collect(),
    })
}

/// Tile `tile`'s header and packets, read from its tile-parts.
pub fn tile_packets(cs: &Codestream<'_>, tile: u32) -> Result<TilePackets> {
    if tile >= cs.header.tile_count() {
        return Err(Error::Request(format!("tile {tile} beyond the tile grid")));
    }
    let parts: Vec<&TilePartPlace> = cs.tile_parts.iter().filter(|p| p.tile == tile).collect();
    if parts.is_empty() {
        return Err(Error::Request(format!("tile {tile} has no tile-part")));
    }
    let parts = parts
        .iter()
        .map(|p| read_at(&*cs.source, p.offset, p.len as usize))
        .collect::<Result<Vec<_>>>()?;
    let header = tile_header_bin(&parts)?;
    let tile_parts = parts.concat();
    let params = markers::tile_params(cs, tile)?;
    let mut layout = layout_of(cs, tile, &params)?;
    let mut streams = Streams {
        data: &params.data,
        at: 0,
        headers: params.headers.as_deref(),
        hat: 0,
    };
    let mut out = Vec::new();
    for key in layout.order.clone() {
        if streams.at >= streams.data.len()
            && streams.headers.is_none_or(|h| streams.hat >= h.len())
        {
            break;
        }
        if params.global.sop && streams.data.get(streams.at..streams.at + 2) == Some(&[0xff, 0x91])
        {
            streams.at += 6;
        }
        let (at, hat) = (streams.at, streams.hat);
        let c = usize::from(key.component);
        let read = tile::read_packet(
            &mut layout.comps[c],
            PacketId {
                layer: key.layer,
                res: key.resolution,
                comp: key.component,
                precinct: key.precinct,
            },
            layout.cb_styles[c],
            false,
            params.global.eph,
            &mut streams,
            false,
        );
        match read {
            Ok(()) => {}
            // A tile cut short ends with the packets whole before the cut.
            Err(Error::Truncated(_)) => break,
            Err(e) => return Err(e),
        }
        let mut bytes = Vec::new();
        if let Some(h) = streams.headers {
            bytes.extend_from_slice(&h[hat..streams.hat]);
        }
        bytes.extend_from_slice(&streams.data[at..streams.at]);
        out.push(Packet { key, bytes });
    }
    // The precincts' state is the layout's again, for `packet_lengths`.
    let layout = layout_of(cs, tile, &params)?;
    Ok(TilePackets {
        layout,
        header,
        tile_parts,
        packets: out,
    })
}

impl TileLayout {
    /// The lengths of the whole packets at the start of `bytes`, at most `max` of them: the
    /// packets of precinct `precinct` of resolution `resolution` of `component`, layer 0 on,
    /// as a precinct's data-bin holds them. A packet may begin with SOP, which is counted.
    pub fn packet_lengths(
        &mut self,
        component: usize,
        resolution: usize,
        precinct: u32,
        bytes: &[u8],
        max: u16,
    ) -> Result<Vec<usize>> {
        let comp = self
            .comps
            .get_mut(component)
            .ok_or_else(|| Error::Request(format!("component {component}")))?;
        let res = comp
            .res
            .get_mut(resolution)
            .ok_or_else(|| Error::Request(format!("resolution {resolution}")))?;
        let p = precinct as usize;
        if res.bands.first().is_none_or(|b| p >= b.precincts.len()) {
            return Err(Error::Request(format!("precinct {precinct}")));
        }
        // Parsed on copies, the layout's own precincts left fresh for the next call.
        let saved: Vec<_> = res.bands.iter().map(|b| b.precincts[p].clone()).collect();
        let mut streams = Streams {
            data: bytes,
            at: 0,
            headers: None,
            hat: 0,
        };
        let mut lengths = Vec::new();
        let mut result = Ok(());
        for layer in 0..max.min(self.layers) {
            if streams.at >= bytes.len() {
                break;
            }
            let start = streams.at;
            if bytes.get(start..start + 2) == Some(&[0xff, 0x91]) {
                streams.at += 6;
            }
            let read = tile::read_packet(
                comp,
                PacketId {
                    layer,
                    res: resolution as u8,
                    comp: component as u16,
                    precinct,
                },
                self.cb_styles[component],
                false,
                self.eph,
                &mut streams,
                false,
            );
            match read {
                // With EPH, a packet cut just before its EPH is not yet whole.
                Ok(())
                    if !self.eph
                        || bytes[start..streams.at]
                            .windows(2)
                            .any(|w| w == [0xff, 0x92]) =>
                {
                    lengths.push(streams.at - start)
                }
                Ok(()) | Err(Error::Truncated(_)) => break,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        let res = &mut comp.res[resolution];
        for (band, prc) in res.bands.iter_mut().zip(saved) {
            band.precincts[p] = prc;
        }
        result.map(|()| lengths)
    }
}
