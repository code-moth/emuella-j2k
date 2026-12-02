// SPDX-License-Identifier: Apache-2.0
//! Motion JPEG 2000 files, written: video tracks of JPEG 2000 frames (one codestream a
//! frame, or two fields), and tracks copied as stored from other ISO base media files
//! (audio, say), their chunks interleaved by time.

use std::borrow::Cow;

use crate::mj2::{Mj2Edit, Mj2Samples, Mj2TrackKind};
use crate::{Error, Result};

/// How [`mj2_file`] times its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mj2Params {
    /// Units a second.
    pub timescale: u32,
    /// Each frame's length, in those units: 25 frames a second at a timescale of 25 is 1.
    pub frame_duration: u32,
}

impl Default for Mj2Params {
    fn default() -> Self {
        Self {
            timescale: 25,
            frame_duration: 1,
        }
    }
}

/// A video track for [`mj2_movie`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mj2VideoTrack<'a> {
    /// Each frame's codestreams: one, or two fields, the one to store first and the other.
    /// Every frame must be of one, or every frame of two; the first fields all of one size
    /// and components, and the second fields too.
    pub frames: Vec<(&'a [u8], Option<&'a [u8]>)>,
    pub params: Mj2Params,
    /// For frames of two fields: whether the field stored first holds the frame's top line
    /// (and is the earlier), the `fiel` box's order 1, or the other (order 6).
    pub top_first: bool,
}

impl<'a> Mj2VideoTrack<'a> {
    /// A track of `frames`, one codestream each.
    pub fn progressive(frames: &[&'a [u8]], params: Mj2Params) -> Self {
        Self {
            frames: frames.iter().map(|&c| (c, None)).collect(),
            params,
            top_first: true,
        }
    }

    /// A track of interlaced frames, each two fields as stored, the top field's first where
    /// `top_first`.
    pub fn interlaced(fields: &[(&'a [u8], &'a [u8])], params: Mj2Params, top_first: bool) -> Self {
        Self {
            frames: fields.iter().map(|&(a, b)| (a, Some(b))).collect(),
            params,
            top_first,
        }
    }
}

/// A box: its length, its type, its contents.
fn put(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    put(&mut out, kind, body);
    out
}

/// A full box: `version` and `flags`, then `body`.
fn full_v(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (flags | u32::from(version) << 24).to_be_bytes().to_vec();
    b.extend_from_slice(body);
    boxed(kind, &b)
}

fn full(kind: &[u8; 4], flags: u32, body: &[u8]) -> Vec<u8> {
    full_v(kind, 0, flags, body)
}

fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

/// The unit matrix of a movie or track header.
const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

/// How long a chunk runs, at most, unless one sample is longer: a second.
const CHUNK_SECONDS: u64 = 1;

/// A Motion JPEG 2000 file of `codestreams`, one a frame, all of one size and the same
/// components, each in a `jp2c` box: one video track, every frame `frame_duration` long.
pub fn mj2_file(codestreams: &[&[u8]], params: &Mj2Params) -> Result<Vec<u8>> {
    mj2_movie(&[Mj2VideoTrack::progressive(codestreams, *params)], &[])
}

/// A track as written: its headers' values and its samples.
struct Out<'a> {
    handler: [u8; 4],
    kind: Mj2TrackKind,
    /// The sample description box's contents.
    description: Vec<u8>,
    timescale: u32,
    language: u16,
    width: u32,
    height: u32,
    edits: Vec<Mj2Edit>,
    /// The edits' timescale.
    edit_timescale: u32,
    /// Each sample's bytes, length and composition offset.
    samples: Vec<(Cow<'a, [u8]>, u64, i64)>,
    /// For uncompressed sound counted in sample frames: the sample size box's size, the bytes
    /// of a sample frame and its duration. `samples` then holds runs of them.
    unit: Option<(u32, u64, u64)>,
}

/// One chunk: its track, its start in the track's units, its samples (a range of the
/// track's, or for sample frames, their count and bytes).
struct Chunk<'a> {
    track: usize,
    start: u64,
    count: u32,
    sizes: Vec<u32>,
    bytes: Vec<&'a [u8]>,
}

