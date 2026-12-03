// SPDX-License-Identifier: Apache-2.0
//! JP2 (ISO/IEC 15444-1 Annex I) and JPH (ISO/IEC 15444-15) files: the codestream box and what
//! the header box says about colour.

use crate::{Error, Plane, Result};

/// What a JP2 or JPH file's header box holds that bears on how its components are shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Jp2Info {
    /// The boxes inside the header box, by type: `ihdr`, `colr`, `pclr`, `cmap`, `cdef`, ...
    pub header_boxes: Vec<&'static str>,
    /// The first `colr` box's enumerated colour space, where it names one.
    pub color_space: Option<u32>,
    /// Whether a `colr` box carries an ICC profile.
    pub icc: bool,
    /// The ICC profile the first `colr` box carries (method 2, restricted, or 3, any), as
    /// stored; [`crate::icc::IccProfile::parse`] reads it, [`crate::icc::apply_icc`] applies it.
    pub icc_profile: Option<Vec<u8>>,
    /// The `cdef` box's channels: (channel, type, association).
    pub channel_definitions: Vec<(u16, u16, u16)>,
    /// The `pclr` box's palette.
    pub palette: Option<Palette>,
    /// The `cmap` box's channels: (component, 0 as it is or 1 through the palette, palette
    /// column).
    pub component_mapping: Vec<(u16, u8, u8)>,
}

/// A palette (`pclr`): each column's bits and sign, and its entries column by column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Palette {
    /// Each column's bits a value and whether signed.
    pub columns: Vec<(u8, bool)>,
    /// Each column's entries.
    pub entries: Vec<Vec<i32>>,
}

const SIGNATURE: &[u8] = &[0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];

pub(crate) fn name(kind: &[u8]) -> &'static str {
    match kind {
        b"ihdr" => "ihdr",
        b"bpcc" => "bpcc",
        b"colr" => "colr",
        b"pclr" => "pclr",
        b"cmap" => "cmap",
        b"cdef" => "cdef",
        b"res " => "res ",
        _ => "other",
    }
}

/// The first box of `bytes`: its type, its payload and its whole length.
pub(crate) fn next_box(bytes: &[u8]) -> Result<([u8; 4], &[u8], usize)> {
    if bytes.len() < 8 {
        return Err(Error::Truncated("a box header is cut short".into()));
    }
    let len32 = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
    let kind = [bytes[4], bytes[5], bytes[6], bytes[7]];
    let (head, len) = match len32 {
        0 => (8, bytes.len() as u64),
        1 => {
            if bytes.len() < 16 {
                return Err(Error::Truncated(
                    "an extended box length is cut short".into(),
                ));
            }
            let mut l = [0; 8];
            l.copy_from_slice(&bytes[8..16]);
            (16, u64::from_be_bytes(l))
        }
        n => (8, n),
    };
    if len < head as u64 {
        return Err(Error::Corrupt("a box is shorter than its header".into()));
    }
    let len = usize::try_from(len).unwrap_or(usize::MAX);
    if len > bytes.len() {
        return Err(Error::Truncated(format!(
            "box {} runs past the file",
            String::from_utf8_lossy(&kind)
        )));
    }
    Ok((kind, &bytes[head..len], len))
}

/// Boxes as (type, payload).
pub(crate) fn boxes(mut bytes: &[u8]) -> Result<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let (kind, payload, len) = next_box(bytes)?;
        out.push((kind, payload));
        bytes = &bytes[len..];
    }
    Ok(out)
}

