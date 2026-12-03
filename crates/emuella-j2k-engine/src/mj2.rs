// SPDX-License-Identifier: Apache-2.0
//! Motion JPEG 2000 (ISO/IEC 15444-3) files, read: the movie's tracks (ISO/IEC 14496-12),
//! the frames of a track of JPEG 2000 samples (`mjp2`), one or two fields each, and the
//! samples of any other track (audio, say) as they are stored, for copying.
//!
//! Written by [`mj2_file`](crate::mj2_file) and [`mj2_movie`](crate::mj2_movie).

use crate::jp2::{Jp2Info, boxes, header_box, name, next_box};
use crate::{Error, Plane, Result};

/// One frame: its codestream (the first field's, where a frame holds two), and when it
/// begins and how long it lasts, in the track's timescale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mj2Frame<'a> {
    /// The codestream, or the one stored first where the frame is two fields.
    pub codestream: &'a [u8],
    /// The second field's codestream, where the frame is interlaced as two.
    pub second_field: Option<&'a [u8]>,
    /// Its decoding time: the durations of the frames before it.
    pub time: u64,
    pub duration: u32,
    /// When it is shown on the movie's timeline, in the track's timescale: its time, moved
    /// by its composition offset (`ctts`) and by the track's edit list (`elst`); `None` where
    /// the edit list leaves it out.
    pub presentation: Option<i64>,
}

/// The `fiel` box of a sample entry: how many fields a sample holds, and their order.
///
/// ISO/IEC 15444-3 gives `order` 0 (unknown), 1 (the field holding the frame's topmost line
/// is stored first, and is the earlier) and 6 (the field holding the topmost line is stored
/// second, the other the earlier). QuickTime's 9 (top stored first, bottom the earlier) and
/// 14 (bottom stored first, top the earlier) are read too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mj2Fields {
    /// 1 for progressive frames, 2 for interlaced ones.
    pub count: u8,
    pub order: u8,
}

impl Mj2Fields {
    /// Whether a sample's first codestream holds the frame's top line, so its rows are the
    /// frame's even ones.
    pub fn top_stored_first(&self) -> bool {
        !matches!(self.order, 6 | 14)
    }
}

/// A Motion JPEG 2000 file's video track.
#[derive(Debug, Clone, Default)]
pub struct Mj2<'a> {
    /// The track's place among the movie's tracks (see [`mj2_tracks`]), from 0.
    pub track: usize,
    /// The track's size, from its sample entry: the frame's, where the frame is two fields.
    pub width: u16,
    pub height: u16,
    /// Units of `time` and `duration` a second.
    pub timescale: u32,
    /// The sample entry's JP2 header (`jp2h`), for [`crate::apply_jp2`].
    pub info: Jp2Info,
    /// The sample entry's field coding box, where it has one.
    pub fields: Option<Mj2Fields>,
    pub frames: Vec<Mj2Frame<'a>>,
}

impl Mj2<'_> {
    /// Whether a two-field frame's first codestream holds the top line: from the `fiel` box,
    /// or, without one, taken to.
    pub fn top_stored_first(&self) -> bool {
        self.fields.is_none_or(|f| f.top_stored_first())
    }
}

/// What a track holds, by its handler.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mj2TrackKind {
    /// `vide`.
    Video,
    /// `soun`.
    Audio,
    /// Any other handler, or none.
    #[default]
    Other,
}

/// One entry of a track's edit list (`elst`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mj2Edit {
    /// Its length on the movie's timeline, in the movie's timescale.
    pub duration: u64,
    /// Where in the media it starts, in the track's timescale; -1 for an empty edit.
    pub media_time: i64,
    /// Its rate, 16.16 fixed point: 0x10000 plays at the media's speed.
    pub rate: i32,
}

