// SPDX-License-Identifier: Apache-2.0
//! Marker segments (ISO/IEC 15444-1 Annex A): the main header, where each tile-part lies, and
//! each tile's own coding parameters.

use crate::{Codestream, Error, Result, Source, corrupt, read_at, unsupported};

const SOC: u16 = 0xff4f;
const CAP: u16 = 0xff50;
const SIZ: u16 = 0xff51;
const COD: u16 = 0xff52;
const COC: u16 = 0xff53;
const TLM: u16 = 0xff55;
const PLM: u16 = 0xff57;
const PLT: u16 = 0xff58;
/// Part 2's precinct lengths in a tile-part header (T.801 (06/2021) A.3.14), informational.
const RLT: u16 = 0xff94;
const QCD: u16 = 0xff5c;
const QCC: u16 = 0xff5d;
const RGN: u16 = 0xff5e;
const POC: u16 = 0xff5f;
const PPM: u16 = 0xff60;
const PPT: u16 = 0xff61;
const CRG: u16 = 0xff63;
const COM: u16 = 0xff64;
// Part 2's multiple component transform (ISO/IEC 15444-2, A.3.7 to A.3.9) and component bit
// depths (A.3.6).
const MCT: u16 = 0xff74;
const MCC: u16 = 0xff75;
const MCO: u16 = 0xff77;
const CBD: u16 = 0xff78;
// Part 2's arbitrary decompositions (A.3.3, A.3.4) and wavelet kernels (A.3.5).
const DFS: u16 = 0xff72;
const ADS: u16 = 0xff73;
const ATK: u16 = 0xff79;
// Part 2's non-linear point transform (A.3.10 and Annex K, with Amendment 3's binary
// complement).
const NLT: u16 = 0xff76;
// Part 2's marker segments the engine knows by code and refuses, named for the message: the
// variable DC offset (Annex B), visual masking (Annex E) and precinct-dependent quantization
// (T.801 Table A.19).
const DCO: u16 = 0xff70;
const VMS: u16 = 0xff71;
const QPD: u16 = 0xff5a;
const QPC: u16 = 0xff5b;
const SOT: u16 = 0xff90;
const SOD: u16 = 0xff93;
const EOC: u16 = 0xffd9;

/// Each of Part 2's stages' outputs, the codestream component whose size it has: an output of
/// a collection takes its first input's that is not null; a null one has none.
pub(crate) fn output_sources(stages: &[Vec<Collection>], count: usize) -> Vec<Option<usize>> {
    let mut cur: Vec<Option<usize>> = (0..count).map(Some).collect();
    for stage in stages {
        let n = stage
            .iter()
            .flat_map(|k| k.outputs.iter())
            .max()
            .map_or(0, |&m| m + 1);
        let mut next = vec![None; n];
        for k in stage {
            let source = k.inputs.iter().find_map(|&c| cur.get(c).copied().flatten());
            for &w in &k.outputs {
                next[w] = source;
            }
        }
        cur = next;
    }
    cur
}

/// The image's components (J.2.1): SIZ's where there is no CBD; else CBD's depths, each the
/// size of the codestream component its stages make it from (with no stages, its own), and
/// that component's index.
fn output_components(
    codestream: &[Component],
    depths: Option<&[u8]>,
    stages: Option<&[Vec<Collection>]>,
) -> Result<(Vec<Component>, Vec<usize>)> {
    let Some(depths) = depths else {
        return Ok((codestream.to_vec(), (0..codestream.len()).collect()));
    };
    let sources = match stages {
        Some(stages) => output_sources(stages, codestream.len()),
        None if depths.len() == codestream.len() => (0..codestream.len()).map(Some).collect(),
        None => {
            return corrupt(
                "a CBD stating another number of components than SIZ, with no component \
                 transform stage to make them",
            );
        }
    };
    let mut outputs = Vec::with_capacity(depths.len());
    let mut source_of = Vec::with_capacity(depths.len());
    for (o, &b) in depths.iter().enumerate() {
        // A null output reads as zero, the size of the codestream component of its number;
        // past SIZ's components there is none.
        let source = match sources.get(o).copied().flatten() {
            Some(s) => s,
            None if o < codestream.len() => o,
            None => {
                return unsupported(format!(
                    "image component {o}, which no component transform stage makes (a null \
                     component of no size)"
                ));
            }
        };
        let geometry = codestream[source];
        outputs.push(Component {
            precision: u32::from(b & 0x7f) + 1,
            signed: b & 0x80 != 0,
            ..geometry
        });
        source_of.push(source);
    }
    Ok((outputs, source_of))
}

/// The refusal of a marker segment the engine does not read.
fn refuse_marker<T>(marker: u16, place: &str) -> Result<T> {
    unsupported(format!("marker {marker:04X} in {place}"))
}

/// Part 2's quantization of one resolution level's precinct (QPD, or QPC for one component;
/// T.801 A.3.11, A.3.12).
#[derive(Debug, Clone)]
pub(crate) struct PrecQuant {
    /// QPC's component; `None` for QPD's, every component.
    pub component: Option<usize>,
    /// The resolution level, 0 the lowest.
    pub level: u8,
    pub precinct: u16,
    /// Its sub-bands' quantization, in F.2.4's order within the level.
    pub quant: Quant,
}

/// A QPD (`qpc` false) or QPC segment's body. PLqpd and PLqpc are read as one byte, as A-8
/// and A-10's lengths count them (Tables A.47 and A.48 print 16 bits): the level, plus 128
/// where PPqpd or PPqpc takes two bytes.
fn parse_prec_quant(seg: &[u8], qpc: bool, count: usize) -> Result<PrecQuant> {
    let (component, at) = if qpc {
        let (c, at) = component_index(seg, 0, count)?;
        if c >= count {
            return corrupt(format!("QPC names component {c}, not given"));
        }
        (Some(c), at)
    } else {
        (None, 0)
    };
    let pl = byte(seg, at)?;
    let (precinct, at) = if pl >= 128 {
        (be16(seg, at + 1)?, at + 3)
    } else {
        (u16::from(byte(seg, at + 1)?), at + 2)
    };
    let level = pl & 0x7f;
    if level > 32 {
        return corrupt(format!(
            "a precinct quantization for resolution level {level}"
        ));
    }
    Ok(PrecQuant {
        component,
        level,
        precinct,
        quant: parse_quant(seg, at)?,
    })
}

/// Each component's precinct quantizations from QPD and QPC segments, a component's QPC
/// before the QPD of its level and precinct; two of one kind for one precinct are corrupt.
fn resolve_prec_quants(segs: &[PrecQuant], count: usize) -> Result<Vec<Vec<PrecQuant>>> {
    for (i, a) in segs.iter().enumerate() {
        if segs[..i]
            .iter()
            .any(|b| (b.component, b.level, b.precinct) == (a.component, a.level, a.precinct))
        {
            return corrupt(format!(
                "two precinct quantizations for resolution level {} precinct {}",
                a.level, a.precinct
            ));
        }
    }
    Ok((0..count)
        .map(|c| {
            let own = segs.iter().filter(|q| q.component == Some(c));
            let all = segs.iter().filter(|q| {
                q.component.is_none()
                    && !segs.iter().any(|o| {
                        o.component == Some(c) && (o.level, o.precinct) == (q.level, q.precinct)
                    })
            });
            own.chain(all).cloned().collect()
        })
        .collect())
}

/// Part 2's visual masking of one component (T.801 A.3.2, Annex E).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Vms {
    /// minlevel: the lowest resolution masked.
    pub min_level: u8,
    /// respect_block_boundaries: the neighbourhood kept within the code-block.
    pub blocks: bool,
    /// win_width.
    pub width: u8,
    /// bits_retained.
    pub bits: u8,
    pub alpha: f64,
    pub beta: f64,
}

/// A VMS marker segment (Table A.22): Cvms (a component, or 65535 for all), Svms (minlevel,
/// and respect_block_boundaries in the top bit), Wvms, Rvms, Avms and Bvms (α and β in 128ths).
fn parse_vms(seg: &[u8]) -> Result<(u16, Vms)> {
    if seg.len() != 7 {
        return corrupt("a VMS marker segment of another length than 9");
    }
    let c = be16(seg, 0)?;
    if (16384..65535).contains(&c) {
        return corrupt(format!("VMS names component {c}, a reserved value"));
    }
    let (svms, w, r, a, b) = (seg[2], seg[3], seg[4], seg[5], seg[6]);
    if svms & 0x7f > 32 || w > 8 {
        return corrupt(format!(
            "VMS with minlevel {} or win_width {w}",
            svms & 0x7f
        ));
    }
    if a == 0 {
        // E-4 raises to 1/α.
        return corrupt("VMS with α zero");
    }
    Ok((
        c,
        Vms {
            min_level: svms & 0x7f,
            blocks: svms & 0x80 != 0,
            width: w,
            bits: r,
            alpha: f64::from(a) / 128.0,
            beta: f64::from(b) / 128.0,
        },
    ))
}

/// Each component's VMS, a segment for it outranking one for all (A.3.2), over `base`.
fn resolve_vms(
    segs: &[(u16, Vms)],
    base: &[Option<Vms>],
    where_: &str,
) -> Result<Vec<Option<Vms>>> {
    let mut own: Vec<Option<Vms>> = vec![None; base.len()];
    let mut all = None;
    for &(c, v) in segs {
        let slot = if c == 65535 {
            &mut all
        } else {
            own.get_mut(usize::from(c))
                .ok_or_else(|| Error::Corrupt(format!("VMS names component {c}, not given")))?
        };
        if slot.replace(v).is_some() {
            return corrupt(format!(
                "two VMS marker segments for one component in {where_}"
            ));
        }
    }
    Ok(own
        .into_iter()
        .zip(base)
        .map(|(o, b)| o.or(all).or(*b))
        .collect())
}

