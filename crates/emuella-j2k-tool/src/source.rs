// SPDX-License-Identifier: Apache-2.0
//! What a file is, its top-level boxes, and the codestream a command works on.

use std::borrow::Cow;

use emuella_j2k_engine::{self as engine, Jp2Info};

use crate::{Res, fail, usage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A bare codestream (Part 1 or HTJ2K).
    Codestream,
    Jp2,
    Jph,
    Jpx,
    Mj2,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Codestream => "codestream",
            Kind::Jp2 => "JP2",
            Kind::Jph => "JPH",
            Kind::Jpx => "JPX",
            Kind::Mj2 => "MJ2",
        }
    }
}

const SIGNATURE: &[u8] = &[0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];

/// A top-level box: its type, where its contents start and their length.
pub struct BoxEntry {
    pub kind: [u8; 4],
    pub offset: u64,
    pub len: u64,
}

pub fn type_name(kind: &[u8; 4]) -> String {
    kind.iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '?'
            }
        })
        .collect()
}

/// The top-level boxes of an ISO or JP2 family file, as far as they can be read.
pub fn boxes(bytes: &[u8]) -> Vec<BoxEntry> {
    let mut out = Vec::new();
    let mut at = 0_usize;
    while at + 8 <= bytes.len() {
        let len32 = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        let kind: [u8; 4] = bytes[at + 4..at + 8].try_into().expect("4 bytes");
        let (head, total) = match len32 {
            0 => (8, (bytes.len() - at) as u64),
            1 => {
                let Some(b) = bytes.get(at + 8..at + 16) else {
                    break;
                };
                (16, u64::from_be_bytes(b.try_into().expect("8 bytes")))
            }
            n => (8, u64::from(n)),
        };
        if total < head as u64 || at as u64 + total > bytes.len() as u64 {
            break;
        }
        out.push(BoxEntry {
            kind,
            offset: (at + head) as u64,
            len: total - head as u64,
        });
        at += total as usize;
    }
    out
}

pub fn brand(bytes: &[u8]) -> Option<[u8; 4]> {
    let b = boxes(bytes);
    let ftyp = b.iter().find(|b| &b.kind == b"ftyp")?;
    let at = ftyp.offset as usize;
    bytes
        .get(at..at + 4)
        .map(|s| s.try_into().expect("4 bytes"))
}

pub fn kind(bytes: &[u8]) -> Res<Kind> {
    if bytes.starts_with(&[0xff, 0x4f, 0xff, 0x51]) {
        return Ok(Kind::Codestream);
    }
    if engine::is_mj2(bytes) {
        return Ok(Kind::Mj2);
    }
    if bytes.starts_with(SIGNATURE) {
        return Ok(match brand(bytes).as_ref() {
            Some(b"jpx ") => Kind::Jpx,
            Some(b"jph ") => Kind::Jph,
            _ => Kind::Jp2,
        });
    }
    // An ISO base media file (QuickTime, MP4) holding a Motion JPEG 2000 track.
    if matches!(
        bytes.get(4..8),
        Some(b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free")
    ) && engine::mj2_frames(bytes).is_ok()
    {
        return Ok(Kind::Mj2);
    }
    fail("neither a codestream nor a JP2, JPH, JPX or MJ2 file")
}

/// The codestream a decode works on, and the header information that applies to it.
pub struct Selected<'a> {
    pub codestream: Cow<'a, [u8]>,
    pub info: Option<Jp2Info>,
    /// MJ2 only: the second field's codestream, where the frame holds two, and whether the
    /// first holds the frame's top line.
    pub second_field: Option<&'a [u8]>,
    pub top_first: bool,
}

/// Codestream `codestream` of a JPX file, or frame `frame` of an MJ2 file (of its first
/// Motion JPEG 2000 track, or of track `track`); the first where none is named.
pub fn select(
    bytes: &[u8],
    codestream: Option<usize>,
    frame: Option<usize>,
    track: Option<usize>,
) -> Res<Selected<'_>> {
    let kind = kind(bytes)?;
    if codestream.is_some() && kind != Kind::Jpx {
        return usage(format!(
            "--codestream is for JPX files; this is {}",
            kind.name()
        ));
    }
    if track.is_some() && kind != Kind::Mj2 {
        return usage(format!("--track is for MJ2 files; this is {}", kind.name()));
    }
    if frame.is_some() && kind != Kind::Mj2 {
        return usage(format!(
            "--frame is for MJ2 and JPX files; this is {}",
            kind.name()
        ));
    }
    match kind {
        Kind::Codestream | Kind::Jp2 | Kind::Jph => {
            let (cs, info) = engine::codestream_of(bytes)?;
            Ok(Selected {
                codestream: Cow::Borrowed(cs),
                info,
                second_field: None,
                top_first: true,
            })
        }
        Kind::Jpx => {
            let file = engine::jpx(bytes)?;
            let n = codestream.unwrap_or(0);
            let count = file.codestreams.len();
            let Some(cs) = file.codestreams.into_iter().nth(n) else {
                return usage(format!("codestream {n} asked; the file holds {count}"));
            };
            Ok(Selected {
                codestream: cs.bytes,
                info: Some(cs.info),
                second_field: None,
                top_first: true,
            })
        }
        Kind::Mj2 => {
            let movie = mj2_track(bytes, track)?;
            let n = frame.unwrap_or(0);
            let count = movie.frames.len();
            let Some(f) = movie.frames.get(n) else {
                return usage(format!("frame {n} asked; the file holds {count}"));
            };
            Ok(Selected {
                codestream: Cow::Borrowed(f.codestream),
                info: Some(movie.info.clone()),
                second_field: f.second_field,
                top_first: movie.top_stored_first(),
            })
        }
    }
}

/// The frames of an MJ2 file's track `track`, or of its first Motion JPEG 2000 track.
pub fn mj2_track(bytes: &[u8], track: Option<usize>) -> Res<engine::Mj2<'_>> {
    Ok(match track {
        Some(n) => {
            let count = engine::mj2_tracks(bytes)?.tracks.len();
            if n >= count {
                return usage(format!("track {n} asked; the file holds {count}"));
            }
            engine::mj2_track_frames(bytes, n)?
        }
        None => engine::mj2_frames(bytes)?,
    })
}

/// The codestream of a file given as an already coded input: a bare codestream, or a JP2 or
/// JPH file's; `None` where the bytes are neither.
pub fn coded(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.starts_with(&[0xff, 0x4f]) || bytes.starts_with(SIGNATURE) {
        if matches!(kind(bytes), Ok(Kind::Jpx | Kind::Mj2)) {
            return None;
        }
        return engine::codestream_of(bytes).ok().map(|(cs, _)| cs);
    }
    None
}
