// SPDX-License-Identifier: Apache-2.0
//! JP2 family boxes as JPIP carries them: metadata-bin 0 holds the file's top-level boxes, each
//! contiguous codestream box replaced by a placeholder box (T.808 A.3.6) naming the codestream.

use crate::{Error, Result};

const SIGNATURE: [u8; 12] = [0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0d, 0x0a, 0x87, 0x0a];

/// A box: its type, where its header begins and its contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxRef<'a> {
    pub kind: [u8; 4],
    pub header: &'a [u8],
    pub contents: &'a [u8],
}

/// The boxes laid one after another in `bytes`; at most `max` of them.
pub fn boxes(bytes: &[u8], max: usize) -> Result<Vec<BoxRef<'_>>> {
    let mut out = Vec::new();
    let mut at = 0_usize;
    while at < bytes.len() {
        if out.len() >= max {
            return Err(Error::Limit(format!("more than {max} boxes")));
        }
        let head = bytes
            .get(at..at + 8)
            .ok_or_else(|| Error::Protocol("a box header cut short".into()))?;
        let lbox = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let kind = [head[4], head[5], head[6], head[7]];
        let (hlen, len) = match lbox {
            0 => (8, (bytes.len() - at) as u64),
            1 => {
                let x = bytes
                    .get(at + 8..at + 16)
                    .ok_or_else(|| Error::Protocol("a box's XLBox cut short".into()))?;
                (16, u64::from_be_bytes(x.try_into().unwrap_or([0; 8])))
            }
            n => (8, n),
        };
        let end = usize::try_from(len)
            .ok()
            .and_then(|l| at.checked_add(l))
            .filter(|&e| e <= bytes.len() && e >= at + hlen)
            .ok_or_else(|| Error::Protocol("a box runs past its bytes".into()))?;
        out.push(BoxRef {
            kind,
            header: &bytes[at..at + hlen],
            contents: &bytes[at + hlen..end],
        });
        at = end;
    }
    Ok(out)
}

/// A placeholder box for codestream `csid`, standing for the codestream box `original`.
pub fn placeholder(original: &[u8], csid: u64) -> Vec<u8> {
    let mut c = Vec::new();
    // Flags: the codestream it stands for is served as data-bins (bit 2).
    c.extend_from_slice(&4_u32.to_be_bytes());
    c.extend_from_slice(&0_u64.to_be_bytes()); // OrigID: the original box is not served
    c.extend_from_slice(original); // OrigBH
    c.extend_from_slice(&0_u64.to_be_bytes()); // EquivID
    c.extend_from_slice(&[0; 8]); // EquivBH: none
    c.extend_from_slice(&csid.to_be_bytes()); // CSID
    let mut out = ((c.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(b"phld");
    out.extend_from_slice(&c);
    out
}

/// The codestream a placeholder box's contents stand for, where it stands for one.
pub fn placeholder_codestream(contents: &[u8]) -> Option<u64> {
    let flags = u32::from_be_bytes(contents.get(0..4)?.try_into().ok()?);
    if flags & 4 == 0 {
        return None;
    }
    let lbox = u32::from_be_bytes(contents.get(12..16)?.try_into().ok()?);
    let orig = if lbox == 1 { 16 } else { 8 };
    let equiv_at = 12 + orig + 8;
    let elbox = u32::from_be_bytes(contents.get(equiv_at..equiv_at + 4)?.try_into().ok()?);
    let equiv = if elbox == 1 { 16 } else { 8 };
    let at = equiv_at + equiv;
    Some(u64::from_be_bytes(
        contents.get(at..at + 8)?.try_into().ok()?,
    ))
}

/// A file's first codestream, and metadata-bin 0 where the file is of the JP2 family.
pub fn split_file(file: &[u8]) -> Result<(&[u8], Option<Vec<u8>>)> {
    if file.starts_with(&[0xff, 0x4f]) {
        return Ok((file, None));
    }
    if !file.starts_with(&SIGNATURE) {
        return Err(Error::Unsupported(
            "neither a codestream nor a JP2 family file".into(),
        ));
    }
    let mut codestream = None;
    let mut bin = Vec::new();
    let mut csid = 0;
    for b in boxes(file, 1 << 16)? {
        if &b.kind == b"jp2c" {
            codestream.get_or_insert(b.contents);
            bin.extend_from_slice(&placeholder(b.header, csid));
            csid += 1;
        } else {
            bin.extend_from_slice(b.header);
            bin.extend_from_slice(b.contents);
        }
    }
    let codestream =
        codestream.ok_or_else(|| Error::Unsupported("a file with no codestream box".into()))?;
    Ok((codestream, Some(bin)))
}

/// Whether a codestream's main header holds `marker`.
pub fn has_marker(codestream: &[u8], marker: u16) -> bool {
    let mut at = 2;
    while let Some(m) = codestream.get(at..at + 4) {
        let m16 = u16::from_be_bytes([m[0], m[1]]);
        if m16 == 0xff90 || m16 >> 8 != 0xff {
            return false;
        }
        if m16 == marker {
            return true;
        }
        if (0xff30..=0xff3f).contains(&m16) {
            at += 2;
        } else {
            at += 2 + usize::from(u16::from_be_bytes([m[2], m[3]]));
        }
    }
    false
}

/// A JP2 family file from metadata-bin 0 with codestream 0 put in its placeholder's place.
pub fn rebuild_file(metadata: &[u8], codestream: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(metadata.len() + codestream.len() + 16);
    let mut placed = false;
    for b in boxes(metadata, 1 << 16)? {
        if &b.kind == b"phld" && placeholder_codestream(b.contents) == Some(0) && !placed {
            let len = codestream.len() as u64 + 8;
            if len <= u64::from(u32::MAX) {
                out.extend_from_slice(&(len as u32).to_be_bytes());
                out.extend_from_slice(b"jp2c");
            } else {
                out.extend_from_slice(&1_u32.to_be_bytes());
                out.extend_from_slice(b"jp2c");
                out.extend_from_slice(&(len + 8).to_be_bytes());
            }
            out.extend_from_slice(codestream);
            placed = true;
        } else if &b.kind != b"phld" {
            out.extend_from_slice(b.header);
            out.extend_from_slice(b.contents);
        }
    }
    if !placed {
        return Err(Error::Protocol(
            "metadata-bin 0 holds no placeholder for codestream 0".into(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_names_its_codestream() {
        let p = placeholder(&[0, 0, 1, 0, b'j', b'p', b'2', b'c'], 3);
        let b = boxes(&p, 4).unwrap();
        assert_eq!(&b[0].kind, b"phld");
        assert_eq!(placeholder_codestream(b[0].contents), Some(3));
        assert!(boxes(&[0, 0, 0, 30, b'a', b'b', b'c', b'd'], 4).is_err());
    }
}
