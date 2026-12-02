// SPDX-License-Identifier: Apache-2.0
//! Motion JPEG 2000 movies of several tracks: video of one field a frame and of two, and
//! audio copied from ISO media files built by hand (PCM counted in sample frames and in
//! bytes, compressed packets of compact sizes with composition offsets, 64-bit chunk
//! offsets, edit lists), read back as they were.

use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Mj2Params, Mj2TrackKind, Mj2VideoTrack, decode,
    encode, is_mj2, mj2_movie, mj2_track_frames, mj2_track_samples, mj2_tracks, parse,
    weave_fields,
};

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    bx(kind, &[&[version, 0, 0, 0][..], body].concat())
}

fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

/// A lossless one-component codestream of `w`x`h` samples, `seed` varying them.
fn codestream(w: u32, h: u32, seed: u32) -> (Vec<u8>, Vec<i32>) {
    let samples: Vec<i32> = (0..w * h)
        .map(|i| ((i * 7 + seed * 31 + i / w * 5) % 256) as i32)
        .collect();
    let one = [EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let p = EncodeParams {
        width: w,
        height: h,
        levels: 1,
        ..Default::default()
    };
    (encode(&one, &p).unwrap(), samples)
}

/// One audio track's file: its sample entry, its samples' bytes in chunks of `per_chunk`
/// table samples (a run each), and its tables.
struct Audio<'a> {
    codec: &'a [u8; 4],
    /// The sample entry after its type.
    entry: Vec<u8>,
    /// The table samples' bytes, back to back, in chunks of these many.
    data: Vec<u8>,
    per_chunk: Vec<u32>,
    /// The sample size box: (fixed size, count) or each size.
    fixed: Option<(u32, u32)>,
    sizes: Vec<u32>,
    /// Sizes in a compact sample size box of 16-bit fields.
    compact: bool,
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i32)>,
    /// (duration in the movie's timescale of 1000, media time).
    elst: Vec<(u32, i32)>,
    co64: bool,
    timescale: u32,
}

/// An ISO media file of one audio track, `a`.
fn audio_file(a: &Audio<'_>) -> Vec<u8> {
    let mut out = bx(b"ftyp", b"isom\0\0\0\0isom");
    let data_at = out.len() as u64 + 8;
    out.extend(bx(b"mdat", &a.data));
    // Chunk offsets: each chunk's table samples' bytes.
    let size_of = |i: usize| -> u64 {
        match a.fixed {
            Some((1, _)) => 4,
            Some((s, _)) => u64::from(s),
            None => u64::from(a.sizes[i]),
        }
    };
    let (mut at, mut sample) = (data_at, 0_usize);
    let mut offsets = Vec::new();
    let count = a.fixed.map_or(a.sizes.len(), |f| f.1 as usize);
    for &n in &a.per_chunk {
        offsets.push(at);
        for _ in 0..n {
            if sample < count {
                at += size_of(sample);
                sample += 1;
            }
        }
    }
    let mut stsc = u32s(&[a.per_chunk.len() as u32]);
    for (i, &n) in a.per_chunk.iter().enumerate() {
        stsc.extend(u32s(&[i as u32 + 1, n, 1]));
    }
    let stsz = match (a.fixed, a.compact) {
        (Some((s, n)), _) => full(b"stsz", 0, &u32s(&[s, n])),
        (None, false) => full(
            b"stsz",
            0,
            &[u32s(&[0, a.sizes.len() as u32]), u32s(&a.sizes)].concat(),
        ),
        (None, true) => full(
            b"stz2",
            0,
            &[
                u32s(&[16, a.sizes.len() as u32]),
                a.sizes
                    .iter()
                    .flat_map(|&s| (s as u16).to_be_bytes())
                    .collect(),
            ]
            .concat(),
        ),
    };
    let offsets = if a.co64 {
        full(
            b"co64",
            0,
            &[
                u32s(&[offsets.len() as u32]),
                offsets.iter().flat_map(|o| o.to_be_bytes()).collect(),
            ]
            .concat(),
        )
    } else {
        full(
            b"stco",
            0,
            &[
                u32s(&[offsets.len() as u32]),
                u32s(&offsets.iter().map(|&o| o as u32).collect::<Vec<_>>()),
            ]
            .concat(),
        )
    };
    let mut stts = u32s(&[a.stts.len() as u32]);
    for (n, d) in &a.stts {
        stts.extend(u32s(&[*n, *d]));
    }
    let stts = full(b"stts", 0, &stts);
    let ctts = if a.ctts.is_empty() {
        Vec::new()
    } else {
        let mut b = u32s(&[a.ctts.len() as u32]);
        for (n, o) in &a.ctts {
            b.extend(u32s(&[*n, *o as u32]));
        }
        full(b"ctts", 1, &b)
    };
    let stbl = bx(
        b"stbl",
        &[
            full(b"stsd", 0, &[u32s(&[1]), bx(a.codec, &a.entry)].concat()),
            stts,
            ctts,
            bx(b"stsc", &[vec![0; 4], stsc].concat()),
            stsz,
            offsets,
        ]
        .concat(),
    );
    let duration: u32 = a.stts.iter().map(|(n, d)| n * d).sum();
    let mdhd = full(
        b"mdhd",
        0,
        &[u32s(&[0, 0, a.timescale, duration]), vec![0x15, 0xc7, 0, 0]].concat(),
    );
    let hdlr = full(
        b"hdlr",
        0,
        &[u32s(&[0]), b"soun".to_vec(), vec![0; 13]].concat(),
    );
    let minf = bx(b"minf", &[full(b"smhd", 0, &[0; 4]), stbl].concat());
    let mut elst = u32s(&[a.elst.len() as u32]);
    for (d, m) in &a.elst {
        elst.extend(u32s(&[*d, *m as u32, 0x0001_0000]));
    }
    let edts = bx(b"edts", &full(b"elst", 0, &elst));
    let tkhd = full(
        b"tkhd",
        0,
        &u32s(&[0, 0, 7, 0, duration, 0, 0, 0, 0x0100_0000]),
    );
    let trak = bx(
        b"trak",
        &[tkhd, edts, bx(b"mdia", &[mdhd, hdlr, minf].concat())].concat(),
    );
    let mvhd = full(b"mvhd", 0, &u32s(&[0, 0, 1000, 1000]));
    out.extend(bx(b"moov", &[mvhd, trak].concat()));
    out
}