/// A Motion JPEG 2000 file of several tracks: `video`, of JPEG 2000 frames, then `copies`,
/// tracks read from other ISO base media files with [`crate::mj2_track_samples`] (audio, for
/// one), written with their sample descriptions, timing and edit lists as they were. Each
/// track's samples are in chunks of up to a second, interleaved by time.
///
/// The movie's timescale is the first video track's, or else the first copy's; or, where a
/// copy has an edit list and its movie's timescale is finer, that.
pub fn mj2_movie(video: &[Mj2VideoTrack<'_>], copies: &[Mj2Samples<'_>]) -> Result<Vec<u8>> {
    movie(video, copies, u64::from(u32::MAX))
}

/// [`mj2_movie`], chunk offsets past `wide` written in 64 bits (`co64`).
fn movie(video: &[Mj2VideoTrack<'_>], copies: &[Mj2Samples<'_>], wide: u64) -> Result<Vec<u8>> {
    if video.is_empty() && copies.is_empty() {
        return Err(Error::Request("a movie of no tracks".into()));
    }
    let mut tracks: Vec<Out<'_>> = Vec::new();
    for v in video {
        tracks.push(video_track(v)?);
    }
    for c in copies {
        tracks.push(copy_track(c)?);
    }
    // The first video track's timescale, or the first copy's; or the copies' movies', where
    // finer, so that their edit lists keep their times.
    let movie_timescale = copies
        .iter()
        .filter(|c| !c.track.edits.is_empty())
        .map(|c| c.track.movie_timescale)
        .fold(tracks[0].timescale, u32::max);
    // Chunks, by time.
    let mut chunks: Vec<Chunk<'_>> = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        chunk_track(i, t, &mut chunks)?;
    }
    chunks.sort_by(|a, b| {
        let (ta, tb) = (&tracks[a.track], &tracks[b.track]);
        (u128::from(a.start) * u128::from(tb.timescale))
            .cmp(&(u128::from(b.start) * u128::from(ta.timescale)))
            .then(a.track.cmp(&b.track))
    });
    // The head, then the media data.
    let mut out = boxed(b"jP  ", &[13, 10, 0x87, 10]);
    out.extend(boxed(
        b"ftyp",
        &[&b"mjp2"[..], &[0, 0, 0, 0], b"mjp2"].concat(),
    ));
    let data_len: u64 = chunks
        .iter()
        .flat_map(|c| &c.bytes)
        .map(|b| b.len() as u64)
        .sum();
    let large = data_len + 8 > u64::from(u32::MAX);
    if large {
        out.extend_from_slice(&1_u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&(data_len + 16).to_be_bytes());
    } else {
        out.extend_from_slice(&((data_len + 8) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
    }
    out.reserve(usize::try_from(data_len).unwrap_or(0));
    // Each track's chunks: (offset, samples, their sizes).
    let mut placed: Vec<Vec<(u64, u32)>> = vec![Vec::new(); tracks.len()];
    let mut sizes: Vec<Vec<u32>> = vec![Vec::new(); tracks.len()];
    for c in &chunks {
        placed[c.track].push((out.len() as u64, c.count));
        sizes[c.track].extend_from_slice(&c.sizes);
        for b in &c.bytes {
            out.extend_from_slice(b);
        }
    }
    // The movie.
    let mut traks = Vec::new();
    let mut movie_duration = 0_u64;
    for (i, t) in tracks.iter().enumerate() {
        let (trak, duration) = trak(
            i as u32 + 1,
            t,
            &placed[i],
            &sizes[i],
            movie_timescale,
            wide,
        )?;
        movie_duration = movie_duration.max(duration);
        traks.extend(trak);
    }
    let next_id = tracks.len() as u32 + 1;
    let mvhd = match u32::try_from(movie_duration) {
        Ok(d) => full(
            b"mvhd",
            0,
            &[
                u32s(&[0, 0, movie_timescale, d, 0x0001_0000]),
                vec![1, 0, 0, 0],
                u32s(&[0, 0]),
                u32s(&MATRIX),
                u32s(&[0; 6]),
                u32s(&[next_id]),
            ]
            .concat(),
        ),
        Err(_) => full_v(
            b"mvhd",
            1,
            0,
            &[
                vec![0; 16],
                u32s(&[movie_timescale]),
                movie_duration.to_be_bytes().to_vec(),
                u32s(&[0x0001_0000]),
                vec![1, 0, 0, 0],
                u32s(&[0, 0]),
                u32s(&MATRIX),
                u32s(&[0; 6]),
                u32s(&[next_id]),
            ]
            .concat(),
        ),
    };
    out.extend(boxed(b"moov", &[mvhd, traks].concat()));
    Ok(out)
}

/// A video track's sample description and samples.
fn video_track<'a>(v: &Mj2VideoTrack<'a>) -> Result<Out<'a>> {
    let p = v.params;
    if p.timescale == 0 || p.frame_duration == 0 {
        return Err(Error::Request("a timescale or frame length of 0".into()));
    }
    let Some(&(first, second)) = v.frames.first() else {
        return Err(Error::Request(
            "a Motion JPEG 2000 track of no frames".into(),
        ));
    };
    let header = crate::parse(first)?.header;
    let shape = |h: &crate::Header| (h.x1 - h.x0, h.y1 - h.y0, h.components.clone());
    let second_shape = second
        .map(|s| crate::parse(s).map(|c| shape(&c.header)))
        .transpose()?;
    for &(a, b) in &v.frames[1..] {
        if shape(&crate::parse(a)?.header) != shape(&header) {
            return Err(Error::Request(
                "frames of different sizes or components".into(),
            ));
        }
        match (b, &second_shape) {
            (None, None) => {}
            (Some(b), Some(s)) => {
                if shape(&crate::parse(b)?.header) != *s {
                    return Err(Error::Request(
                        "second fields of different sizes or components".into(),
                    ));
                }
            }
            _ => {
                return Err(Error::Request(
                    "frames of one field and of two in one track".into(),
                ));
            }
        }
    }
    let (w, h) = (header.x1 - header.x0, header.y1 - header.y0);
    // A frame of two fields is as tall as both; the top field as tall as the bottom or a
    // row taller.
    let frame_height = match &second_shape {
        None => h,
        Some((sw, sh, sc)) => {
            let (top, bottom) = if v.top_first { (h, *sh) } else { (*sh, h) };
            if *sw != w || *sc != header.components || !(top == bottom || top == bottom + 1) {
                return Err(Error::Request(
                    "fields of different widths or components, or heights more than a row apart"
                        .into(),
                ));
            }
            h + sh
        }
    };
    let (Ok(w16), Ok(h16)) = (u16::try_from(w), u16::try_from(frame_height)) else {
        return Err(Error::Request("a frame wider or taller than 65,535".into()));
    };
    let n = header.components.len();
    // The JP2 header, of the codestreams (fields, where frames are two): ihdr, bpcc where
    // components differ, colr.
    let bits = |c: &crate::Component| (c.precision as u8 - 1) | if c.signed { 0x80 } else { 0 };
    let same = header
        .components
        .windows(2)
        .all(|p| bits(&p[0]) == bits(&p[1]));
    let mut ihdr = u32s(&[h, w]);
    ihdr.extend_from_slice(&(n as u16).to_be_bytes());
    ihdr.extend_from_slice(&[
        if same {
            bits(&header.components[0])
        } else {
            255
        },
        7,
        0,
        0,
    ]);
    let mut jp2h = boxed(b"ihdr", &ihdr);
    if !same {
        jp2h.extend(boxed(
            b"bpcc",
            &header.components.iter().map(bits).collect::<Vec<u8>>(),
        ));
    }
    let space: u32 = if n >= 3 { 16 } else { 17 };
    jp2h.extend(boxed(
        b"colr",
        &[&[1, 0, 0][..], &space.to_be_bytes()].concat(),
    ));
    let mut entry = vec![0_u8; 6];
    entry.extend_from_slice(&1_u16.to_be_bytes());
    entry.extend_from_slice(&[0; 16]);
    entry.extend_from_slice(&w16.to_be_bytes());
    entry.extend_from_slice(&h16.to_be_bytes());
    entry.extend(u32s(&[0x0048_0000, 0x0048_0000, 0]));
    entry.extend_from_slice(&1_u16.to_be_bytes());
    entry.extend_from_slice(&[0; 32]);
    entry.extend_from_slice(&24_u16.to_be_bytes());
    entry.extend_from_slice(&0xffff_u16.to_be_bytes());
    entry.extend(boxed(b"jp2h", &jp2h));
    if second_shape.is_some() {
        // Two fields, in temporal order: the top field's stored first (1) or second (6).
        entry.extend(boxed(b"fiel", &[2, if v.top_first { 1 } else { 6 }]));
    }
    let samples = v
        .frames
        .iter()
        .map(|&(a, b)| {
            let mut s = boxed(b"jp2c", a);
            if let Some(b) = b {
                s.extend(boxed(b"jp2c", b));
            }
            (Cow::Owned(s), u64::from(p.frame_duration), 0)
        })
        .collect();
    Ok(Out {
        handler: *b"vide",
        kind: Mj2TrackKind::Video,
        description: [u32s(&[0, 1]), boxed(b"mjp2", &entry)].concat(),
        timescale: p.timescale,
        language: 0x55c4,
        width: w,
        height: frame_height,
        edits: Vec::new(),
        edit_timescale: p.timescale,
        samples,
        unit: None,
    })
}