/// A DCO marker segment (T.801 A.3.1, Table A.21): Sdco, then one offset a component, 8-bit
/// unsigned, 16-bit signed, or a big-endian 32- or 64-bit float.
fn parse_dco(seg: &[u8], count: usize) -> Result<Vec<f64>> {
    let sdco = byte(seg, 0)?;
    let size = match sdco {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 8,
        _ => return corrupt(format!("DCO type {sdco}, a reserved value")),
    };
    let data = &seg[1..];
    if data.len() != size * count {
        return corrupt(format!(
            "a DCO of {} bytes for {count} components of {size} bytes",
            data.len()
        ));
    }
    let values: Vec<f64> = data
        .chunks_exact(size)
        .map(|b| match sdco {
            0 => f64::from(b[0]),
            1 => f64::from(i16::from_be_bytes([b[0], b[1]])),
            2 => f64::from(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            _ => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        })
        .collect();
    if values
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 2_147_483_647.0)
    {
        return corrupt("a DC offset not finite or past 31 bits");
    }
    Ok(values)
}

/// A region of interest's style, Srgn: 0 the implicit (max-shift) style of Part 1; Part 2's
/// rectangles and ellipses (Annex L) are refused.
fn check_srgn(srgn: u8) -> Result<()> {
    match srgn {
        0 => Ok(()),
        1 | 2 => unsupported(format!(
            "Part 2's region of interest of arbitrary shape (Srgn {srgn}, a {})",
            if srgn == 1 { "rectangle" } else { "ellipse" }
        )),
        _ => unsupported(format!("a region of interest of style {srgn}")),
    }
}

/// Part 2's non-linear point transform (NLT) of one component, applied to its samples last.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Nlt {
    /// Tnlt 0: none.
    None,
    /// Tnlt 1 (K.2.1.2): the reverse gamma-style curve, its normalized parameters (A.45:
    /// exponent E, toe slope S, threshold T, continuity A and B), giving samples of `depth`
    /// bits, signed or not (BDnlt).
    Gamma {
        e: f64,
        s: f64,
        t: f64,
        a: f64,
        b: f64,
        depth: u32,
        signed: bool,
    },
    /// Tnlt 2 (K.2.2): a piecewise-linear table over normalized inputs Dmin to Dmax, its
    /// values normalized (Tk / (2^bt - 1)), giving samples of `depth` bits (BDnlt).
    Lut {
        dmin: f64,
        dmax: f64,
        values: Vec<f64>,
        depth: u32,
        signed: bool,
    },
    /// Tnlt 3 (Amendment 3): two's complement read as sign and magnitude. Each negative
    /// sample `z` of a `b`-bit signed component becomes `min(-2^(b-1) - z - 1, -1)`.
    BinaryComplement,
}

/// One component as SIZ states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
    /// Bits a sample, 1 to 38.
    pub precision: u32,
    /// Whether samples are signed.
    pub signed: bool,
    /// Horizontal and vertical subsampling on the reference grid.
    pub dx: u32,
    pub dy: u32,
}

/// The image and tile geometry and the components (SIZ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// The image area on the reference grid, `x0 <= x < x1`, `y0 <= y < y1`.
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    /// The tile grid's origin and tile size.
    pub tx0: u32,
    pub ty0: u32,
    pub tw: u32,
    pub th: u32,
    /// Tiles across and down.
    pub tiles_across: u32,
    pub tiles_down: u32,
    /// The image's components: SIZ's, or with Part 2's multiple component transform those
    /// CBD states, which the transform makes from SIZ's
    /// ([`Codestream::codestream_components`](crate::Codestream::codestream_components)).
    pub components: Vec<Component>,
}

impl Header {
    /// The number of tiles.
    pub fn tile_count(&self) -> u32 {
        self.tiles_across * self.tiles_down
    }

    /// Tile `t`'s area on the reference grid, `(x0, y0, x1, y1)`.
    pub fn tile_rect(&self, t: u32) -> (u32, u32, u32, u32) {
        let (p, q) = (t % self.tiles_across, t / self.tiles_across);
        let x0 = (self.tx0 + p * self.tw).max(self.x0);
        let y0 = (self.ty0 + q * self.th).max(self.y0);
        let x1 = (self.tx0 as u64 + (p as u64 + 1) * self.tw as u64).min(self.x1 as u64) as u32;
        let y1 = (self.ty0 as u64 + (q as u64 + 1) * self.th as u64).min(self.y1 as u64) as u32;
        (x0, y0, x1, y1)
    }
}

/// What COD states for every component: packet order, layers, colour transform, markers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Global {
    pub sop: bool,
    pub eph: bool,
    pub order: u8,
    pub layers: u16,
    pub mct: bool,
    /// Part 2's multiple component transform, array-based or wavelet-based (SGcod 2, 4 or 6,
    /// T.801 Table A.8), by the main header's MCO.
    pub part2_mct: bool,
    /// Part 2's block coder extension (Scod bit 5 and SXcod's low two bits, T.801 (06/2021)
    /// Table A.11bis, Annex P): where selective arithmetic bypass starts, 0 for Part 1's.
    /// It applies to every component's style under this COD, COC's included.
    pub sxcod: u8,
}

/// A wavelet kernel of Part 2's wavelet-based component transform (T.801 Table A.39).
#[derive(Debug, Clone)]
pub(crate) enum ComponentKernel {
    Irreversible97,
    Reversible53,
    Atk(Kernel),
}

/// The transform of one component collection (T.801 J.3).
#[derive(Debug, Clone)]
pub(crate) enum Transform {
    /// Irreversible decorrelation (J.3.1.1.1): outputs by inputs, row by row; none for the
    /// identity.
    Decorrelation(Option<Vec<f64>>),
    /// Reversible decorrelation (J.3.1.1.3, SERM): N + 1 rows of N integers, row by row, the
    /// first N each changing one component (row l component N − 1 − l, scaled by its entry
    /// there, a power of 2) and the last component N − 1 again, scaled by its last entry
    /// (± a power of 2); none for the default rows.
    Serm(Option<Vec<i64>>),
    /// Dependency (J.3.1.2): each output from its input, offset, and the outputs before it,
    /// weighted by the lower triangle row by row (t10, t20, t21, ...); where reversible, each
    /// row ends in its divisor (t11, t22, ...), a power of 2. None for no prediction.
    Dependency {
        array: Option<Vec<f64>>,
        reversible: bool,
    },
    /// Wavelet-based (J.3.2): the inputs the subbands, lowest first, of `levels` levels of a
    /// one-dimensional transform over components `origin` to `origin` + M - 1.
    Wavelet {
        kernel: ComponentKernel,
        levels: u8,
        origin: u32,
    },
}

/// One component collection of a stage of Part 2's multiple component transform (T.801
/// J.2.3): its input and output intermediate components, its transform, and the offsets
/// added to its outputs.
#[derive(Debug, Clone)]
pub(crate) struct Collection {
    pub inputs: Vec<usize>,
    pub outputs: Vec<usize>,
    pub transform: Transform,
    pub offsets: Option<Vec<f64>>,
}

/// What COD or COC states for one component.
#[derive(Debug, Clone)]
pub(crate) struct Style {
    pub levels: u8,
    /// Code-block width and height exponents.
    pub cbw: u8,
    pub cbh: u8,
    /// The code-block style byte (SPcod's, Table A.19), and in bits 8 and 9 the SXcod of
    /// the COD in force ([`Global::sxcod`]).
    pub cb_style: u16,
    pub reversible: bool,
    /// Precinct width and height exponents, resolution 0 first.
    pub precincts: Vec<(u8, u8)>,
    /// Part 2's decomposition of each level, the first (finest) first: 1 both ways, 2
    /// horizontally alone, 3 vertically alone. Empty where every level is both ways.
    pub decomposition: Vec<u8>,
    /// Part 2's sub-level decompositions (ADS), where the coding style names one.
    pub ads: Option<Ads>,
    /// Part 2's wavelet kernel, where ATK gives it in place of the 5-3 or the 9-7.
    pub kernel: Option<Kernel>,
}

/// A wavelet kernel ATK gives: whole-sample symmetric lifting steps over symmetric extension,
/// each step's coefficients for the neighbour pairs nearest out, reversible with a rounding
/// offset and shift, or irreversible with a scaling factor.
#[derive(Debug, Clone)]
pub(crate) struct Kernel {
    pub index: u8,
    pub reversible: bool,
    /// The first reconstruction step updates the odd samples where set.
    pub odd_first: bool,
    pub k: f32,
    /// Each lifting step in reconstruction order: (coefficients, offset B, shift E).
    pub steps: Vec<(Vec<f32>, i32, u32)>,
}

/// An ADS marker segment (T.801 A.3.4): its index, each level's most sub-levels, dθ (from the
/// finest level; the last stands for the levels past it), and the sub-level structure, dS, in
/// the order F.2.5's LEV_S reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ads {
    pub index: u8,
    pub theta: Vec<u8>,
    pub structure: Vec<u8>,
}

/// What QCD or QCC states for one component: the guard bits and each subband's exponent and
/// mantissa, LL first.
#[derive(Debug, Clone)]
pub(crate) struct Quant {
    pub style: u8,
    pub guard: u8,
    pub steps: Vec<(u8, u16)>,
    /// Part 2's dead-zone adjustments (Annex C, styles 3 to 5): num_nz, nz = num_nz / 2^15;
    /// one for every band (styles 3 and 4, C-2) or one a band (style 5); empty otherwise.
    pub nz: Vec<i16>,
}

impl Quant {
    /// Whether steps are derived from the LL band's (E-5): styles 1, 3 and 9.
    pub fn derived(&self) -> bool {
        matches!(self.style, 1 | 3 | 9)
    }

    /// Whether the indices are trellis coded (Annex D): styles 9 and 10.
    pub fn tcq(&self) -> bool {
        matches!(self.style, 9 | 10)
    }

    /// Subband `band`'s dead-zone adjustment nz_b (C-1, C-2); 0 without one.
    pub fn nz(&self, band: usize) -> Result<f32> {
        let raw = match self.nz.len() {
            0 => 0,
            1 => self.nz[0],
            _ => *self.nz.get(band).ok_or_else(|| {
                Error::Corrupt(format!("QCD or QCC states no dead-zone for subband {band}"))
            })?,
        };
        Ok(f32::from(raw) / 32768.0)
    }