/// One track of a movie: what its headers and first sample entry say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mj2Track {
    /// Its place among the movie's tracks, from 0.
    pub index: usize,
    /// The track header's identifier.
    pub id: u32,
    /// The handler type: `vide`, `soun`, ...; zeros where the track has no handler box.
    pub handler: [u8; 4],
    pub kind: Mj2TrackKind,
    /// The first sample entry's type, its codec: `mjp2`, `mp4a`, `twos`, `sowt`, `lpcm`, ...
    pub codec: [u8; 4],
    /// The media's units a second, and its length in them.
    pub timescale: u32,
    pub duration: u64,
    /// The media header's language, ISO 639-2/T, where it gives one.
    pub language: Option<String>,
    /// How many samples: frames, or for audio, packets (QuickTime's uncompressed sound
    /// counts sample frames).
    pub samples: u64,
    /// A visual sample entry's size.
    pub width: u16,
    pub height: u16,
    /// The `fiel` box of a visual sample entry, where it has one.
    pub fields: Option<Mj2Fields>,
    /// An audio sample entry's channels, bits a sample and samples a second.
    pub channels: u32,
    pub sample_bits: u32,
    pub sample_rate: f64,
    /// The track's edit list, empty where it has none.
    pub edits: Vec<Mj2Edit>,
    /// The movie's timescale, which the edits' durations are in.
    pub movie_timescale: u32,
}

/// A movie's tracks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mj2Movie {
    /// The movie header's units a second and length in them.
    pub timescale: u32,
    pub duration: u64,
    pub tracks: Vec<Mj2Track>,
}

/// One sample of a track as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mj2Sample<'a> {
    pub data: &'a [u8],
    /// Its decoding time and length, in the track's timescale.
    pub time: u64,
    pub duration: u64,
    /// Its composition offset (`ctts`).
    pub composition_offset: i64,
    /// When it is shown, as [`Mj2Frame::presentation`].
    pub presentation: Option<i64>,
    /// How many of the track's samples it is: 1, except for QuickTime's uncompressed sound,
    /// whose samples are each one sample frame and are read here a chunk at a time.
    pub units: u32,
}

/// A track's samples, with what is needed to copy the track into another file.
#[derive(Debug, Clone, PartialEq)]
pub struct Mj2Samples<'a> {
    pub track: Mj2Track,
    /// The sample description box's (`stsd`) contents: its version, flags, count and entries.
    pub description: &'a [u8],
    /// The sample size box's fixed size where samples are counted as sample frames
    /// (QuickTime's uncompressed sound): each of [`Mj2Sample`]'s `units` is this long in
    /// the table, though its bytes are the sample frame's.
    pub unit_size: Option<u32>,
    pub samples: Vec<Mj2Sample<'a>>,
}

fn corrupt<T>(what: &str) -> Result<T> {
    Err(Error::Corrupt(what.into()))
}

/// The child of `kind` among `parent`'s boxes.
fn child<'a>(parent: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>> {
    Ok(boxes(parent)?
        .into_iter()
        .find(|(k, _)| k == kind)
        .map(|(_, body)| body))
}

/// Big-endian fields at `at`, their absence an error naming `what`.
fn be16(b: &[u8], at: usize, what: &str) -> Result<u16> {
    match b.get(at..at + 2) {
        Some(v) => Ok(u16::from_be_bytes([v[0], v[1]])),
        None => corrupt(what),
    }
}

fn be32(b: &[u8], at: usize, what: &str) -> Result<u32> {
    match b.get(at..at + 4) {
        Some(v) => Ok(u32::from_be_bytes(v.try_into().expect("four bytes"))),
        None => corrupt(what),
    }
}

fn be64(b: &[u8], at: usize, what: &str) -> Result<u64> {
    match b.get(at..at + 8) {
        Some(v) => Ok(u64::from_be_bytes(v.try_into().expect("eight bytes"))),
        None => corrupt(what),
    }
}

/// A full box's table: its entry count, after version and flags, and each entry of `size`
/// bytes, the count bounded by what the box holds.
fn table<'a>(body: &'a [u8], size: usize, what: &str) -> Result<impl Iterator<Item = &'a [u8]>> {
    let count = be32(body, 4, what)? as usize;
    let entries = body.get(8..).unwrap_or(&[]);
    if entries.len() / size < count {
        return corrupt(what);
    }
    Ok(entries.chunks_exact(size).take(count))
}