/// A copied track's description and samples, as they were.
fn copy_track<'a>(c: &Mj2Samples<'a>) -> Result<Out<'a>> {
    let t = &c.track;
    if t.timescale == 0 {
        return Err(Error::Request("a copied track of timescale 0".into()));
    }
    let language = t.language.as_deref().map_or(0x55c4, |l| {
        l.bytes()
            .take(3)
            .fold(0_u16, |a, b| a << 5 | (u16::from(b) - 0x60) & 31)
    });
    let unit = match c.unit_size {
        None => None,
        Some(size) => {
            // Runs of sample frames: each frame's bytes and length must be alike.
            let mut each: Option<(u64, u64)> = None;
            for s in &c.samples {
                let units = u64::from(s.units.max(1));
                if !(s.data.len() as u64).is_multiple_of(units) || !s.duration.is_multiple_of(units)
                {
                    return Err(Error::Request(
                        "sample frames of uneven bytes or lengths".into(),
                    ));
                }
                let this = (s.data.len() as u64 / units, s.duration / units);
                if each.is_some_and(|e| e != this) {
                    return Err(Error::Request(
                        "sample frames of uneven bytes or lengths".into(),
                    ));
                }
                each = Some(this);
            }
            each.map(|(bytes, duration)| (size, bytes.max(1), duration))
        }
    };
    Ok(Out {
        handler: t.handler,
        kind: t.kind,
        description: c.description.to_vec(),
        timescale: t.timescale,
        language,
        width: t.width.into(),
        height: t.height.into(),
        edits: t.edits.clone(),
        edit_timescale: t.movie_timescale,
        samples: c
            .samples
            .iter()
            .map(|s| (Cow::Borrowed(s.data), s.duration, s.composition_offset))
            .collect(),
        unit,
    })
}