/// A sound sample entry: version, channels, bits, rate, and version 1's four fields.
fn sound_entry(version: u16, channels: u16, bits: u16, rate: u32, v1: [u32; 4]) -> Vec<u8> {
    let mut e = vec![0, 0, 0, 0, 0, 0, 0, 1];
    e.extend(version.to_be_bytes());
    e.extend([0; 6]);
    e.extend(channels.to_be_bytes());
    e.extend(bits.to_be_bytes());
    e.extend([0; 4]);
    e.extend((rate << 16).to_be_bytes());
    if version == 1 {
        e.extend(u32s(&v1));
    }
    e
}

fn bytes(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(13).wrapping_add(seed))
        .collect()
}

#[test]
fn movies_of_several_tracks_round_trip() {
    // Big-endian PCM in an ISO entry: 4 bytes a sample, 1000 of them in chunks of 600 and
    // 400; an empty edit of 10 ms, then 50 ms of the media from its start.
    let twos = audio_file(&Audio {
        codec: b"twos",
        entry: sound_entry(0, 2, 16, 8000, [0; 4]),
        data: bytes(4000, 1),
        per_chunk: vec![600, 400],
        fixed: Some((4, 1000)),
        sizes: Vec::new(),
        compact: false,
        stts: vec![(1000, 1)],
        ctts: Vec::new(),
        elst: vec![(10, -1), (50, 0)],
        co64: false,
        timescale: 8000,
    });
    // QuickTime's little-endian PCM, version 1: sizes of 1 counting sample frames of 4
    // bytes, in chunks of 100, at 64-bit offsets.
    let sowt = audio_file(&Audio {
        codec: b"sowt",
        entry: sound_entry(1, 2, 16, 8000, [1, 2, 4, 2]),
        data: bytes(1200, 2),
        per_chunk: vec![100, 100, 100],
        fixed: Some((1, 300)),
        sizes: Vec::new(),
        compact: false,
        stts: vec![(300, 1)],
        ctts: Vec::new(),
        elst: Vec::new(),
        co64: true,
        timescale: 8000,
    });
    // Compressed packets of compact sizes, with composition offsets, in chunks of 1, 1, 2
    // and 2 samples (of which 1 is left), and a priming edit.
    let sizes = vec![30, 41, 52, 63, 74];
    let packets = audio_file(&Audio {
        codec: b"mp4a",
        entry: sound_entry(0, 2, 16, 48000, [0; 4]),
        data: bytes(sizes.iter().sum::<u32>() as usize, 3),
        per_chunk: vec![1, 1, 2, 2],
        fixed: None,
        sizes: sizes.clone(),
        compact: true,
        stts: vec![(5, 1024)],
        ctts: vec![(2, 0), (3, 512)],
        elst: vec![(100, 1024)],
        co64: false,
        timescale: 48000,
    });
    let sources = [&twos, &sowt, &packets];
    let copies: Vec<_> = sources
        .iter()
        .map(|f| mj2_track_samples(f, 0).unwrap())
        .collect();
    // As read: sample frames a chunk at a time, packets one by one.
    assert_eq!(copies[0].unit_size, Some(4));
    assert_eq!(
        copies[0]
            .samples
            .iter()
            .map(|s| (s.units, s.data.len(), s.time, s.presentation))
            .collect::<Vec<_>>(),
        // Shown from 10 ms (80 units) on; the second chunk past the edit's 50 ms.
        vec![(600, 2400, 0, Some(80)), (400, 1600, 600, None)]
    );
    assert_eq!(copies[1].unit_size, Some(1));
    assert_eq!(copies[1].samples.len(), 3);
    assert!(copies[1].samples.iter().all(|s| s.data.len() == 400));
    assert_eq!(copies[2].unit_size, None);
    assert_eq!(
        copies[2]
            .samples
            .iter()
            .map(|s| (s.data.len() as u32, s.composition_offset, s.presentation))
            .collect::<Vec<_>>(),
        vec![
            (30, 0, None),
            (41, 0, Some(0)),
            (52, 512, Some(1536)),
            (63, 512, Some(2560)),
            (74, 512, Some(3584)),
        ]
    );
    assert_eq!(copies[2].track.language.as_deref(), Some("eng"));

    // Video: three progressive frames of 16x8, and two interlaced of 10x7 whose bottom
    // field (3 rows) is stored first.
    let progressive: Vec<(Vec<u8>, Vec<i32>)> = (0..3).map(|k| codestream(16, 8, k)).collect();
    let tops: Vec<(Vec<u8>, Vec<i32>)> = (0..2).map(|k| codestream(10, 4, k + 5)).collect();
    let bottoms: Vec<(Vec<u8>, Vec<i32>)> = (0..2).map(|k| codestream(10, 3, k + 9)).collect();
    let frames: Vec<&[u8]> = progressive.iter().map(|c| &c.0[..]).collect();
    let pairs: Vec<(&[u8], &[u8])> = bottoms
        .iter()
        .zip(&tops)
        .map(|(b, t)| (&b.0[..], &t.0[..]))
        .collect();
    let rate = Mj2Params {
        timescale: 30,
        frame_duration: 2,
    };
    let video = [
        Mj2VideoTrack::progressive(&frames, rate),
        Mj2VideoTrack::interlaced(&pairs, Mj2Params::default(), false),
    ];
    let movie = mj2_movie(&video, &copies).unwrap();
    assert!(is_mj2(&movie));
    let listed = mj2_tracks(&movie).unwrap();
    // The movie's timescale the finer of the video's and the copies' movies'.
    assert_eq!(listed.timescale, 1000);
    let kinds: Vec<(Mj2TrackKind, [u8; 4])> =
        listed.tracks.iter().map(|t| (t.kind, t.codec)).collect();
    assert_eq!(
        kinds,
        vec![
            (Mj2TrackKind::Video, *b"mjp2"),
            (Mj2TrackKind::Video, *b"mjp2"),
            (Mj2TrackKind::Audio, *b"twos"),
            (Mj2TrackKind::Audio, *b"sowt"),
            (Mj2TrackKind::Audio, *b"mp4a"),
        ]
    );
    let t = &listed.tracks;
    assert_eq!((t[0].width, t[0].height, t[0].fields), (16, 8, None));
    assert_eq!((t[1].width, t[1].height), (10, 7));
    assert_eq!(t[1].fields.map(|f| (f.count, f.order)), Some((2, 6)));
    assert_eq!(
        (t[2].channels, t[2].sample_bits, t[2].sample_rate),
        (2, 16, 8000.0)
    );
    assert_eq!(t[3].samples, 300);
    assert_eq!(
        t[2].edits
            .iter()
            .map(|e| (e.duration, e.media_time))
            .collect::<Vec<_>>(),
        vec![(10, -1), (50, 0)]
    );
    assert_eq!(t[4].edits[0].media_time, 1024);
    // The video as written.
    let first = mj2_track_frames(&movie, 0).unwrap();
    assert_eq!(first.frames.len(), 3);
    for (k, f) in first.frames.iter().enumerate() {
        assert_eq!(f.codestream, &progressive[k].0[..]);
        assert_eq!((f.time, f.duration), (2 * k as u64, 2));
    }
    let second = mj2_track_frames(&movie, 1).unwrap();
    assert!(!second.top_stored_first());
    for (k, f) in second.frames.iter().enumerate() {
        let a = decode(&parse(f.codestream).unwrap(), &DecodeParams::default()).unwrap();
        let b = decode(
            &parse(f.second_field.unwrap()).unwrap(),
            &DecodeParams::default(),
        )
        .unwrap();
        let frame = weave_fields(a, b, second.top_stored_first()).unwrap();
        assert_eq!((frame[0].width, frame[0].height), (10, 7));
        let want: Vec<i32> = (0..7)
            .flat_map(|y| {
                let field = if y % 2 == 0 {
                    &tops[k].1
                } else {
                    &bottoms[k].1
                };
                field[(y / 2) * 10..(y / 2) * 10 + 10].to_vec()
            })
            .collect();
        assert_eq!(frame[0].data, want);
    }
    // The audio as it was: bytes, timing, sizes and presentation.
    for (i, c) in copies.iter().enumerate() {
        let back = mj2_track_samples(&movie, 2 + i).unwrap();
        assert_eq!(back.unit_size, c.unit_size);
        assert_eq!(back.description, c.description);
        let joined = |s: &[emuella_j2k_engine::Mj2Sample<'_>]| -> Vec<u8> {
            s.iter().flat_map(|x| x.data.iter().copied()).collect()
        };
        assert_eq!(joined(&back.samples), joined(&c.samples), "track {i}");
        let total = |s: &[emuella_j2k_engine::Mj2Sample<'_>]| -> (u64, u64) {
            (
                s.iter().map(|x| x.duration).sum(),
                s.iter().map(|x| u64::from(x.units)).sum(),
            )
        };
        assert_eq!(total(&back.samples), total(&c.samples), "track {i}");
        assert_eq!(back.track.timescale, c.track.timescale);
        assert_eq!(back.track.duration, c.track.duration);
        if c.unit_size.is_none() {
            assert_eq!(back.samples, c.samples, "track {i}");
        } else {
            assert_eq!(back.samples[0].presentation, c.samples[0].presentation);
        }
    }

    // Damage: a file cut or flipped anywhere is an error at worst.
    for cut in (0..movie.len()).step_by(7) {
        damaged(&movie[..cut]);
    }
    let mut flipped = movie.clone();
    for i in (0..flipped.len()).step_by(5) {
        flipped[i] ^= 0x5a;
        damaged(&flipped);
        flipped[i] ^= 0x5a;
    }
    for f in sources {
        for cut in 0..f.len() {
            damaged(&f[..cut]);
        }
    }
}