/// Whether `input` is a Motion JPEG 2000 file: the JPEG 2000 signature box, then a file type
/// of brand `mjp2` or listing it.
pub fn is_mj2(input: &[u8]) -> bool {
    let Ok((kind, _, len)) = next_box(input) else {
        return false;
    };
    if &kind != b"jP  " {
        return false;
    }
    let Ok((kind, body, _)) = next_box(&input[len..]) else {
        return false;
    };
    &kind == b"ftyp"
        && body
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .any(|(i, c)| i != 1 && c == b"mjp2")
}

/// A track's boxes, found.
struct Trak<'a> {
    tkhd: Option<&'a [u8]>,
    edts: Option<&'a [u8]>,
    mdia: &'a [u8],
    stbl: &'a [u8],
    stsd: &'a [u8],
    /// The first sample entry: its type and contents.
    entry: Option<([u8; 4], &'a [u8])>,
}

/// The movie box, and its timescale and duration.
fn moov(input: &[u8]) -> Result<(&[u8], u32, u64)> {
    let top = boxes(input)?;
    let moov = top
        .iter()
        .find(|(k, _)| k == b"moov")
        .map(|(_, b)| *b)
        .ok_or_else(|| Error::Corrupt("the file holds no movie box".into()))?;
    let (timescale, duration) = match child(moov, b"mvhd")? {
        Some(m) if m.first() == Some(&1) => (
            be32(m, 20, "a movie header cut short")?,
            be64(m, 24, "a movie header cut short")?,
        ),
        Some(m) => (
            be32(m, 12, "a movie header cut short")?,
            u64::from(be32(m, 16, "a movie header cut short")?),
        ),
        None => (0, 0),
    };
    Ok((moov, timescale, duration))
}

/// The movie's tracks, each found as far as it has a sample table.
fn traks(moov: &[u8]) -> Result<Vec<Option<Trak<'_>>>> {
    let mut out = Vec::new();
    for (kind, trak) in boxes(moov)? {
        if &kind != b"trak" {
            continue;
        }
        out.push(find_trak(trak)?);
    }
    Ok(out)
}

fn find_trak(trak: &[u8]) -> Result<Option<Trak<'_>>> {
    let Some(mdia) = child(trak, b"mdia")? else {
        return Ok(None);
    };
    let Some(minf) = child(mdia, b"minf")? else {
        return Ok(None);
    };
    let Some(stbl) = child(minf, b"stbl")? else {
        return Ok(None);
    };
    let Some(stsd) = child(stbl, b"stsd")? else {
        return Ok(None);
    };
    let entry = boxes(stsd.get(8..).unwrap_or(&[]))?.into_iter().next();
    Ok(Some(Trak {
        tkhd: child(trak, b"tkhd")?,
        edts: child(trak, b"edts")?,
        mdia,
        stbl,
        stsd,
        entry,
    }))
}

/// The tracks of `input`, a Motion JPEG 2000 file or any ISO base media file (QuickTime,
/// MP4): each with its handler, codec, timing and, for video and audio, its format.
pub fn mj2_tracks(input: &[u8]) -> Result<Mj2Movie> {
    let (moov, timescale, duration) = moov(input)?;
    let mut tracks = Vec::new();
    for (index, t) in traks(moov)?.into_iter().enumerate() {
        tracks.push(match t {
            Some(t) => describe(&t, index, timescale)?,
            None => Mj2Track {
                index,
                movie_timescale: timescale,
                ..Mj2Track::default()
            },
        });
    }
    Ok(Mj2Movie {
        timescale,
        duration,
        tracks,
    })
}