    /// Subband `band`'s exponent and mantissa (band 0 the LL band, then three to a level).
    pub fn step(&self, band: usize) -> Result<(u8, u16)> {
        if self.derived() {
            let (e, m) = self.steps[0];
            let level = band.saturating_sub(1) / 3;
            return Ok((e.saturating_sub(level as u8), m));
        }
        self.steps
            .get(band)
            .copied()
            .ok_or_else(|| Error::Corrupt(format!("QCD or QCC states no step for subband {band}")))
    }
}

/// A progression order change (POC).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Poc {
    pub rs: u8,
    pub cs: u16,
    pub lye: u16,
    pub re: u8,
    pub ce: u16,
    pub order: u8,
}

/// The main header's coding parameters.
#[derive(Debug, Clone)]
pub(crate) struct MainParams {
    pub global: Global,
    pub style: Style,
    pub coc: Vec<Option<Style>>,
    pub qcd: Quant,
    pub qcc: Vec<Option<Quant>>,
    /// SIZ's components: the codestream's, which Part 2's component transform makes the
    /// image's ([`Header::components`]) from.
    pub codestream: Vec<Component>,
    /// For each of the image's components, the codestream component whose size it has.
    pub output_source: Vec<usize>,
    /// Each component's precinct quantizations (QPC, then QPD), from the main header.
    pub prec_quants: Vec<Vec<PrecQuant>>,
    pub roi: Vec<u8>,
    pub poc: Vec<Poc>,
    /// PPM's packed packet headers, one run for each tile-part in codestream order.
    pub ppm: Option<Vec<Vec<u8>>>,
    /// Part 2's multiple component transform: its stages in decoding order, by MCO, each its
    /// collections. None where there is no MCO; no stages where MCO states none.
    pub part2_mct: Option<Vec<Vec<Collection>>>,
    /// What it was resolved from, for tile-part headers' MCT, MCC and MCO to override: the
    /// arrays (index, type, elements), the stages (index, collections), MCO's order.
    pub mct_arrays: Vec<(u8, u8, Vec<f64>)>,
    pub mcc_stages: Vec<(u8, Vec<RawCollection>)>,
    pub mco: Option<Vec<u8>>,
    /// Part 2's variable DC offsets (DCO, Annex B): one a component, in place of the level
    /// shifts; a tile's own outrank them.
    pub dco: Option<Vec<f64>>,
    /// Part 2's decompositions and kernels.
    pub tables: Tables,
    /// Part 2's non-linear point transform of each component.
    pub nlt: Vec<Nlt>,
    /// Part 2's visual masking of each component (VMS, Annex E), from the main header.
    pub vms: Vec<Option<Vms>>,
}

/// Where one tile-part lies.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TilePartPlace {
    pub tile: u32,
    /// From its SOT marker to its last byte.
    pub offset: u64,
    pub len: u64,
}

/// A tile's coding parameters and its bytes, from its tile-parts in order.
pub(crate) struct TileParams {
    pub global: Global,
    pub styles: Vec<Style>,
    pub quants: Vec<Quant>,
    pub roi: Vec<u8>,
    pub poc: Vec<Poc>,
    /// Packed packet headers (PPM or PPT), where the codestream has them.
    pub headers: Option<Vec<u8>>,
    /// The packet data, every tile-part's after its SOD marker.
    pub data: Vec<u8>,
    /// Part 2's component transform stages, where the tile's first tile-part header has MCT,
    /// MCC or MCO overriding the main header's; else the main header's stand.
    pub part2_mct: Option<Vec<Vec<Collection>>>,
    /// The DC offsets in force for the tile: its first tile-part's DCO, else the main header's.
    pub dco: Option<Vec<f64>>,
    /// Each component's visual masking for the tile: its first tile-part's VMS, else the main
    /// header's.
    pub vms: Vec<Option<Vms>>,
    /// Each component's precinct quantizations in force for the tile, first found first.
    pub prec_quants: Vec<Vec<PrecQuant>>,
    /// Each component's NLT for the tile where its first tile-part header has NLT segments
    /// (over the main header's); `None` where it has none.
    pub nlt: Option<Vec<Nlt>>,
}

fn be16(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
        .ok_or_else(|| Error::Corrupt("a marker segment is shorter than its fields".into()))
}

fn be32(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| Error::Corrupt("a marker segment is shorter than its fields".into()))
}

fn byte(b: &[u8], at: usize) -> Result<u8> {
    b.get(at)
        .copied()
        .ok_or_else(|| Error::Corrupt("a marker segment is shorter than its fields".into()))
}

/// A component index: one byte, or two where there are more than 256 components.
fn component_index(seg: &[u8], at: usize, count: usize) -> Result<(usize, usize)> {
    if count > 256 {
        Ok((usize::from(be16(seg, at)?), at + 2))
    } else {
        Ok((usize::from(byte(seg, at)?), at + 1))
    }
}

fn parse_siz(seg: &[u8]) -> Result<Header> {
    // Part 2's single sample overlap (T.801 Table A.2 bit 4, Annex I.3) adds a 16-bit field
    // to SPcod and SPcoc (Tables A.7 and A.11; A.2.3's prose says 8 bits) and has no marker
    // segment of its own, so only Rsiz tells it apart.
    let rsiz = be16(seg, 0)?;
    if rsiz & 0x8000 != 0 {
        // T.801 Table A.2: capabilities that change the syntax or that no decode can do
        // without, named rather than ignored.
        for (bit, name) in [
            (0x0010, "single sample overlap (SSO)"),
            (0x0400, "arbitrary shaped region of interest"),
        ] {
            if rsiz & bit != 0 {
                return unsupported(format!("Part 2's {name}, which Rsiz states"));
            }
        }
    }
    let x1 = be32(seg, 2)?;
    let y1 = be32(seg, 6)?;
    let x0 = be32(seg, 10)?;
    let y0 = be32(seg, 14)?;
    let tw = be32(seg, 18)?;
    let th = be32(seg, 22)?;
    let tx0 = be32(seg, 26)?;
    let ty0 = be32(seg, 30)?;
    let count = usize::from(be16(seg, 34)?);
    if x0 >= x1 || y0 >= y1 {
        return corrupt("SIZ states an empty image");
    }
    if tw == 0 || th == 0 || tx0 > x0 || ty0 > y0 {
        return corrupt("SIZ's tile grid does not cover the image");
    }
    if u64::from(tx0) + u64::from(tw) <= u64::from(x0)
        || u64::from(ty0) + u64::from(th) <= u64::from(y0)
    {
        return corrupt("SIZ's first tile lies outside the image");
    }
    if count == 0 || count > 16384 {
        return corrupt("SIZ states no components or more than 16,384");
    }
    let mut components = Vec::with_capacity(count);
    for c in 0..count {
        let at = 36 + 3 * c;
        let s = byte(seg, at)?;
        let dx = u32::from(byte(seg, at + 1)?);
        let dy = u32::from(byte(seg, at + 2)?);
        let precision = u32::from(s & 0x7f) + 1;
        if precision > 38 || dx == 0 || dy == 0 {
            return corrupt(format!(
                "SIZ's component {c} has precision {precision} or no sampling"
            ));
        }
        components.push(Component {
            precision,
            signed: s & 0x80 != 0,
            dx,
            dy,
        });
    }
    let tiles_across = (u64::from(x1 - tx0)).div_ceil(u64::from(tw));
    let tiles_down = (u64::from(y1 - ty0)).div_ceil(u64::from(th));
    if tiles_across * tiles_down > 65535 {
        return corrupt("SIZ states more than 65,535 tiles");
    }
    Ok(Header {
        x0,
        y0,
        x1,
        y1,
        tx0,
        ty0,
        tw,
        th,
        tiles_across: tiles_across as u32,
        tiles_down: tiles_down as u32,
        components,
    })
}

/// SPcod or SPcoc from `at`, with precincts where `scod & 1`.
/// Part 2's tables a coding style may name: each DFS's levels and each ATK's kernel.
#[derive(Debug, Default, Clone)]
pub(crate) struct Tables {
    pub dfs: Vec<(u16, Vec<u8>)>,
    pub atk: Vec<Kernel>,
    /// The ADS segments in force: the main header's, those of a tile's first tile-part
    /// header taking the place of any with the same index.
    pub ads: Vec<Ads>,
}

fn parse_style(seg: &[u8], at: usize, scod: u8, tables: &Tables) -> Result<Style> {
    let levels_byte = byte(seg, at)?;
    let cbw = byte(seg, at + 1)?;
    let cbh = byte(seg, at + 2)?;
    let cb_style = byte(seg, at + 3)?;
    let transform = byte(seg, at + 4)?;
    // T.801 Table A.9: 0x81 to 0xFF name decomposition style 1 to 127: in the main header
    // a DFS, in a tile-part header an ADS. The engine reads one index as naming both: the DFS
    // of that index (in the main header) gives the levels and their splits, the ADS of that
    // index (the tile's, else the main header's) the sub-levels.
    let (levels, decomposition, ads) = if levels_byte & 0x80 != 0 {
        let index = levels_byte & 0x7f;
        if index == 0 {
            return corrupt("a coding style names decomposition style 0 (a reserved value)");
        }
        let dfs = tables.dfs.iter().find(|d| d.0 == u16::from(index));
        let ads = tables.ads.iter().find(|a| a.index == index).cloned();
        match (dfs, ads) {
            (Some(d), ads) => (d.1.len() as u8, d.1.clone(), ads),
            (None, Some(_)) => {
                return unsupported(format!(
                    "a coding style naming ADS {index} with no DFS {index} to give its levels"
                ));
            }
            (None, None) => {
                return corrupt(format!(
                    "a coding style names decomposition style {index}, neither DFS nor ADS"
                ));
            }
        }
    } else {
        (levels_byte, Vec::new(), None)
    };
    if levels > 32 {
        return corrupt(format!("{levels} decomposition levels, more than 32"));
    }
    if cbw > 8 || cbh > 8 || cbw + cbh > 8 {
        return corrupt("a code-block larger than the standard allows");
    }
    let kernel = if transform > 1 {
        Some(
            tables
                .atk
                .iter()
                .find(|k| k.index == transform)
                .cloned()
                .ok_or_else(|| {
                    Error::Corrupt(format!("a coding style names ATK {transform}, not given"))
                })?,
        )
    } else {
        None
    };
    let mut precincts = Vec::with_capacity(usize::from(levels) + 1);
    for r in 0..=usize::from(levels) {
        if scod & 1 != 0 {
            let p = byte(seg, at + 5 + r)?;
            let (ppx, ppy) = (p & 15, p >> 4);
            if r > 0 && (ppx == 0 || ppy == 0) {
                return corrupt("a precinct of size 1 above the lowest resolution");
            }
            precincts.push((ppx, ppy));
        } else {
            precincts.push((15, 15));
        }
    }
    if cb_style & 0xc0 == 0x80 {
        return corrupt("code-block style 0x80 without HT (a reserved value)");
    }
    Ok(Style {
        levels,
        cbw: cbw + 2,
        cbh: cbh + 2,
        cb_style: u16::from(cb_style),
        reversible: kernel.as_ref().map_or(transform == 1, |k| k.reversible),
        precincts,
        decomposition,
        ads,
        kernel,
    })
}