/// One box of a header's: `jp2h`'s children, or the same found outside it, which OpenJPEG
/// reads too.
pub(crate) fn header_box(info: &mut Jp2Info, inner: &[u8; 4], body: &[u8]) -> Result<()> {
    match inner {
        b"colr" if info.color_space.is_none() && !info.icc => {
            if body.first() == Some(&1) && body.len() >= 7 {
                info.color_space = Some(u32::from_be_bytes([body[3], body[4], body[5], body[6]]));
            } else if matches!(body.first(), Some(2 | 3)) {
                info.icc = true;
                info.icc_profile = body.get(3..).map(<[u8]>::to_vec);
            }
        }
        b"pclr" if info.palette.is_none() => {
            info.palette = Some(palette(body)?);
        }
        b"cmap" if info.component_mapping.is_empty() => {
            if !body.len().is_multiple_of(4) {
                return Err(Error::Corrupt("cmap is cut short".into()));
            }
            info.component_mapping = body
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| (u16::from_be_bytes([c[0], c[1]]), c[2], c[3]))
                .collect();
        }
        b"cdef" if body.len() >= 2 => {
            let n = usize::from(u16::from_be_bytes([body[0], body[1]]));
            for k in 0..n {
                let at = 2 + 6 * k;
                let Some(c) = body.get(at..at + 6) else {
                    return Err(Error::Corrupt("cdef is cut short".into()));
                };
                info.channel_definitions.push((
                    u16::from_be_bytes([c[0], c[1]]),
                    u16::from_be_bytes([c[2], c[3]]),
                    u16::from_be_bytes([c[4], c[5]]),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// The codestream of `input`, a bare codestream or a JP2 or JPH file, with the file's header
/// information where it is one.
pub fn codestream_of(input: &[u8]) -> Result<(&[u8], Option<Jp2Info>)> {
    if input.starts_with(&[0xff, 0x4f]) {
        return Ok((input, None));
    }
    if !input.starts_with(SIGNATURE) {
        return Err(Error::Corrupt(
            "neither a codestream (SOC) nor a JP2 or JPH file (its signature box)".into(),
        ));
    }
    let mut info = Jp2Info::default();
    let mut codestream = None;
    // Boxes past the codestream's are not needed: one cut short there is passed over.
    let mut all = Vec::new();
    let mut rest = input;
    while !rest.is_empty() {
        match next_box(rest) {
            Ok((kind, payload, len)) => {
                all.push((kind, payload));
                rest = &rest[len..];
            }
            Err(_) if all.iter().any(|(k, _)| k == b"jp2c") => break,
            Err(e) => return Err(e),
        }
    }
    for (kind, payload) in all {
        match &kind {
            b"jp2h" => {
                for (inner, body) in boxes(payload)? {
                    info.header_boxes.push(name(&inner));
                    header_box(&mut info, &inner, body)?;
                }
            }
            b"pclr" | b"cmap" | b"cdef" if codestream.is_none() => {
                header_box(&mut info, &kind, payload)?;
            }
            b"jp2c" if codestream.is_none() => codestream = Some(payload),
            _ => {}
        }
    }
    let codestream =
        codestream.ok_or_else(|| Error::Corrupt("the file holds no codestream box".into()))?;
    Ok((codestream, Some(info)))
}

fn palette(body: &[u8]) -> Result<Palette> {
    let short = || Error::Corrupt("pclr is cut short".into());
    let head = body.get(..3).ok_or_else(short)?;
    let entries = usize::from(u16::from_be_bytes([head[0], head[1]]));
    let n = usize::from(head[2]);
    if entries == 0 || entries > 1024 || n == 0 {
        return Err(Error::Corrupt(format!(
            "a palette of {entries} entries and {n} columns"
        )));
    }
    let columns: Vec<(u8, bool)> = body
        .get(3..3 + n)
        .ok_or_else(short)?
        .iter()
        .map(|&b| ((b & 0x7f) + 1, b & 0x80 != 0))
        .collect();
    if columns.iter().any(|c| c.0 > 32) {
        return Err(Error::Unsupported("palette values past 32 bits".into()));
    }
    let mut at = 3 + n;
    let mut values = vec![Vec::with_capacity(entries); n];
    for _ in 0..entries {
        for (column, &(bits, _)) in values.iter_mut().zip(&columns) {
            let size = usize::from(bits).div_ceil(8);
            let raw = body.get(at..at + size).ok_or_else(short)?;
            at += size;
            // The bytes as stored, as OpenJPEG takes them: neither held to the column's bits
            // nor sign-extended.
            let v = raw.iter().fold(0_u32, |a, &b| (a << 8) | u32::from(b)) as i32;
            column.push(v);
        }
    }
    Ok(Palette {
        columns,
        entries: values,
    })
}

/// The channels a JP2 or JPH file's header describes, from its codestream's decoded `planes`:
/// palette indices through the palette where `cmap` says so, then each colour channel moved
/// to the place its `cdef` association gives it, as OpenJPEG presents them. A palette with no
/// component mapping is passed over, as OpenJPEG does.
pub fn apply_jp2(planes: Vec<Plane>, info: &Jp2Info) -> Result<Vec<Plane>> {
    let mut planes = match &info.palette {
        Some(palette) if !info.component_mapping.is_empty() => {
            let mut mapping = info.component_mapping.clone();
            // The checks OpenJPEG makes: each mapping names a decoded component and a column,
            // directly only as column 0, through the palette no column twice, and every column
            // a mapping through the palette would hold is held.
            let columns = palette.columns.len();
            let mut taken = vec![false; columns];
            for &(cmp, kind, column) in &mapping {
                let column = usize::from(column);
                let bad = if !planes.iter().any(|p| p.component == usize::from(cmp)) {
                    Some(format!("component {cmp}, which is not decoded"))
                } else if kind > 1 {
                    Some(format!("mapping type {kind}"))
                } else if column >= columns {
                    Some(format!("palette column {column} of {columns}"))
                } else if kind == 1 && taken[column] {
                    Some(format!("palette column {column} twice"))
                } else if kind == 0 && column != 0 {
                    Some(format!("direct use with palette column {column}"))
                } else {
                    None
                };
                if let Some(bad) = bad {
                    return Err(Error::Corrupt(format!("cmap names {bad}")));
                }
                taken[column] = true;
            }
            if let Some(c) =
                (0..columns.min(mapping.len())).find(|&c| !taken[c] && mapping[c].1 != 0)
            {
                return Err(Error::Corrupt(format!(
                    "cmap leaves palette column {c} unused"
                )));
            }
            // A single component whose mapping leaves a palette column unused is taken through
            // each column in turn, as OpenJPEG corrects such files.
            let used = |c: usize| mapping.iter().any(|m| m.1 == 1 && usize::from(m.2) == c);
            if planes.len() == 1
                && mapping.len() == palette.columns.len()
                && (0..mapping.len()).any(|c| !used(c))
            {
                for (i, m) in mapping.iter_mut().enumerate() {
                    (m.1, m.2) = (1, i as u8);
                }
            }
            let mut out = Vec::with_capacity(mapping.len());
            for &(cmp, kind, column) in &mapping {
                let source = planes
                    .iter()
                    .find(|p| p.component == usize::from(cmp))
                    .ok_or_else(|| {
                        Error::Corrupt(format!("cmap names component {cmp}, which is not decoded"))
                    })?;
                let mut plane = source.clone();
                match kind {
                    0 => {}
                    1 => {
                        let column = usize::from(column);
                        let (bits, signed) = *palette.columns.get(column).ok_or_else(|| {
                            Error::Corrupt(format!("cmap names palette column {column}"))
                        })?;
                        let values = &palette.entries[column];
                        let top = values.len() as i32 - 1;
                        for v in &mut plane.data {
                            *v = values[(*v).clamp(0, top) as usize];
                        }
                        plane.precision = u32::from(bits);
                        plane.signed = signed;
                    }
                    _ => return Err(Error::Corrupt(format!("cmap mapping type {kind}"))),
                }
                out.push(plane);
            }
            out
        }
        _ => planes,
    };
    let mut defs = info.channel_definitions.clone();
    // The checks OpenJPEG makes: each definition names a channel there is and an association
    // with one, and every channel is defined.
    if !defs.is_empty() {
        let n = planes.len();
        if let Some(d) = defs
            .iter()
            .find(|d| usize::from(d.0) >= n || (d.2 > 0 && d.2 != 65535 && usize::from(d.2) > n))
        {
            return Err(Error::Corrupt(format!(
                "cdef defines channel {} associated with {} of {n} channels",
                d.0, d.2
            )));
        }
        if let Some(c) = (0..n).find(|&c| !defs.iter().any(|d| usize::from(d.0) == c)) {
            return Err(Error::Corrupt(format!("cdef leaves channel {c} undefined")));
        }
    }
    for i in 0..defs.len() {
        let (cn, typ, asoc) = defs[i];
        let (cn, n) = (usize::from(cn), planes.len());
        if cn >= n || asoc == 0 || asoc == 65535 {
            continue;
        }
        let acn = usize::from(asoc - 1);
        if acn >= n || cn == acn || typ != 0 {
            continue;
        }
        planes.swap(cn, acn);
        // Later definitions name the channels where they now lie.
        for d in &mut defs[i + 1..] {
            if usize::from(d.0) == cn {
                d.0 = acn as u16;
            } else if usize::from(d.0) == acn {
                d.0 = cn as u16;
            }
        }
    }
    Ok(planes)
}