/// What a track's headers and first sample entry say.
fn describe(t: &Trak<'_>, index: usize, movie_timescale: u32) -> Result<Mj2Track> {
    let mut out = Mj2Track {
        index,
        movie_timescale,
        ..Mj2Track::default()
    };
    if let Some(tkhd) = t.tkhd {
        out.id = be32(
            tkhd,
            if tkhd.first() == Some(&1) { 20 } else { 12 },
            "a track header cut short",
        )?;
    }
    if let Some(hdlr) = child(t.mdia, b"hdlr")? {
        out.handler = be32(hdlr, 8, "a handler box cut short")?.to_be_bytes();
    }
    let mdhd = child(t.mdia, b"mdhd")?.ok_or_else(|| Error::Corrupt("no media header".into()))?;
    let language = if mdhd.first() == Some(&1) {
        out.timescale = be32(mdhd, 20, "a media header cut short")?;
        out.duration = be64(mdhd, 24, "a media header cut short")?;
        mdhd.get(32..34)
    } else {
        out.timescale = be32(mdhd, 12, "a media header cut short")?;
        out.duration = be32(mdhd, 16, "a media header cut short")?.into();
        mdhd.get(20..22)
    };
    if let Some(&[a, b]) = language {
        // Three letters of five bits each, 0x60 apart from their ASCII.
        let v = u16::from_be_bytes([a, b]);
        let letters: Vec<u8> = [10, 5, 0]
            .iter()
            .map(|s| ((v >> s) & 31) as u8 + 0x60)
            .collect();
        if letters.iter().all(u8::is_ascii_lowercase) {
            out.language = Some(String::from_utf8_lossy(&letters).into_owned());
        }
    }
    if let Some((codec, entry)) = t.entry {
        out.codec = codec;
        out.kind = match &out.handler {
            b"vide" => Mj2TrackKind::Video,
            b"soun" => Mj2TrackKind::Audio,
            [0, 0, 0, 0] if &codec == b"mjp2" => Mj2TrackKind::Video,
            _ => Mj2TrackKind::Other,
        };
        match out.kind {
            Mj2TrackKind::Video => {
                out.width = be16(entry, 24, "a visual sample entry cut short")?;
                out.height = be16(entry, 26, "a visual sample entry cut short")?;
                out.fields = fiel(entry)?;
            }
            Mj2TrackKind::Audio => sound(&mut out, entry)?,
            Mj2TrackKind::Other => {}
        }
    }
    out.samples = sample_count(t.stbl)?;
    if let Some(edts) = t.edts
        && let Some(elst) = child(edts, b"elst")?
    {
        out.edits = edit_list(elst)?;
    }
    Ok(out)
}

/// A visual sample entry's `fiel` box, among its boxes after its 78 bytes of fields.
fn fiel(entry: &[u8]) -> Result<Option<Mj2Fields>> {
    // Boxes the entry holds that cannot be parsed are left: they do not bear on its frames.
    let Ok(inner) = boxes(entry.get(78..).unwrap_or(&[])) else {
        return Ok(None);
    };
    Ok(inner
        .into_iter()
        .find(|(k, _)| k == b"fiel")
        .and_then(|(_, b)| match b {
            [count, order, ..] => Some(Mj2Fields {
                count: *count,
                order: *order,
            }),
            _ => None,
        }))
}

/// An audio sample entry's format: ISO's, or QuickTime's sound descriptions of versions 1
/// and 2 (whose version is where ISO's reserved field is).
fn sound(out: &mut Mj2Track, entry: &[u8]) -> Result<()> {
    const WHAT: &str = "an audio sample entry cut short";
    let version = be16(entry, 8, WHAT)?;
    if version == 2 {
        out.sample_rate = f64::from_bits(be64(entry, 32, WHAT)?);
        out.channels = be32(entry, 40, WHAT)?;
        out.sample_bits = be32(entry, 48, WHAT)?;
    } else {
        out.channels = be16(entry, 16, WHAT)?.into();
        out.sample_bits = be16(entry, 18, WHAT)?.into();
        out.sample_rate = f64::from(be32(entry, 24, WHAT)?) / 65536.0;
    }
    Ok(())
}

/// The sample count a track's size box gives.
fn sample_count(stbl: &[u8]) -> Result<u64> {
    if let Some(stsz) = child(stbl, b"stsz")? {
        Ok(be32(stsz, 8, "a sample size box cut short")?.into())
    } else if let Some(stz2) = child(stbl, b"stz2")? {
        Ok(be32(stz2, 8, "a compact sample size box cut short")?.into())
    } else {
        Ok(0)
    }
}