/// An ADS marker segment: Sads, IOads and DOads, ISads and DSads, each string two bits an
/// element, big-endian, each string padded to a byte as A.3.4's figure lays them out. Its
/// Equation A-3 counts the two strings' elements together, a byte short of that layout where
/// their remainders share one; the figure's layout is read and its length checked.
fn parse_ads(seg: &[u8]) -> Result<Ads> {
    let index = byte(seg, 0)?;
    if !(1..=127).contains(&index) {
        return corrupt(format!("ADS index {index}"));
    }
    let elements = |count: usize, from: usize| -> Result<Vec<u8>> {
        (0..count)
            .map(|d| Ok((byte(seg, from + d / 4)? >> (6 - 2 * (d % 4))) & 3))
            .collect()
    };
    let io = usize::from(byte(seg, 1)?);
    let theta = elements(io, 2)?;
    let at = 2 + io.div_ceil(4);
    let is = usize::from(byte(seg, at)?);
    let structure = elements(is, at + 1)?;
    if seg.len() != at + 1 + is.div_ceil(4) {
        return corrupt(format!(
            "an ADS of {} bytes for {io} and {is} elements",
            seg.len() + 2
        ));
    }
    if theta.contains(&0) {
        return corrupt("an ADS whose levels have no sub-level (a DOads element of 0)");
    }
    Ok(Ads {
        index,
        theta,
        structure,
    })
}

/// A DFS marker segment: its index and each level's decomposition, two bits a level.
fn parse_dfs(seg: &[u8]) -> Result<(u16, Vec<u8>)> {
    let index = be16(seg, 0)?;
    let count = usize::from(byte(seg, 2)?);
    if count == 0 || count > 32 {
        return corrupt(format!("DFS states {count} levels"));
    }
    let mut types = Vec::with_capacity(count);
    for d in 0..count {
        let t = (byte(seg, 3 + d / 4)? >> (6 - 2 * (d % 4))) & 3;
        if t == 0 {
            return unsupported("a DFS level with no decomposition");
        }
        types.push(t);
    }
    Ok((index, types))
}

/// An ATK marker segment: a whole-sample symmetric kernel over symmetric extension.
fn parse_atk(seg: &[u8]) -> Result<Kernel> {
    let satk = be16(seg, 0)?;
    let index = (satk & 0xff) as u8;
    let ctype = (satk >> 8) & 7;
    let whole_sample = satk & 0x0800 != 0;
    let reversible = satk & 0x1000 != 0;
    let odd_first = satk & 0x2000 != 0;
    let symmetric = satk & 0x4000 != 0;
    if index < 2 {
        return corrupt(format!("ATK index {index}"));
    }
    if !whole_sample || !symmetric {
        return unsupported(
            "an ATK kernel other than whole-sample symmetric (an arbitrary filter)",
        );
    }
    if reversible && ctype > 1 {
        return corrupt("a reversible ATK kernel with fractional coefficients");
    }
    let mut at = 2;
    let coefficient = |at: &mut usize| -> Result<f32> {
        let v = match ctype {
            0 => f32::from(byte(seg, *at)? as i8),
            1 => f32::from(be16(seg, *at)? as i16),
            2 => f32::from_bits(be32(seg, *at)?),
            3 => {
                f64::from_bits((u64::from(be32(seg, *at)?) << 32) | u64::from(be32(seg, *at + 4)?))
                    as f32
            }
            _ => return unsupported("ATK coefficients of 128 bits"),
        };
        *at += [1, 2, 4, 8][usize::from(ctype)];
        Ok(v)
    };
    let k = if reversible {
        1.0
    } else {
        coefficient(&mut at)?
    };
    let n = byte(seg, at)?;
    at += 1;
    let mut steps = Vec::with_capacity(usize::from(n));
    for _ in 0..n {
        let (e, b) = if reversible {
            let e = u32::from(byte(seg, at)?);
            let b = i32::from(be16(seg, at + 1)? as i16);
            at += 3;
            (e, b)
        } else {
            (0, 0)
        };
        let lc = byte(seg, at)?;
        at += 1;
        if lc == 0 {
            return corrupt("an ATK lifting step with no coefficient");
        }
        let a = (0..lc)
            .map(|_| coefficient(&mut at))
            .collect::<Result<Vec<_>>>()?;
        if e > 31 {
            return corrupt("an ATK step's shift past 31");
        }
        steps.push((a, b, e));
    }
    if at != seg.len() {
        return corrupt("an ATK marker segment of another length than its kernel");
    }
    Ok(Kernel {
        index,
        reversible,
        odd_first,
        k,
        steps,
    })
}

/// Scoc, of which Part 1 defines the precinct bit alone.
fn check_scoc(scoc: u8) -> Result<u8> {
    if scoc & 0xfe != 0 {
        return unsupported(format!(
            "coding style Scoc {scoc:#04x} (a Part 2 or reserved bit)"
        ));
    }
    Ok(scoc)
}

/// An NLT marker segment (A.3.10): Cnlt (a component, or 65535 for all), BDnlt (the bit depth
/// and sign of the samples it gives, as Ssiz states them) and Tnlt with its parameters
/// (Tables A.45, A.46).
fn parse_nlt(seg: &[u8]) -> Result<(u16, u8, Nlt)> {
    let cnlt = be16(seg, 0)?;
    let bd = byte(seg, 2)?;
    let tnlt = byte(seg, 3)?;
    if (16384..65535).contains(&cnlt) {
        return corrupt(format!("NLT names component {cnlt}, a reserved value"));
    }
    if (bd & 0x7f) > 37 {
        return corrupt("an NLT bit depth past 38");
    }
    let (depth, signed) = (u32::from(bd & 0x7f) + 1, bd & 0x80 != 0);
    let wrong = || corrupt("an NLT marker segment of another length than its type");
    let kind = match tnlt {
        0 | 3 => {
            if seg.len() != 4 {
                return wrong();
            }
            if tnlt == 0 {
                Nlt::None
            } else {
                Nlt::BinaryComplement
            }
        }
        1 => {
            if seg.len() != 4 + 15 {
                return wrong();
            }
            // Five 24-bit numbers, 8 integer bits and 16 fractional.
            let v = |k: usize| {
                let at = 4 + 3 * k;
                f64::from(u32::from_be_bytes([0, seg[at], seg[at + 1], seg[at + 2]])) / 65536.0
            };
            let (e, s, t, a, b) = (v(0), v(1), v(2), v(3), v(4));
            if e == 0.0 || s == 0.0 || a == 0.0 {
                return corrupt("a gamma-style NLT with E, S or A zero (Table A.45's note)");
            }
            Nlt::Gamma {
                e,
                s,
                t,
                a,
                b,
                depth,
                signed,
            }
        }
        2 => {
            // Npoints holds the number of points less one (Table A.46), then Dmin, Dmax and
            // PTval; that many points plus one of PTval's size follow.
            let field = be16(seg, 4)?;
            let (dmin, dmax) = (be32(seg, 6)?, be32(seg, 10)?);
            let bits = byte(seg, 14)?;
            if !(1..=8191).contains(&field) || !(1..=32).contains(&bits) {
                return corrupt(format!(
                    "a table-style NLT of {field} points less one, {bits} bits"
                ));
            }
            if dmax <= dmin {
                return corrupt("a table-style NLT whose Dmax is not past Dmin");
            }
            let size = match bits {
                1..=8 => 1,
                9..=16 => 2,
                _ => 4,
            };
            let points = usize::from(field) + 1;
            if seg.len() != 15 + points * size {
                return wrong();
            }
            let top = ((1_u64 << bits) - 1) as f64;
            let values = seg[15..]
                .chunks_exact(size)
                .map(|c| f64::from(c.iter().fold(0_u32, |acc, &x| acc << 8 | u32::from(x))) / top)
                .collect();
            let unit = f64::from(u32::MAX);
            Nlt::Lut {
                dmin: f64::from(dmin) / unit,
                dmax: f64::from(dmax) / unit,
                values,
                depth,
                signed,
            }
        }
        _ => return corrupt(format!("NLT type {tnlt}, a reserved value")),
    };
    if matches!(kind, Nlt::Gamma { .. } | Nlt::Lut { .. }) && depth > 31 {
        return unsupported(format!("an NLT giving samples of {depth} bits"));
    }
    Ok((cnlt, bd, kind))
}

/// Each component's non-linear point transform: its own NLT, else the one for every
/// component (Cnlt 65535), else none. Each must state the component's bit depth and sign
/// (CBD's, where there is one, else SIZ's), which the two styles read keep. K.2.3 requires
/// it, so a file that states another is corrupt.
fn resolve_nlt(segs: &[(u16, u8, Nlt)], components: &[Component]) -> Result<Vec<Nlt>> {
    resolve_nlt_over(segs, components, &vec![Nlt::None; components.len()])
}