fn damaged(bytes: &[u8]) {
    let Ok(movie) = mj2_tracks(bytes) else {
        return;
    };
    for t in &movie.tracks {
        let _ = mj2_track_samples(bytes, t.index);
        let _ = mj2_track_frames(bytes, t.index);
    }
}

/// Requests that cannot be met are refused.
#[test]
fn bad_requests_are_refused() {
    let (a, _) = codestream(8, 4, 0);
    let (b, _) = codestream(8, 2, 1);
    let (c, _) = codestream(6, 4, 2);
    let p = Mj2Params::default();
    // Fields more than a row apart, or of other widths.
    assert!(mj2_movie(&[Mj2VideoTrack::interlaced(&[(&a, &b)], p, true)], &[]).is_err());
    assert!(mj2_movie(&[Mj2VideoTrack::interlaced(&[(&a, &c)], p, true)], &[]).is_err());
    // One field and two in one track.
    let mixed = Mj2VideoTrack {
        frames: vec![(&a[..], None), (&a[..], Some(&a[..]))],
        params: p,
        top_first: true,
    };
    assert!(mj2_movie(&[mixed], &[]).is_err());
    assert!(mj2_movie(&[], &[]).is_err());
    let movie = mj2_movie(&[Mj2VideoTrack::progressive(&[&a], p)], &[]).unwrap();
    assert!(mj2_track_samples(&movie, 1).is_err());
    assert!(
        weave_fields(Vec::new(), Vec::new(), true)
            .unwrap()
            .is_empty()
    );
}