fn edit_list(elst: &[u8]) -> Result<Vec<Mj2Edit>> {
    const WHAT: &str = "an edit list cut short";
    Ok(if elst.first() == Some(&1) {
        table(elst, 20, WHAT)?
            .map(|e| Mj2Edit {
                duration: u64::from_be_bytes(e[0..8].try_into().expect("eight")),
                media_time: i64::from_be_bytes(e[8..16].try_into().expect("eight")),
                rate: i32::from_be_bytes(e[16..20].try_into().expect("four")),
            })
            .collect()
    } else {
        table(elst, 12, WHAT)?
            .map(|e| Mj2Edit {
                duration: u32::from_be_bytes(e[0..4].try_into().expect("four")).into(),
                media_time: i32::from_be_bytes(e[4..8].try_into().expect("four")).into(),
                rate: i32::from_be_bytes(e[8..12].try_into().expect("four")),
            })
            .collect()
    })
}

/// Edits weighed when placing a sample on the movie's timeline: a list longer is followed
/// this far, so that a hostile one costs at most this much a sample.
const MAX_EDITS: usize = 1024;

/// When a sample of composition time `ct` is shown, by the edit list: the first edit that
/// plays it, at the media's rate; `None` where none does. Times are the track's.
fn present(ct: i64, edits: &[Mj2Edit], timescale: u32, movie_timescale: u32) -> Option<i64> {
    if edits.is_empty() {
        return Some(ct);
    }
    // Edit durations are the movie's; this many of the track's units each.
    let scale = |d: u64| -> i128 {
        if movie_timescale == 0 {
            0
        } else {
            i128::from(d) * i128::from(timescale) / i128::from(movie_timescale)
        }
    };
    let mut at: i128 = 0;
    let last = edits.len().min(MAX_EDITS);
    for (i, e) in edits.iter().take(MAX_EDITS).enumerate() {
        let length = scale(e.duration);
        if e.media_time >= 0 && e.rate != 0 {
            let start = i128::from(e.media_time);
            let ct = i128::from(ct);
            // A last edit of no duration runs to the media's end.
            let open = e.duration == 0 && i + 1 == last;
            if ct >= start && (open || ct < start + length) {
                return i64::try_from(at + ct - start).ok();
            }
        }
        at += length;
    }
    None
}

/// Uncompressed sound, whose samples are each a sample frame: read a chunk at a time.
const PCM: [&[u8; 4]; 11] = [
    b"twos", b"sowt", b"raw ", b"in24", b"in32", b"fl32", b"fl64", b"NONE", b"lpcm", b"ipcm",
    b"fpcm",
];

/// The bytes of a sample frame of QuickTime's uncompressed sound in a sound description of
/// version 0 or 1, whose sample size box gives 1 for each.
fn frame_bytes(entry: &[u8]) -> Option<u64> {
    match be16(entry, 8, "").ok()? {
        // Version 1's bytes a frame: the third of its four extra fields.
        1 => be32(entry, 36, "").ok().map(u64::from).filter(|&b| b > 0),
        0 => {
            let channels = u64::from(be16(entry, 16, "").ok()?);
            let bits = u64::from(be16(entry, 18, "").ok()?);
            Some(channels * bits.div_ceil(8)).filter(|&b| b > 0)
        }
        _ => None,
    }
}

/// The samples of track `index` of `input`, as stored: for copying it into another file
/// (with [`crate::mj2_movie`]), or for extracting it. Audio is not decoded.
pub fn mj2_track_samples(input: &[u8], index: usize) -> Result<Mj2Samples<'_>> {
    let (moov, movie_timescale, _) = moov(input)?;
    let t = traks(moov)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| Error::Request(format!("the movie has no track {index}")))?
        .ok_or_else(|| Error::Corrupt(format!("track {index} has no sample table")))?;
    let track = describe(&t, index, movie_timescale)?;
    let (samples, unit_size) = samples(input, &t, &track)?;
    Ok(Mj2Samples {
        track,
        description: t.stsd,
        unit_size,
        samples,
    })
}

/// A sample table's sizes: each one's, or one for all.
enum Sizes {
    Fixed(u32, usize),
    Each(Vec<u32>),
}

impl Sizes {
    fn len(&self) -> usize {
        match self {
            Sizes::Fixed(_, n) => *n,
            Sizes::Each(v) => v.len(),
        }
    }

    fn get(&self, i: usize) -> Option<u64> {
        match self {
            Sizes::Fixed(s, n) => (i < *n).then_some(u64::from(*s)),
            Sizes::Each(v) => v.get(i).map(|&s| u64::from(s)),
        }
    }
}