/// As [`resolve_nlt`], over `base` where no segment names a component (a tile's segments over
/// the main header's; A.3.10: tile per component, tile all, main per component, main all).
fn resolve_nlt_over(
    segs: &[(u16, u8, Nlt)],
    components: &[Component],
    base: &[Nlt],
) -> Result<Vec<Nlt>> {
    let mut out: Vec<Option<(u8, &Nlt)>> = vec![None; components.len()];
    let mut all = None;
    for (c, bd, kind) in segs {
        if *c == 65535 {
            if all.replace((*bd, kind)).is_some() {
                return corrupt("two NLT marker segments for every component");
            }
        } else {
            let slot = out
                .get_mut(usize::from(*c))
                .ok_or_else(|| Error::Corrupt(format!("NLT names component {c}, not given")))?;
            if slot.replace((*bd, kind)).is_some() {
                return corrupt(format!("two NLT marker segments for component {c}"));
            }
        }
    }
    components
        .iter()
        .zip(out)
        .zip(base)
        .map(|((comp, own), base)| {
            let Some((bd, kind)) = own.or(all) else {
                return Ok(base.clone());
            };
            // Types 0 and 3 keep the depth and sign (K.1.3, K.2.3); gamma and table types
            // give BDnlt's.
            let same =
                u32::from(bd & 0x7f) + 1 == comp.precision && (bd & 0x80 != 0) == comp.signed;
            if matches!(kind, Nlt::None | Nlt::BinaryComplement) && !same {
                return corrupt("an NLT whose bit depth or sign differs from its component's");
            }
            Ok(kind.clone())
        })
        .collect()
}

fn parse_cod(seg: &[u8], tables: &Tables) -> Result<(Global, Style)> {
    let scod = byte(seg, 0)?;
    if scod & 0xd8 != 0 {
        // Part 1 reserves these bits; Part 2 makes bits 3 and 4 the code-block anchor
        // points (T.801 Table A.5, Annex I.2), which the engine does not read, bit 5 the
        // block coder extension (read below), and reserves the rest.
        return unsupported(format!(
            "coding style Scod {scod:#04x} (Part 2's code-block anchor points, or a reserved \
             bit)"
        ));
    }
    let order = byte(seg, 1)?;
    let layers = be16(seg, 2)?;
    let mct = byte(seg, 4)?;
    if order > 4 {
        return corrupt(format!("progression order {order}"));
    }
    if layers == 0 {
        return corrupt("COD states no quality layers");
    }
    if !matches!(mct, 0 | 1 | 2 | 4 | 6) {
        return corrupt(format!("multiple component transform {mct}"));
    }
    let mut style = parse_style(seg, 5, scod, tables)?;
    // T.801 (06/2021) Figure A.1bis: with Scod bit 5, a 16-bit SXcod follows SPcod (its
    // five bytes and, with precincts, one a resolution).
    let sxcod = if scod & 0x20 != 0 {
        let at = 10
            + if scod & 1 != 0 {
                usize::from(style.levels) + 1
            } else {
                0
            };
        let sx = be16(seg, at)?;
        if sx & !3 != 0 {
            return unsupported(format!("block coder extension SXcod {sx:#06x}"));
        }
        sx as u8
    } else {
        0
    };
    style.cb_style |= u16::from(sxcod) << 8;
    Ok((
        Global {
            sop: scod & 2 != 0,
            eph: scod & 4 != 0,
            order,
            layers,
            mct: mct == 1,
            part2_mct: mct & 6 != 0,
            sxcod,
        },
        style,
    ))
}

fn parse_quant(seg: &[u8], at: usize) -> Result<Quant> {
    let sq = byte(seg, at)?;
    let style = sq & 31;
    let guard = sq >> 5;
    let body = &seg[at + 1..];
    let step_of = |v: u16| ((v >> 11) as u8, v & 0x7ff);
    let mut nz = Vec::new();
    let steps = match style {
        0 => body.iter().map(|&b| (b >> 3, 0)).collect(),
        // Part 1's scalar styles, and trellis coded quantization's (Annex D, Table A.12: 9
        // derived, 10 expounded), whose steps are written alike.
        1 | 2 | 9 | 10 => {
            if body.len() < 2 {
                return corrupt("QCD or QCC states no step");
            }
            body.as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    let v = u16::from_be_bytes([c[0], c[1]]);
                    ((v >> 11) as u8, v & 0x7ff)
                })
                .collect()
        }
        // Part 2's variable scalar quantization (Annex C, Tables A.12 to A.15): 3, the LL
        // band's dead-zone and step (32 bits), the rest derived; 4, one dead-zone, then a
        // step a band; 5, a dead-zone and step a band.
        3 | 5 => {
            if body.is_empty() || !body.len().is_multiple_of(4) {
                return corrupt("a variable dead-zone QCD or QCC of a part of an entry");
            }
            let entries = body.as_chunks::<4>().0;
            if style == 3 && entries.len() != 1 {
                return corrupt("a derived variable dead-zone QCD or QCC of other than one entry");
            }
            nz = entries
                .iter()
                .map(|c| i16::from_be_bytes([c[0], c[1]]))
                .collect();
            entries
                .iter()
                .map(|c| step_of(u16::from_be_bytes([c[2], c[3]])))
                .collect()
        }
        4 => {
            if body.len() < 4 || !body.len().is_multiple_of(2) {
                return corrupt("a variable dead-zone QCD or QCC cut short");
            }
            nz = vec![i16::from_be_bytes([body[0], body[1]])];
            body[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| step_of(u16::from_be_bytes([c[0], c[1]])))
                .collect()
        }
        _ => return corrupt(format!("quantization style {style}")),
    };
    if !matches!(style, 1 | 9) && Vec::<(u8, u16)>::is_empty(&steps) {
        return corrupt("QCD or QCC states no step");
    }
    Ok(Quant {
        style,
        guard,
        steps,
        nz,
    })
}

fn parse_poc(seg: &[u8], count: usize) -> Result<Vec<Poc>> {
    let wide = count > 256;
    let entry = if wide { 9 } else { 7 };
    let mut out = Vec::new();
    for e in seg.chunks_exact(entry) {
        let (cs, at) = if wide {
            (u16::from_be_bytes([e[1], e[2]]), 3)
        } else {
            (u16::from(e[1]), 2)
        };
        let lye = u16::from_be_bytes([e[at], e[at + 1]]);
        let re = e[at + 2];
        let mut ce = if wide {
            u16::from_be_bytes([e[at + 3], e[at + 4]])
        } else {
            u16::from(e[at + 3])
        };
        if ce == 0 {
            ce = 256;
        }
        let order = e[entry - 1];
        if order > 4 {
            return corrupt(format!("progression order {order} in POC"));
        }
        out.push(Poc {
            rs: e[0],
            cs,
            lye,
            re,
            ce,
            order,
        });
    }
    if out.is_empty() {
        return corrupt("POC states no progression");
    }
    Ok(out)
}

/// An MCT marker segment: its index, its array type (0 dependency, 1 decorrelation, 2
/// offset) and its elements as single precision. One segment to an array.
/// One marker segment of an MCT or MCC series (A.3.7, A.3.8): Zmct/Zmcc, the series' key
/// (Imct, or Imcc), Ymct/Ymcc and, for MCC, Qmcc (the first segment's only), its other bytes.
type SeriesPart = (u16, u16, Option<(u16, u16)>, Vec<u8>);

/// An MCT marker segment as a part of its series.
fn mct_part(seg: &[u8]) -> Result<SeriesPart> {
    let (z, imct) = (be16(seg, 0)?, be16(seg, 2)?);
    Ok(if z == 0 {
        (0, imct, Some((be16(seg, 4)?, 0)), seg[6..].to_vec())
    } else {
        (z, imct, None, seg[4..].to_vec())
    })
}

/// An MCC marker segment as a part of its series.
fn mcc_part(seg: &[u8]) -> Result<SeriesPart> {
    let (z, imcc) = (be16(seg, 0)?, u16::from(byte(seg, 2)?));
    Ok(if z == 0 {
        (
            0,
            imcc,
            Some((be16(seg, 3)?, be16(seg, 5)?)),
            seg[7..].to_vec(),
        )
    } else {
        (z, imcc, None, seg[3..].to_vec())
    })
}

/// A header's series joined (A.3.7, A.3.8): the parts of each key in Z order 0 to Y, in the
/// same header, their bytes appended; with the first part's Qmcc. Keys in first-part order.
fn join_series(parts: Vec<SeriesPart>, what: &str) -> Result<Vec<(u16, u16, Vec<u8>)>> {
    let mut done: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    // Series begun and not ended: key, the next Z, the last, Qmcc, the bytes so far.
    let mut open: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();
    for (z, key, first, bytes) in parts {
        match first {
            Some((y, q)) => {
                if open.iter().any(|o| o.0 == key) {
                    return corrupt(format!("an {what} series begun again before it ended"));
                }
                if y == 0 {
                    done.push((key, q, bytes));
                } else {
                    open.push((key, 1, y, q, bytes));
                }
            }
            None => {
                let Some(k) = open.iter().position(|o| o.0 == key) else {
                    return corrupt(format!("an {what} marker segment {z} of no series"));
                };
                let o = &mut open[k];
                if o.1 != z {
                    return corrupt(format!("an {what} series out of order"));
                }
                o.4.extend_from_slice(&bytes);
                o.1 += 1;
                if z == o.2 {
                    let (key, _, _, q, bytes) = open.remove(k);
                    done.push((key, q, bytes));
                }
            }
        }
    }
    if !open.is_empty() {
        return corrupt(format!("an {what} series cut short"));
    }
    Ok(done)
}