/// A track's samples cut into chunks of up to [`CHUNK_SECONDS`] each.
fn chunk_track<'a>(index: usize, t: &'a Out<'a>, chunks: &mut Vec<Chunk<'a>>) -> Result<()> {
    let span = u64::from(t.timescale) * CHUNK_SECONDS;
    let size = |len: usize| -> Result<u32> {
        u32::try_from(len).map_err(|_| Error::Request("a sample over 4 GiB".into()))
    };
    if let Some((_, bytes, duration)) = t.unit {
        // Sample frames: each chunk as many as fill its span, cut across the runs.
        let per = (span / duration.max(1)).max(1);
        let mut time = 0_u64;
        let mut chunk: Option<Chunk<'a>> = None;
        for (data, _, _) in &t.samples {
            let mut rest: &'a [u8] = data;
            while !rest.is_empty() {
                let c = chunk.get_or_insert_with(|| Chunk {
                    track: index,
                    start: time,
                    count: 0,
                    sizes: Vec::new(),
                    bytes: Vec::new(),
                });
                let room = per - u64::from(c.count);
                let have = rest.len() as u64 / bytes;
                let take = room.min(have).max(1);
                let cut = usize::try_from(take * bytes)
                    .unwrap_or(rest.len())
                    .min(rest.len());
                c.bytes.push(&rest[..cut]);
                c.count += take as u32;
                time += take * duration;
                rest = &rest[cut..];
                if u64::from(c.count) >= per {
                    chunks.extend(chunk.take());
                }
            }
        }
        chunks.extend(chunk);
        return Ok(());
    }
    let mut time = 0_u64;
    let mut chunk: Option<(Chunk<'a>, u64)> = None;
    for (data, duration, _) in &t.samples {
        let (c, length) = chunk.get_or_insert_with(|| {
            (
                Chunk {
                    track: index,
                    start: time,
                    count: 0,
                    sizes: Vec::new(),
                    bytes: Vec::new(),
                },
                0,
            )
        });
        c.count += 1;
        c.sizes.push(size(data.len())?);
        c.bytes.push(data);
        *length += duration;
        time += duration;
        if *length >= span {
            chunks.extend(chunk.take().map(|c| c.0));
        }
    }
    chunks.extend(chunk.map(|c| c.0));
    Ok(())
}

/// Run-length entries of `values`: (count, value).
fn runs<T: PartialEq + Copy>(values: impl Iterator<Item = (u64, T)>) -> Vec<(u64, T)> {
    let mut out: Vec<(u64, T)> = Vec::new();
    for (n, v) in values {
        match out.last_mut() {
            Some((c, last)) if *last == v => *c += n,
            _ => out.push((n, v)),
        }
    }
    out
}

/// A count of a table's entries or samples, which its box holds in 32 bits.
fn count32(n: u64) -> Result<u32> {
    u32::try_from(n).map_err(|_| Error::Request("more samples than a track counts".into()))
}

/// `d` of `from`'s units in `to`'s, rounded up.
fn rescale(d: u64, from: u32, to: u32) -> u64 {
    if from == 0 {
        return 0;
    }
    (u128::from(d) * u128::from(to)).div_ceil(u128::from(from)) as u64
}

/// A track box, and its duration on the movie's timeline.
fn trak(
    id: u32,
    t: &Out<'_>,
    chunks: &[(u64, u32)],
    sizes: &[u32],
    movie_timescale: u32,
    wide: u64,
) -> Result<(Vec<u8>, u64)> {
    // Durations, a sample (or a sample frame) each.
    let stts_runs: Vec<(u64, u64)> = match t.unit {
        Some((_, bytes, d)) => {
            let total: u64 = t.samples.iter().map(|s| s.0.len() as u64 / bytes).sum();
            runs(std::iter::once((total, d)).filter(|r| r.0 > 0))
        }
        None => runs(t.samples.iter().map(|s| (1, s.1))),
    };
    let samples: u64 = stts_runs.iter().map(|r| r.0).sum();
    let media_duration: u64 = stts_runs.iter().map(|r| r.0 * r.1).sum();
    let mut stts = u32s(&[count32(stts_runs.len() as u64)?]);
    for (n, d) in &stts_runs {
        stts.extend(u32s(&[
            count32(*n)?,
            u32::try_from(*d).map_err(|_| Error::Request("a sample over 2^32 units".into()))?,
        ]));
    }
    let stts = full(b"stts", 0, &stts);
    let ctts = if t.unit.is_none() && t.samples.iter().any(|s| s.2 != 0) {
        let r = runs(t.samples.iter().map(|s| (1, s.2)));
        let negative = r.iter().any(|e| e.1 < 0);
        let mut b = u32s(&[count32(r.len() as u64)?]);
        for (n, o) in &r {
            let o = i32::try_from(*o)
                .map_err(|_| Error::Request("a composition offset over 2^31".into()))?;
            b.extend(u32s(&[count32(*n)?, o as u32]));
        }
        full_v(b"ctts", u8::from(negative), 0, &b)
    } else {
        Vec::new()
    };
    // Samples to chunks, in runs of chunks of as many samples.
    let mut stsc_runs: Vec<(u32, u32)> = Vec::new();
    for (i, &(_, n)) in chunks.iter().enumerate() {
        if stsc_runs.last().is_none_or(|r| r.1 != n) {
            stsc_runs.push((i as u32 + 1, n));
        }
    }
    let mut stsc = u32s(&[stsc_runs.len() as u32]);
    for (first, n) in &stsc_runs {
        stsc.extend(u32s(&[*first, *n, 1]));
    }
    let stsc = full(b"stsc", 0, &stsc);
    let stsz = match t.unit {
        Some((size, _, _)) => full(b"stsz", 0, &u32s(&[size, count32(samples)?])),
        // One size for all, unless 1: in a sound track, that would read as sample frames.
        None if sizes.windows(2).all(|p| p[0] == p[1]) && sizes.first() > Some(&1) => {
            full(b"stsz", 0, &u32s(&[sizes[0], count32(samples)?]))
        }
        None => full(
            b"stsz",
            0,
            &[u32s(&[0, count32(samples)?]), u32s(sizes)].concat(),
        ),
    };
    let stco = if chunks.iter().all(|c| c.0 <= wide) {
        let mut b = u32s(&[chunks.len() as u32]);
        b.extend(chunks.iter().flat_map(|c| (c.0 as u32).to_be_bytes()));
        full(b"stco", 0, &b)
    } else {
        let mut b = u32s(&[chunks.len() as u32]);
        b.extend(chunks.iter().flat_map(|c| c.0.to_be_bytes()));
        full(b"co64", 0, &b)
    };
    let stsd = boxed(b"stsd", &t.description);
    let stbl = boxed(b"stbl", &[stsd, stts, ctts, stsc, stsz, stco].concat());
    let (header, name): (Vec<u8>, &[u8]) = match t.kind {
        Mj2TrackKind::Video => (full(b"vmhd", 1, &[0; 8]), b"Video\0"),
        Mj2TrackKind::Audio => (full(b"smhd", 0, &[0; 4]), b"Sound\0"),
        Mj2TrackKind::Other => (full(b"nmhd", 0, &[]), b"Data\0"),
    };
    let dinf = boxed(
        b"dinf",
        &full(b"dref", 0, &[u32s(&[1]), full(b"url ", 1, &[])].concat()),
    );
    let minf = boxed(b"minf", &[header, dinf, stbl].concat());
    let hdlr = full(
        b"hdlr",
        0,
        &[
            u32s(&[0]),
            t.handler.to_vec(),
            u32s(&[0, 0, 0]),
            name.to_vec(),
        ]
        .concat(),
    );
    let mdhd = match u32::try_from(media_duration) {
        Ok(d) => full(
            b"mdhd",
            0,
            &[
                u32s(&[0, 0, t.timescale, d]),
                [t.language.to_be_bytes(), [0, 0]].concat(),
            ]
            .concat(),
        ),
        Err(_) => full_v(
            b"mdhd",
            1,
            0,
            &[
                vec![0; 16],
                u32s(&[t.timescale]),
                media_duration.to_be_bytes().to_vec(),
                [t.language.to_be_bytes(), [0, 0]].concat(),
            ]
            .concat(),
        ),
    };
    let mdia = boxed(b"mdia", &[mdhd, hdlr, minf].concat());
    // The edit list, rescaled to the movie's timescale.
    let edits: Vec<Mj2Edit> = t
        .edits
        .iter()
        .map(|e| Mj2Edit {
            duration: rescale(e.duration, t.edit_timescale, movie_timescale),
            ..*e
        })
        .collect();
    let duration = if edits.is_empty() {
        rescale(media_duration, t.timescale, movie_timescale)
    } else {
        edits.iter().map(|e| e.duration).sum()
    };
    let edts = if edits.is_empty() {
        Vec::new()
    } else {
        let wide = edits
            .iter()
            .any(|e| e.duration > u64::from(u32::MAX) || i32::try_from(e.media_time).is_err());
        let mut b = u32s(&[edits.len() as u32]);
        for e in &edits {
            if wide {
                b.extend(e.duration.to_be_bytes());
                b.extend(e.media_time.to_be_bytes());
            } else {
                b.extend(u32s(&[e.duration as u32, e.media_time as i32 as u32]));
            }
            b.extend(e.rate.to_be_bytes());
        }
        boxed(b"edts", &full_v(b"elst", u8::from(wide), 0, &b))
    };
    let volume: u32 = if t.kind == Mj2TrackKind::Audio {
        0x0100_0000
    } else {
        0
    };
    let tail = [
        u32s(&[0, 0, 0, volume]),
        u32s(&MATRIX),
        u32s(&[t.width << 16, t.height << 16]),
    ]
    .concat();
    let tkhd = match u32::try_from(duration) {
        Ok(d) => full(b"tkhd", 7, &[u32s(&[0, 0, id, 0, d]), tail].concat()),
        Err(_) => full_v(
            b"tkhd",
            1,
            7,
            &[
                vec![0; 16],
                u32s(&[id, 0]),
                duration.to_be_bytes().to_vec(),
                tail,
            ]
            .concat(),
        ),
    };
    Ok((boxed(b"trak", &[tkhd, edts, mdia].concat()), duration))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mj2_track_frames, mj2_track_samples};

    /// Chunk offsets in 64 bits read back as in 32.
    #[test]
    fn wide_chunk_offsets_read_back() {
        let samples: Vec<i32> = (0..64).map(|i| i * 3 % 256).collect();
        let one = [crate::EncodeComponent {
            samples: &samples,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }];
        let p = crate::EncodeParams {
            width: 8,
            height: 8,
            levels: 1,
            ..Default::default()
        };
        let cs = crate::encode(&one, &p).unwrap();
        let frames: Vec<&[u8]> = vec![&cs; 40];
        let video = [Mj2VideoTrack::progressive(&frames, Mj2Params::default())];
        let narrow = movie(&video, &[], u64::from(u32::MAX)).unwrap();
        let wide = movie(&video, &[], 0).unwrap();
        assert!(wide.windows(4).any(|w| w == b"co64"));
        assert!(!narrow.windows(4).any(|w| w == b"co64"));
        let a = mj2_track_samples(&narrow, 0).unwrap();
        let b = mj2_track_samples(&wide, 0).unwrap();
        assert_eq!(a.samples.len(), 40);
        for (x, y) in a.samples.iter().zip(&b.samples) {
            assert_eq!((x.data, x.time), (y.data, y.time));
        }
        // Two chunks of a second each, 25 frames and 15.
        assert_eq!(mj2_track_frames(&wide, 0).unwrap().frames[39].time, 39);
    }
}