fn sizes(stbl: &[u8], input_len: usize) -> Result<Sizes> {
    if let Some(stsz) = child(stbl, b"stsz")? {
        const WHAT: &str = "a sample size box cut short";
        let fixed = be32(stsz, 4, WHAT)?;
        let count = be32(stsz, 8, WHAT)? as usize;
        if fixed != 0 {
            // Each sample is within the file, at least a byte: no more of them than bytes.
            return Ok(Sizes::Fixed(fixed, count.min(input_len)));
        }
        let entries = stsz.get(12..).unwrap_or(&[]);
        if entries.len() / 4 < count {
            return corrupt(WHAT);
        }
        return Ok(Sizes::Each(
            entries
                .as_chunks::<4>()
                .0
                .iter()
                .take(count)
                .map(|&c| u32::from_be_bytes(c))
                .collect(),
        ));
    }
    if let Some(stz2) = child(stbl, b"stz2")? {
        const WHAT: &str = "a compact sample size box cut short";
        let field = *stz2.get(7).ok_or_else(|| Error::Corrupt(WHAT.into()))?;
        let count = be32(stz2, 8, WHAT)? as usize;
        let entries = stz2.get(12..).unwrap_or(&[]);
        let v: Vec<u32> = match field {
            4 => {
                if entries.len() < count.div_ceil(2) {
                    return corrupt(WHAT);
                }
                (0..count)
                    .map(|i| u32::from((entries[i / 2] >> if i % 2 == 0 { 4 } else { 0 }) & 15))
                    .collect()
            }
            8 | 16 => {
                let size = usize::from(field / 8);
                if entries.len() / size < count {
                    return corrupt(WHAT);
                }
                entries
                    .chunks_exact(size)
                    .take(count)
                    .map(|c| c.iter().fold(0, |a, &b| a << 8 | u32::from(b)))
                    .collect()
            }
            _ => return corrupt("a compact sample size box of an unknown field size"),
        };
        return Ok(Sizes::Each(v));
    }
    corrupt("no sample sizes")
}

/// Run-length tables expanded to `n` values: stts's durations, ctts's offsets.
fn expand<T: Copy>(runs: impl Iterator<Item = (u32, T)>, n: usize, fill: T) -> Vec<T> {
    let mut out = Vec::with_capacity(n);
    for (count, v) in runs {
        let take = (count as usize).min(n - out.len());
        out.extend(std::iter::repeat_n(v, take));
        if out.len() == n {
            break;
        }
    }
    out.resize(n, fill);
    out
}