/// An MCT array from its series' Imct and joined bytes: its index, its array type (0
/// dependency, 1 decorrelation, 2 offsets) and its elements.
fn mct_array(imct: u16, data: &[u8]) -> Result<(u8, u8, Vec<f64>)> {
    let (index, kind, element) = (
        (imct & 0xff) as u8,
        ((imct >> 8) & 3) as u8,
        (imct >> 10) & 3,
    );
    if kind == 3 {
        return corrupt("an MCT array of type 3 (a reserved value)");
    }
    let size = [2, 4, 4, 8][usize::from(element)];
    if !data.len().is_multiple_of(size) {
        return corrupt("an MCT array whose bytes are not a whole number of elements");
    }
    let values = data
        .chunks_exact(size)
        .map(|b| match element {
            0 => f64::from(i16::from_be_bytes([b[0], b[1]])),
            1 => f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            2 => f64::from(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            _ => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        })
        .collect();
    Ok((index, kind, values))
}

/// One component collection as MCC states it (T.801 Table A.34): Xmcc's type, the input and
/// output components, Tmcc, and Omcc for a wavelet-based transform.
#[derive(Debug, Clone)]
pub(crate) struct RawCollection {
    kind: u8,
    inputs: Vec<usize>,
    outputs: Vec<usize>,
    t: u32,
    origin: u32,
}

/// An MCC stage from its series' index, Qmcc and joined bytes: its collections.
fn mcc_stage(index: u8, count: u16, seg: &[u8]) -> Result<(u8, Vec<RawCollection>)> {
    let mut at = 0;
    let mut out = Vec::new();
    let list = |at: &mut usize| -> Result<Vec<usize>> {
        let n = be16(seg, *at)?;
        *at += 2;
        let wide = n & 0x8000 != 0;
        (0..n & 0x7fff)
            .map(|_| {
                let v = if wide {
                    usize::from(be16(seg, *at)?)
                } else {
                    usize::from(byte(seg, *at)?)
                };
                *at += if wide { 2 } else { 1 };
                Ok(v)
            })
            .collect()
    };
    for _ in 0..count {
        let kind = byte(seg, at)? & 3;
        at += 1;
        let inputs = list(&mut at)?;
        let outputs = list(&mut at)?;
        let t = (u32::from(byte(seg, at)?) << 16)
            | (u32::from(byte(seg, at + 1)?) << 8)
            | u32::from(byte(seg, at + 2)?);
        at += 3;
        let origin = if kind == 3 {
            let o = be32(seg, at)?;
            at += 4;
            o
        } else {
            0
        };
        out.push(RawCollection {
            kind,
            inputs,
            outputs,
            t,
            origin,
        });
    }
    if at != seg.len() {
        return corrupt("an MCC whose collections do not fill it");
    }
    Ok((index, out))
}

/// A header's MCT arrays, its series joined.
fn arrays_of(parts: Vec<SeriesPart>) -> Result<Vec<(u8, u8, Vec<f64>)>> {
    join_series(parts, "MCT")?
        .into_iter()
        .map(|(imct, _, data)| mct_array(imct, &data))
        .collect()
}

/// A header's MCC stages, its series joined.
fn stages_of(parts: Vec<SeriesPart>) -> Result<Vec<(u8, Vec<RawCollection>)>> {
    join_series(parts, "MCC")?
        .into_iter()
        .map(|(index, q, data)| mcc_stage(index as u8, q, &data))
        .collect()
}

/// MCO's stages, each its MCC's collections resolved against the arrays: the decoding order.
fn resolve_stages(
    order: &[u8],
    stages: &[(u8, Vec<RawCollection>)],
    arrays: &[(u8, u8, Vec<f64>)],
    tables: &Tables,
    n: usize,
) -> Result<Vec<Vec<Collection>>> {
    let mut out = Vec::with_capacity(order.len());
    for (k, &i) in order.iter().enumerate() {
        let (_, collections) = stages.iter().find(|s| s.0 == i).ok_or_else(|| {
            Error::Corrupt(format!("MCO names MCC stage {i}, which is not given"))
        })?;
        let stage = collections
            .iter()
            .map(|raw| resolve_collection(raw, arrays, tables))
            .collect::<Result<Vec<_>>>()?;
        // The first stage's inputs are the codestream's components (J.2.2).
        if k == 0 && stage.iter().flat_map(|c| &c.inputs).any(|&c| c >= n) {
            return corrupt("MCC names a component SIZ does not state");
        }
        let mut written = std::collections::HashSet::new();
        if !stage
            .iter()
            .flat_map(|c| &c.outputs)
            .all(|&c| written.insert(c))
        {
            return corrupt("an MCC stage writing one component twice");
        }
        out.push(stage);
    }
    Ok(out)
}

/// A stage's collection as its transform reads it (T.801 J.3), its arrays found by index and
/// type among the main header's MCT segments and its kernel among its ATK segments.
fn resolve_collection(
    raw: &RawCollection,
    arrays: &[(u8, u8, Vec<f64>)],
    tables: &Tables,
) -> Result<Collection> {
    let array = |i: u32, kind: u8| -> Result<Option<Vec<f64>>> {
        let i = (i & 0xff) as u8;
        if i == 0 {
            return Ok(None);
        }
        arrays
            .iter()
            .find(|a| a.0 == i && a.1 == kind)
            .map(|a| Some(a.2.clone()))
            .ok_or_else(|| {
                Error::Corrupt(format!("MCC names MCT array {i} of type {kind}, not given"))
            })
    };
    let (n, m) = (raw.inputs.len(), raw.outputs.len());
    if n == 0 || m == 0 {
        return corrupt("an MCC collection with no inputs or no outputs");
    }
    let integral = |v: &[f64]| {
        v.iter()
            .all(|x| x.fract() == 0.0 && x.abs() < 2_147_483_648.0)
    };
    let offsets = array(raw.t >> 8, 2)?;
    if offsets.as_ref().is_some_and(|v| v.len() < m) {
        return corrupt("MCT offsets fewer than the outputs");
    }
    let transform = 'serm: {
        match raw.kind {
            1 => {
                if raw.t & 0x1_0000 != 0 {
                    if n != m {
                        return corrupt(
                            "a reversible decorrelation transform of another number of outputs \
                         than inputs",
                        );
                    }
                    let Some(t) = array(raw.t, 1)? else {
                        if offsets.as_ref().is_some_and(|o| !integral(o)) {
                            return corrupt(
                                "a reversible transform's offsets of other than integers",
                            );
                        }
                        break 'serm Transform::Serm(None);
                    };
                    if t.len() != (n + 1) * n || !integral(&t) {
                        return corrupt(format!(
                            "a reversible decorrelation array of {} elements for {n} components, \
                         or of other than integers",
                            t.len()
                        ));
                    }
                    let t: Vec<i64> = t.iter().map(|&x| x as i64).collect();
                    // Each row's scale: t_l(N−1−l) a power of 2, t_N(N−1) ± one (J.3.1.1.3).
                    let power = |x: i64| x >= 1 && (x as u64).is_power_of_two();
                    if (0..n).any(|l| !power(t[l * n + n - 1 - l]))
                        || !power(t[n * n + n - 1].abs())
                    {
                        return corrupt("a reversible decorrelation scale other than a power of 2");
                    }
                    if offsets.as_ref().is_some_and(|o| !integral(o)) {
                        return corrupt("a reversible transform's offsets of other than integers");
                    }
                    break 'serm Transform::Serm(Some(t));
                }
                let matrix = array(raw.t, 1)?;
                if matrix.as_ref().is_some_and(|t| t.len() != n * m) || (matrix.is_none() && n != m)
                {
                    return corrupt("an MCT matrix of another size than its components");
                }
                Transform::Decorrelation(matrix)
            }
            0 => {
                let reversible = raw.t & 0x1_0000 != 0;
                if n != m {
                    return corrupt(
                        "a dependency transform of another number of outputs than inputs",
                    );
                }
                let array = array(raw.t, 0)?;
                if let Some(a) = &array {
                    let want = if reversible {
                        m * (m + 1) / 2 - 1
                    } else {
                        m * (m - 1) / 2
                    };
                    if a.len() != want {
                        return corrupt(format!(
                            "a dependency array of {} elements for {m} components",
                            a.len()
                        ));
                    }
                    if reversible {
                        if !integral(a) {
                            return corrupt("a reversible dependency array of other than integers");
                        }
                        // Each row's divisor, t_ii, the last of its row.
                        let mut at = 0;
                        for i in 1..m {
                            at += i + 1;
                            let d = a[at - 1];
                            if !(d >= 1.0 && (d as u64).is_power_of_two()) {
                                return corrupt(format!(
                                    "a reversible dependency divisor of {d}, not a power of 2"
                                ));
                            }
                        }
                    }
                }
                if reversible && offsets.as_ref().is_some_and(|o| !integral(o)) {
                    return corrupt("a reversible transform's offsets of other than integers");
                }
                Transform::Dependency { array, reversible }
            }
            3 => {
                if n != m {
                    return corrupt("a wavelet transform of another number of outputs than inputs");
                }
                let levels = ((raw.t >> 16) & 0x3f) as u8;
                if levels > 32 {
                    return corrupt(format!("a component wavelet transform of {levels} levels"));
                }
                let kernel = match (raw.t & 0xff) as u8 {
                    0 => ComponentKernel::Irreversible97,
                    1 => ComponentKernel::Reversible53,
                    k => ComponentKernel::Atk(
                        tables
                            .atk
                            .iter()
                            .find(|a| a.index == k)
                            .cloned()
                            .ok_or_else(|| {
                                Error::Corrupt(format!("MCC names ATK {k}, not given"))
                            })?,
                    ),
                };
                let reversible = match &kernel {
                    ComponentKernel::Irreversible97 => false,
                    ComponentKernel::Reversible53 => true,
                    ComponentKernel::Atk(k) => k.reversible,
                };
                if reversible && offsets.as_ref().is_some_and(|o| !integral(o)) {
                    return corrupt("a reversible transform's offsets of other than integers");
                }
                if u64::from(raw.origin) + m as u64 > u64::from(u32::MAX) + 1 {
                    return corrupt("a component wavelet transform past the reference grid");
                }
                Transform::Wavelet {
                    kernel,
                    levels,
                    origin: raw.origin,
                }
            }
            _ => return corrupt("an MCC collection of type 2 (a reserved value)"),
        }
    };
    Ok(Collection {
        inputs: raw.inputs.clone(),
        outputs: raw.outputs.clone(),
        transform,
        offsets,
    })
}

/// Read the main header and walk the tile-parts.
pub(crate) fn open<'a>(source: Box<dyn Source + 'a>) -> Result<Codestream<'a>> {
    let total = source.len();
    let head = read_at(&*source, 0, 2)?;
    if u16::from_be_bytes([head[0], head[1]]) != SOC {
        return corrupt("the codestream does not begin with SOC");
    }
    let mut at = 2_u64;
    let mut header = None;
    let mut cod = None;
    let mut qcd = None;
    let mut coc = Vec::new();
    let mut qcc = Vec::new();
    let mut roi = Vec::new();
    let mut poc = Vec::new();
    let mut ppm: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut mct_parts: Vec<SeriesPart> = Vec::new();
    let mut mcc_parts: Vec<SeriesPart> = Vec::new();
    let mut dco_seg: Option<Vec<u8>> = None;
    let mut vms_segs: Vec<(u16, Vms)> = Vec::new();
    let mut qp_segs: Vec<PrecQuant> = Vec::new();
    // Whether Rsiz states precinct-dependent quantization, whose SOT is extended (A.2.2).
    let mut extended_sot = false;
    let mut tables = Tables::default();
    let mut cod_seg: Option<Vec<u8>> = None;
    let mut coc_segs: Vec<Vec<u8>> = Vec::new();
    let mut stage_order: Option<Vec<u8>> = None;
    let mut depths: Option<Vec<u8>> = None;
    let mut nlt_segs: Vec<(u16, u8, Nlt)> = Vec::new();
    loop {
        let m = read_at(&*source, at, 4)?;
        let marker = u16::from_be_bytes([m[0], m[1]]);
        if marker == SOT {
            break;
        }
        if marker >> 8 != 0xff {
            return corrupt(format!("no marker at byte {at} of the main header"));
        }
        if (0xff30..=0xff3f).contains(&marker) {
            // Reserved markers with no parameters (A.1.3), skipped.
            at += 2;
            continue;
        }
        let len = u64::from(u16::from_be_bytes([m[2], m[3]]));
        if len < 2 {
            return corrupt("a marker segment shorter than its length field");
        }
        let seg = read_at(&*source, at + 4, (len - 2) as usize)?;
        let count = header.as_ref().map_or(0, |h: &Header| h.components.len());
        match marker {
            SIZ => {
                let h = parse_siz(&seg)?;
                extended_sot = be16(&seg, 0)? & 0x8800 == 0x8800;
                coc = vec![None; h.components.len()];
                qcc = vec![None; h.components.len()];
                roi = vec![0; h.components.len()];
                header = Some(h);
            }
            _ if header.is_none() => return corrupt("SIZ does not follow SOC"),
            // Parsed once the header's DFS and ATK segments are known.
            COD => cod_seg = Some(seg),
            COC => coc_segs.push(seg),
            DFS => tables.dfs.push(parse_dfs(&seg)?),
            ADS => {
                let a = parse_ads(&seg)?;
                tables.ads.retain(|b| b.index != a.index);
                tables.ads.push(a);
            }
            ATK => tables.atk.push(parse_atk(&seg)?),
            QCD => qcd = Some(parse_quant(&seg, 0)?),
            QCC => {
                let (c, next) = component_index(&seg, 0, count)?;
                let q = parse_quant(&seg, next)?;
                *qcc.get_mut(c)
                    .ok_or_else(|| Error::Corrupt("QCC names no component".into()))? = Some(q);
            }
            RGN => {
                let (c, next) = component_index(&seg, 0, count)?;
                check_srgn(byte(&seg, next)?)?;
                *roi.get_mut(c)
                    .ok_or_else(|| Error::Corrupt("RGN names no component".into()))? =
                    byte(&seg, next + 1)?;
            }
            POC => poc = parse_poc(&seg, count)?,
            PPM => ppm.push((byte(&seg, 0)?, seg[1..].to_vec())),
            MCT => mct_parts.push(mct_part(&seg)?),
            MCC => mcc_parts.push(mcc_part(&seg)?),
            MCO => {
                let n = usize::from(byte(&seg, 0)?);
                stage_order = Some(
                    (0..n)
                        .map(|k| byte(&seg, 1 + k))
                        .collect::<Result<Vec<_>>>()?,
                );
            }
            CBD => {
                let n = be16(&seg, 0)?;
                let one = n & 0x8000 != 0;
                let n = usize::from(n & 0x7fff);
                let bytes = if one { 1 } else { n };
                depths = Some(
                    (0..bytes)
                        .map(|k| byte(&seg, 2 + k))
                        .collect::<Result<Vec<_>>>()?,
                );
                if one {
                    depths = depths.map(|d| vec![d[0]; n]);
                }
            }
            CAP | TLM | PLM | CRG | COM => {}
            NLT => nlt_segs.push(parse_nlt(&seg)?),
            VMS => vms_segs.push(parse_vms(&seg)?),
            DCO if dco_seg.is_some() => return corrupt("two DCOs in the main header"),
            DCO => dco_seg = Some(seg.to_vec()),
            QPD | QPC => qp_segs.push(parse_prec_quant(&seg, marker == QPC, count)?),
            _ => return refuse_marker(marker, "the main header"),
        }
        at += 2 + len;
    }
    let mut header = header.ok_or_else(|| Error::Corrupt("no SIZ".into()))?;
    if let Some(seg) = cod_seg {
        cod = Some(parse_cod(&seg, &tables)?);
    }
    for seg in coc_segs {
        let count = header.components.len();
        let (c, next) = component_index(&seg, 0, count)?;
        let scoc = check_scoc(byte(&seg, next)?)?;
        let s = parse_style(&seg, next + 1, scoc, &tables)?;
        *coc.get_mut(c)
            .ok_or_else(|| Error::Corrupt("COC names no component".into()))? = Some(s);
    }
    let (global, style) = cod.ok_or_else(|| Error::Corrupt("the main header has no COD".into()))?;
    let arrays = arrays_of(mct_parts)?;
    let stages = stages_of(mcc_parts)?;
    let part2_mct = stage_order
        .as_ref()
        .map(|order| resolve_stages(order, &stages, &arrays, &tables, header.components.len()))
        .transpose()?;
    if global.part2_mct && part2_mct.is_none() {
        return corrupt("COD asks for Part 2's component transform with no MCO");
    }
    let dco = dco_seg
        .map(|s| parse_dco(&s, header.components.len()))
        .transpose()?;
    // A.3.1: DCO "shall not be used with the multiple component transform" (Part 2's).
    if dco.is_some() && part2_mct.as_ref().is_some_and(|s| !s.is_empty()) {
        return corrupt("a DCO with Part 2's multiple component transform");
    }
    let vms = resolve_vms(
        &vms_segs,
        &vec![None; header.components.len()],
        "the main header",
    )?;
    let main_end = at;
    let qcd = qcd.ok_or_else(|| Error::Corrupt("the main header has no QCD".into()))?;
    if global.mct && header.components.len() < 3 {
        return corrupt("COD asks for a colour transform with fewer than three components");
    }
    // SIZ states the codestream's components; with Part 2's transform, CBD states the image's,
    // those the stages make (J.2.1), each the size of the components its collection takes.
    let codestream = header.components.clone();
    let (outputs, output_source) = output_components(
        &codestream,
        depths.as_deref(),
        part2_mct
            .as_deref()
            .filter(|s| !s.is_empty() && global.part2_mct),
    )?;
    header.components = outputs;
    // NLT is the last step, over the image's components.
    let nlt = resolve_nlt(&nlt_segs, &header.components)?;

    // The tile-parts, by their SOT markers alone.
    let mut tile_parts = Vec::new();
    while at + 2 <= total {
        let m = read_at(&*source, at, 2)?;
        let marker = u16::from_be_bytes([m[0], m[1]]);
        if marker == EOC {
            break;
        }
        if marker != SOT {
            return corrupt(format!(
                "no SOT at byte {at}, where a tile-part should begin"
            ));
        }
        let s = read_at(&*source, at, 12)?;
        // Lsot 10; 12 where Rsiz states precinct-dependent quantization, its TPsot and TNsot
        // taking 16 bits each (A.2.2; Table A.3 prints Lsot 10, which its fields exceed).
        let lsot = u16::from_be_bytes([s[2], s[3]]);
        if lsot != 10 && !(extended_sot && lsot == 12) {
            return corrupt(format!("an SOT of length {lsot}"));
        }
        let tile = u32::from(u16::from_be_bytes([s[4], s[5]]));
        let psot = u64::from(u32::from_be_bytes([s[6], s[7], s[8], s[9]]));
        if tile >= header.tile_count() {
            return corrupt(format!("tile {tile} beyond the tile grid"));
        }
        let len = if psot == 0 {
            // The last tile-part runs to EOC, or to the end.
            let end = if total >= at + 14 && read_at(&*source, total - 2, 2)? == [0xff, 0xd9] {
                total - 2
            } else {
                total
            };
            end - at
        } else {
            psot
        };
        if len < u64::from(lsot) + 4 {
            return corrupt(format!("tile-part at byte {at} is shorter than its header"));
        }
        // A tile-part longer than what is left is read as the last, to the end, as OpenJPEG
        // reads it; packets past the end are then absent.
        let (len, last) = if at + len > total {
            (total - at, true)
        } else {
            (len, false)
        };
        tile_parts.push(TilePartPlace {
            tile,
            offset: at,
            len,
        });
        at += len;
        if psot == 0 || last {
            break;
        }
    }

    // PPM's runs: its segments in Zppm order, then one run (Nppm and its bytes) for each
    // tile-part in codestream order.
    let ppm = if ppm.is_empty() {
        None
    } else {
        ppm.sort_by_key(|(z, _)| *z);
        let all: Vec<u8> = ppm.into_iter().flat_map(|(_, b)| b).collect();
        let mut runs = Vec::new();
        let mut i = 0;
        while i < all.len() {
            let n = be32(&all, i)? as usize;
            let run = all
                .get(i + 4..i + 4 + n)
                .ok_or_else(|| Error::Corrupt("PPM's packed headers are cut short".into()))?;
            runs.push(run.to_vec());
            i += 4 + n;
        }
        if runs.len() < tile_parts.len() {
            return corrupt("PPM holds fewer runs than there are tile-parts");
        }
        Some(runs)
    };

    let prec_quants = resolve_prec_quants(&qp_segs, codestream.len())?;
    Ok(Codestream {
        header,
        main: MainParams {
            global,
            style,
            coc,
            qcd,
            qcc,
            roi,
            poc,
            ppm,
            part2_mct,
            mct_arrays: arrays,
            mcc_stages: stages,
            mco: stage_order,
            dco,
            vms,
            tables,
            nlt,
            prec_quants,
            codestream,
            output_source,
        },
        tile_parts,
        main_end,
        source,
    })
}