/// A track's samples: their bytes and times. Uncompressed sound of samples of one size is
/// read a chunk at a time, each chunk one sample of as many units as it holds, with the
/// sample size box's size.
fn samples<'a>(
    input: &'a [u8],
    t: &Trak<'_>,
    track: &Mj2Track,
) -> Result<(Vec<Mj2Sample<'a>>, Option<u32>)> {
    let stbl = t.stbl;
    let sizes = sizes(stbl, input.len())?;
    // (the table's size, the bytes of each unit)
    let unit = match (&sizes, t.entry) {
        (Sizes::Fixed(size, _), Some((codec, entry)))
            if track.kind == Mj2TrackKind::Audio && PCM.contains(&&codec) =>
        {
            let bytes = match *size {
                1 => frame_bytes(entry).unwrap_or(1),
                s => u64::from(s),
            };
            Some((*size, bytes))
        }
        _ => None,
    };
    // Chunk offsets.
    let offsets: Vec<u64> = if let Some(stco) = child(stbl, b"stco")? {
        table(stco, 4, "a chunk offset box cut short")?
            .map(|c| u64::from(u32::from_be_bytes(c.try_into().expect("four bytes"))))
            .collect()
    } else if let Some(co64) = child(stbl, b"co64")? {
        table(co64, 8, "a chunk offset box cut short")?
            .map(|c| u64::from_be_bytes(c.try_into().expect("eight bytes")))
            .collect()
    } else {
        return corrupt("no chunk offsets");
    };
    // Samples to chunks: (first chunk, from 1; samples in each).
    let stsc = child(stbl, b"stsc")?.ok_or_else(|| Error::Corrupt("no sample-to-chunk".into()))?;
    let runs: Vec<(u64, u64)> = table(stsc, 12, "a sample-to-chunk box cut short")?
        .map(|c| {
            (
                u64::from(u32::from_be_bytes(c[0..4].try_into().expect("four"))),
                u64::from(u32::from_be_bytes(c[4..8].try_into().expect("four"))),
            )
        })
        .collect();
    // Each sample's place, chunk by chunk, samples back to back within one: (offset, bytes,
    // units). The runs are walked once, in step with the chunks.
    let in_file = |at: u64, len: u64| -> Result<&'a [u8]> {
        usize::try_from(at)
            .ok()
            .zip(at.checked_add(len).and_then(|e| usize::try_from(e).ok()))
            .and_then(|(a, b)| input.get(a..b))
            .ok_or_else(|| Error::Corrupt("a sample past the file's end".into()))
    };
    let total = sizes.len();
    let mut places: Vec<(&'a [u8], u32)> = Vec::new();
    let mut sample = 0_usize;
    let mut run = 0_usize;
    for (chunk, &offset) in offsets.iter().enumerate() {
        if sample >= total {
            break;
        }
        let chunk = chunk as u64 + 1;
        while run + 1 < runs.len() && runs[run + 1].0 <= chunk {
            run += 1;
        }
        let per = match runs.get(run) {
            Some(&(first, per)) if first <= chunk => per,
            _ => 0,
        };
        let per = usize::try_from(per)
            .unwrap_or(usize::MAX)
            .min(total - sample);
        if let Some((_, bytes)) = unit {
            if per == 0 {
                continue;
            }
            let len = bytes
                .checked_mul(per as u64)
                .ok_or_else(|| Error::Corrupt("a chunk past the file's end".into()))?;
            places.push((in_file(offset, len)?, per as u32));
            sample += per;
            continue;
        }
        let mut at = offset;
        for _ in 0..per {
            let len = sizes.get(sample).expect("within the count");
            places.push((in_file(at, len)?, 1));
            at += len;
            sample += 1;
        }
    }
    if sample < total {
        return corrupt("fewer samples in the chunks than their sizes");
    }
    // Durations and composition offsets, a sample (or sample frame) each.
    let units = total;
    let durations = match child(stbl, b"stts")? {
        Some(stts) => expand(
            table(stts, 8, "a time-to-sample box cut short")?.map(|c| {
                (
                    u32::from_be_bytes(c[0..4].try_into().expect("four")),
                    u32::from_be_bytes(c[4..8].try_into().expect("four")),
                )
            }),
            units,
            0,
        ),
        None => vec![0; units],
    };
    let offsets: Option<Vec<i64>> = match child(stbl, b"ctts")? {
        // Version 0's offsets are unsigned in the standard; read as signed, as writers
        // that need negative ones write them in version 0 too.
        Some(ctts) => Some(expand(
            table(ctts, 8, "a composition offset box cut short")?.map(|c| {
                (
                    u32::from_be_bytes(c[0..4].try_into().expect("four")),
                    i64::from(i32::from_be_bytes(c[4..8].try_into().expect("four"))),
                )
            }),
            units,
            0,
        )),
        None => None,
    };
    let mut out = Vec::with_capacity(places.len());
    let (mut time, mut u) = (0_u64, 0_usize);
    for (data, n) in places {
        let n_us = n as usize;
        let duration: u64 = durations[u..u + n_us].iter().map(|&d| u64::from(d)).sum();
        let composition_offset = offsets.as_ref().map_or(0, |o| o[u]);
        let ct = i64::try_from(time)
            .unwrap_or(i64::MAX)
            .saturating_add(composition_offset);
        out.push(Mj2Sample {
            data,
            time,
            duration,
            composition_offset,
            presentation: present(ct, &track.edits, track.timescale, track.movie_timescale),
            units: n,
        });
        time = time.saturating_add(duration);
        u += n_us;
    }
    Ok((out, unit.map(|u| u.0)))
}