/// Tile `tile`'s parameters and bytes, from its tile-parts.
pub(crate) fn tile_params(cs: &Codestream<'_>, tile: u32) -> Result<TileParams> {
    let main = &cs.main;
    let count = main.codestream.len();
    let mut global = main.global;
    let mut tile_cod: Option<Style> = None;
    let mut tile_coc: Vec<Option<Style>> = vec![None; count];
    // COD and COC are read once the first tile-part's header is, so an ADS after them counts.
    let mut cod_seg: Option<Vec<u8>> = None;
    let mut coc_segs: Vec<Vec<u8>> = Vec::new();
    let mut tables = main.tables.clone();
    let mut tile_qcd: Option<Quant> = None;
    let mut tile_qcc: Vec<Option<Quant>> = vec![None; count];
    let mut roi = main.roi.clone();
    let mut poc: Option<Vec<Poc>> = None;
    let mut ppt: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut packed_ppm: Option<Vec<u8>> = None;
    let mut data = Vec::new();
    let mut parts = 0;
    let (mut mct_parts, mut mcc_parts, mut tile_mco) = (Vec::new(), Vec::new(), None);
    let mut tile_dco: Option<Vec<f64>> = None;
    let mut tile_vms: Vec<(u16, Vms)> = Vec::new();
    let mut tile_nlt: Vec<(u16, u8, Nlt)> = Vec::new();
    let mut tile_qp: Vec<PrecQuant> = Vec::new();
    for (index, place) in cs.tile_parts.iter().enumerate() {
        if place.tile != tile {
            continue;
        }
        let bytes = read_at(&*cs.source, place.offset, place.len as usize)?;
        let first = parts == 0;
        parts += 1;
        let mut at = 2 + usize::from(be16(&bytes, 2)?);
        loop {
            let marker = be16(&bytes, at)?;
            if marker == SOD {
                at += 2;
                break;
            }
            if (0xff30..=0xff3f).contains(&marker) {
                at += 2;
                continue;
            }
            let len = usize::from(be16(&bytes, at + 2)?);
            if len < 2 {
                return corrupt("a marker segment shorter than its length field");
            }
            let seg = bytes.get(at + 4..at + 2 + len).ok_or_else(|| {
                Error::Corrupt("a tile-part header runs past its tile-part".into())
            })?;
            match marker {
                COD | COC | QCD | QCC | RGN if !first => {
                    return corrupt("coding parameters in a tile's later tile-part");
                }
                COD => cod_seg = Some(seg.to_vec()),
                COC => coc_segs.push(seg.to_vec()),
                ADS if !first => return corrupt("an ADS in a tile's later tile-part"),
                VMS if !first => return corrupt("a VMS in a tile's later tile-part"),
                VMS => tile_vms.push(parse_vms(seg)?),
                DCO if !first => return corrupt("a DCO in a tile's later tile-part"),
                DCO if tile_dco.is_some() => return corrupt("two DCOs in a tile-part header"),
                DCO => tile_dco = Some(parse_dco(seg, count)?),
                MCT | MCC | MCO if !first => {
                    return corrupt("a component transform segment in a tile's later tile-part");
                }
                MCT => mct_parts.push(mct_part(seg)?),
                MCC => mcc_parts.push(mcc_part(seg)?),
                MCO if tile_mco.is_some() => return corrupt("two MCOs in a tile-part header"),
                MCO => {
                    let n = usize::from(byte(seg, 0)?);
                    tile_mco = Some(
                        (0..n)
                            .map(|k| byte(seg, 1 + k))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                ADS => {
                    let a = parse_ads(seg)?;
                    tables.ads.retain(|b| b.index != a.index);
                    tables.ads.push(a);
                }
                QCD => tile_qcd = Some(parse_quant(seg, 0)?),
                QCC => {
                    let (c, next) = component_index(seg, 0, count)?;
                    let q = parse_quant(seg, next)?;
                    *tile_qcc
                        .get_mut(c)
                        .ok_or_else(|| Error::Corrupt("QCC names no component".into()))? = Some(q);
                }
                RGN => {
                    let (c, next) = component_index(seg, 0, count)?;
                    check_srgn(byte(seg, next)?)?;
                    *roi.get_mut(c)
                        .ok_or_else(|| Error::Corrupt("RGN names no component".into()))? =
                        byte(seg, next + 1)?;
                }
                POC => poc
                    .get_or_insert_with(Vec::new)
                    .extend(parse_poc(seg, count)?),
                PPT => ppt.push((byte(seg, 0)?, seg[1..].to_vec())),
                // RLT, like PLT, only locates packets; the engine walks the headers instead.
                PLT | RLT | COM => {}
                // QPD and QPC may come in any tile-part, before the packets they quantize.
                QPD | QPC => tile_qp.push(parse_prec_quant(seg, marker == QPC, count)?),
                NLT if !first => return corrupt("an NLT in a tile's later tile-part"),
                NLT => tile_nlt.push(parse_nlt(seg)?),
                _ => return refuse_marker(marker, "a tile-part header"),
            }
            at += 2 + len;
        }
        if first {
            if let Some(seg) = cod_seg.take() {
                let (g, s) = parse_cod(&seg, &tables)?;
                global = g;
                // A tile's COD outranks the main header's COC.
                tile_cod = Some(s);
            }
            for seg in coc_segs.drain(..) {
                let (c, next) = component_index(&seg, 0, count)?;
                let scoc = check_scoc(byte(&seg, next)?)?;
                let s = parse_style(&seg, next + 1, scoc, &tables)?;
                *tile_coc
                    .get_mut(c)
                    .ok_or_else(|| Error::Corrupt("COC names no component".into()))? = Some(s);
            }
        }
        if let Some(runs) = &main.ppm {
            packed_ppm
                .get_or_insert_with(Vec::new)
                .extend_from_slice(&runs[index]);
        }
        data.extend_from_slice(&bytes[at..]);
    }
    if parts == 0 {
        return Err(Error::Request(format!("tile {tile} has no tile-part")));
    }
    if global.mct && count < 3 {
        return corrupt("COD asks for a colour transform with fewer than three components");
    }
    // The COD in force (the tile's, else the main header's) gives every style its SXcod.
    let styles = (0..count)
        .map(|c| {
            let mut s = tile_coc[c]
                .clone()
                .or_else(|| tile_cod.clone())
                .or_else(|| main.coc[c].clone())
                .unwrap_or_else(|| main.style.clone());
            s.cb_style = (s.cb_style & 0xff) | u16::from(global.sxcod) << 8;
            s
        })
        .collect();
    let quants = (0..count)
        .map(|c| {
            tile_qcc[c]
                .clone()
                .or_else(|| tile_qcd.clone())
                .or_else(|| main.qcc[c].clone())
                .unwrap_or_else(|| main.qcd.clone())
        })
        .collect();
    // A.3.11's order: the tile's QPC and QPD, then its QCC and QCD (which set the main
    // header's precinct quantizations aside), then the main header's QPC and QPD.
    let tile_qp = resolve_prec_quants(&tile_qp, count)?;
    let prec_quants = (0..count)
        .map(|c| {
            let mut q = tile_qp[c].clone();
            if tile_qcc[c].is_none() && tile_qcd.is_none() {
                q.extend(main.prec_quants[c].iter().cloned());
            }
            q
        })
        .collect();
    // A tile's MCT and MCC override the main header's of the same index (and, for MCT, type:
    // Imct's low ten bits), its MCO the main header's order (A.3.7 to A.3.9).
    let part2_mct = if mct_parts.is_empty() && mcc_parts.is_empty() && tile_mco.is_none() {
        None
    } else {
        let mut arrays = main.mct_arrays.clone();
        for a in arrays_of(mct_parts)? {
            arrays.retain(|b| (b.0, b.1) != (a.0, a.1));
            arrays.push(a);
        }
        let mut stages = main.mcc_stages.clone();
        for st in stages_of(mcc_parts)? {
            stages.retain(|b| b.0 != st.0);
            stages.push(st);
        }
        let order = tile_mco.or_else(|| main.mco.clone()).ok_or_else(|| {
            Error::Corrupt("a tile's component transform segments with no MCO".into())
        })?;
        // A tile's MCO may state no stage where the main header's states some, or the reverse:
        // its components are level shifted or not by its own (J.2.1).
        Some(resolve_stages(&order, &stages, &arrays, &tables, count)?)
    };
    let tile_has_dco = tile_dco.is_some();
    let dco = tile_dco.or_else(|| main.dco.clone());
    if tile_has_dco
        && part2_mct
            .as_ref()
            .or(main.part2_mct.as_ref())
            .is_some_and(|s| !s.is_empty())
    {
        return corrupt("a DCO with Part 2's multiple component transform");
    }
    let headers = if !ppt.is_empty() {
        if packed_ppm.is_some() {
            return corrupt("both PPM and PPT");
        }
        ppt.sort_by_key(|(z, _)| *z);
        Some(ppt.into_iter().flat_map(|(_, b)| b).collect())
    } else {
        packed_ppm
    };
    Ok(TileParams {
        global,
        styles,
        quants,
        roi,
        poc: poc.unwrap_or_else(|| main.poc.clone()),
        headers,
        data,
        part2_mct,
        dco,
        vms: resolve_vms(&tile_vms, &main.vms, "a tile-part header")?,
        prec_quants,
        nlt: if tile_nlt.is_empty() {
            None
        } else {
            Some(resolve_nlt_over(
                &tile_nlt,
                &cs.header.components,
                &main.nlt,
            )?)
        },
    })
}