/// The frames of `input`'s first Motion JPEG 2000 video track: in a Motion JPEG 2000 file, or
/// in any ISO base media file (QuickTime, MP4) with a track of `mjp2` samples.
pub fn mj2_frames(input: &[u8]) -> Result<Mj2<'_>> {
    let (moov, _, _) = moov(input)?;
    let index = traks(moov)?
        .iter()
        .position(|t| {
            t.as_ref()
                .and_then(|t| t.entry)
                .is_some_and(|(k, _)| &k == b"mjp2")
        })
        .ok_or_else(|| Error::Corrupt("the file holds no Motion JPEG 2000 video track".into()))?;
    mj2_track_frames(input, index)
}

/// The frames of track `index` of `input` (see [`mj2_tracks`]), whose samples must be
/// JPEG 2000 (`mjp2`).
pub fn mj2_track_frames(input: &[u8], index: usize) -> Result<Mj2<'_>> {
    let s = mj2_track_samples(input, index)?;
    if &s.track.codec != b"mjp2" {
        return Err(Error::Request(format!(
            "track {index} is not of Motion JPEG 2000 frames"
        )));
    }
    let (moov, _, _) = moov(input)?;
    let t = traks(moov)?
        .into_iter()
        .nth(index)
        .flatten()
        .expect("found above");
    let entry = t.entry.expect("an mjp2 entry").1;
    let mut out = Mj2 {
        track: index,
        width: be16(entry, 24, "an mjp2 sample entry cut short")?,
        height: be16(entry, 26, "an mjp2 sample entry cut short")?,
        timescale: s.track.timescale,
        fields: s.track.fields,
        ..Mj2::default()
    };
    if let Some(jp2h) = child(entry.get(78..).unwrap_or(&[]), b"jp2h")? {
        for (inner, body) in boxes(jp2h)? {
            out.info.header_boxes.push(name(&inner));
            header_box(&mut out.info, &inner, body)?;
        }
    }
    for sample in s.samples {
        let (codestream, second_field) = fields(sample.data)?;
        out.frames.push(Mj2Frame {
            codestream,
            second_field,
            time: sample.time,
            duration: u32::try_from(sample.duration).unwrap_or(u32::MAX),
            presentation: sample.presentation,
        });
    }
    Ok(out)
}

/// A sample's codestreams: its `jp2c` boxes (two where the frame is two fields), or the
/// sample itself where it is a bare codestream.
fn fields(sample: &[u8]) -> Result<(&[u8], Option<&[u8]>)> {
    if sample.starts_with(&[0xff, 0x4f]) {
        return Ok((sample, None));
    }
    let mut streams = boxes(sample)?
        .into_iter()
        .filter(|(k, _)| k == b"jp2c")
        .map(|(_, b)| b);
    let first = streams
        .next()
        .ok_or_else(|| Error::Corrupt("a sample holding no codestream".into()))?;
    Ok((first, streams.next()))
}

/// One interlaced frame of two decoded fields: `first`, the field stored first, and
/// `second`, their rows woven, the top field's the frame's even rows. `top_first` says
/// whether `first` is the top field ([`Mj2::top_stored_first`]).
///
/// Each component's planes must be as wide, and the top field's as tall as the bottom's or
/// a row taller. The frame's planes take the top field's other properties.
pub fn weave_fields(first: Vec<Plane>, second: Vec<Plane>, top_first: bool) -> Result<Vec<Plane>> {
    if first.len() != second.len() {
        return Err(Error::Request("fields of different components".into()));
    }
    let (top, bottom) = if top_first {
        (first, second)
    } else {
        (second, first)
    };
    let mut out = Vec::with_capacity(top.len());
    for (t, b) in top.into_iter().zip(bottom) {
        if t.width != b.width
            || !(t.height == b.height || t.height == b.height + 1)
            || t.precision != b.precision
            || t.signed != b.signed
        {
            return Err(Error::Request(
                "fields of different sizes or samples".into(),
            ));
        }
        let w = t.width as usize;
        let mut data = Vec::with_capacity(t.data.len() + b.data.len());
        let rows = t.data.chunks_exact(w.max(1));
        let mut other = b.data.chunks_exact(w.max(1));
        if w > 0 {
            for r in rows {
                data.extend_from_slice(r);
                match other.next() {
                    Some(r) => data.extend_from_slice(r),
                    None => break,
                }
            }
        }
        out.push(Plane {
            height: t.height + b.height,
            data,
            ..t
        });
    }
    Ok(out)
}
