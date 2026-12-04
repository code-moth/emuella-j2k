// SPDX-License-Identifier: Apache-2.0
//! Part 2's precinct-dependent quantization (QPD and QPC, T.801 A.3.11 and A.3.12, with the
//! extended SOT of A.2.2): an irreversible codestream given a QPD or QPC that changes a
//! precinct's steps (their mantissas, so Mb stays), checked against the same codestream with
//! its QCD so changed, precinct by precinct.

use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Error, Plane, decode, parse,
};

const W: u32 = 32;
const H: u32 = 32;

fn source(c: u32) -> Vec<i32> {
    (0..W * H)
        .map(|i| ((i % W) * 5 + (i / W) * 3 + c * 40 + (i * 7919 % 23)) as i32 % 256)
        .collect()
}

/// Two 8-bit components quantized, `levels` levels, precincts of 2^`pp` at every level.
fn codestream(levels: u8, pp: u8) -> Vec<u8> {
    let planes = [source(0), source(1)];
    let input: Vec<_> = planes
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    emuella_j2k_engine::encode(
        &input,
        &EncodeParams {
            width: W,
            height: H,
            reversible: false,
            step: 1.0 / 64.0,
            levels,
            code_block: (3, 3),
            precincts: vec![(pp, pp); usize::from(levels) + 1],
            mct: false,
            ..Default::default()
        },
    )
    .unwrap()
}

/// The main header's segments: (offset of the marker, marker, body).
fn segments(cs: &[u8]) -> Vec<(usize, u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        let marker = u16::from_be_bytes([cs[at], cs[at + 1]]);
        if marker == 0xff90 {
            return out;
        }
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        out.push((at, marker, cs[at + 4..at + 2 + len].to_vec()));
        at += 2 + len;
    }
}

fn segment(marker: u16, body: &[u8]) -> Vec<u8> {
    let mut seg = marker.to_be_bytes().to_vec();
    seg.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(body);
    seg
}

/// QCD's Sqcd and SPqcd, expounded (style 2).
fn qcd(cs: &[u8]) -> Vec<u8> {
    let (_, _, body) = segments(cs).into_iter().find(|s| s.1 == 0xff5c).unwrap();
    assert_eq!(body[0] & 31, 2, "expounded quantization");
    body
}

/// `quant` (Sqcd and SPqcd) with the mantissas of `bands` moved half their range, so their
/// steps change and Mb does not.
fn rescaled(quant: &[u8], bands: std::ops::Range<usize>) -> Vec<u8> {
    let mut q = quant.to_vec();
    for b in bands {
        let at = 1 + 2 * b;
        let v = u16::from_be_bytes([q[at], q[at + 1]]);
        let v = (v & !0x7ff) | ((v + 1024) & 0x7ff);
        q[at..at + 2].copy_from_slice(&v.to_be_bytes());
    }
    q
}

/// `cs` with `segs` after SIZ, and Rsiz stating Part 2's precinct-dependent quantization.
fn in_main(cs: &[u8], segs: &[u8]) -> Vec<u8> {
    let end = 4 + usize::from(u16::from_be_bytes([cs[4], cs[5]]));
    let mut out = [&cs[..end], segs, &cs[end..]].concat();
    let rsiz = u16::from_be_bytes([out[6], out[7]]) | 0x8800;
    out[6..8].copy_from_slice(&rsiz.to_be_bytes());
    out
}

/// `cs` with its QCD's body replaced.
fn with_qcd(cs: &[u8], body: &[u8]) -> Vec<u8> {
    let (at, _, old) = segments(cs).into_iter().find(|s| s.1 == 0xff5c).unwrap();
    [&cs[..at], &segment(0xff5c, body), &cs[at + 4 + old.len()..]].concat()
}

/// `cs` with `seg` in the first tile-part header, its Psot grown to match.
fn in_tile(cs: &[u8], seg: &[u8]) -> Vec<u8> {
    let sot = segments(cs).last().map(|s| s.0 + 4 + s.2.len()).unwrap();
    let mut out = cs[..sot + 12].to_vec();
    let psot = u32::from_be_bytes(cs[sot + 6..sot + 10].try_into().unwrap());
    if psot != 0 {
        out[sot + 6..sot + 10].copy_from_slice(&(psot + seg.len() as u32).to_be_bytes());
    }
    out.extend_from_slice(seg);
    out.extend_from_slice(&cs[sot + 12..]);
    out
}

/// `cs`'s SOT extended (A.2.2): Lsot 12, TPsot and TNsot of 16 bits.
fn extended_sot(cs: &[u8]) -> Vec<u8> {
    let sot = segments(cs).last().map(|s| s.0 + 4 + s.2.len()).unwrap();
    let s = &cs[sot..sot + 12];
    let psot = u32::from_be_bytes(s[6..10].try_into().unwrap());
    let mut ext = vec![0xff, 0x90, 0, 12, s[4], s[5]];
    ext.extend_from_slice(&(if psot == 0 { 0 } else { psot + 2 }).to_be_bytes());
    ext.extend_from_slice(&[0, s[10], 0, s[11]]);
    [&cs[..sot], &ext, &cs[sot + 12..]].concat()
}

fn decoded(cs: &[u8]) -> Result<Vec<Plane>, Error> {
    decode(&parse(cs)?, &DecodeParams::default())
}

/// `a`'s samples where `inside` holds, `b`'s elsewhere.
fn mixed(a: &[i32], b: &[i32], inside: impl Fn(u32, u32) -> bool) -> Vec<i32> {
    (0..W * H)
        .map(|i| {
            if inside(i % W, i / W) {
                a[i as usize]
            } else {
                b[i as usize]
            }
        })
        .collect()
}

/// QPD (component `None`) or QPC: the level, the precinct and the quantization.
fn qp(component: Option<u8>, level: u8, precinct: u16, quant: &[u8]) -> Vec<u8> {
    let mut body: Vec<u8> = component.into_iter().collect();
    if precinct < 256 {
        body.extend_from_slice(&[level, precinct as u8]);
    } else {
        body.push(128 + level);
        body.extend_from_slice(&precinct.to_be_bytes());
    }
    body.extend_from_slice(quant);
    segment(if component.is_some() { 0xff5b } else { 0xff5a }, &body)
}

#[test]
fn a_precinct_takes_its_own_steps() {
    // No wavelet: one band, 16-sample precincts, four of them; the last is the lower right.
    let cs = codestream(0, 4);
    let plain = decoded(&cs).unwrap();
    let q = qcd(&cs);
    let all = decoded(&with_qcd(&cs, &rescaled(&q, 0..1))).unwrap();
    assert_ne!(all[0].data, plain[0].data, "a test that tells them apart");
    let lower_right = |x: u32, y: u32| x >= 16 && y >= 16;
    // QPD: both components.
    let file = in_main(&cs, &qp(None, 0, 3, &rescaled(&q, 0..1)));
    let got = decoded(&file).unwrap();
    for c in 0..2 {
        assert_eq!(
            got[c].data,
            mixed(&all[c].data, &plain[c].data, lower_right)
        );
    }
    // QPC: component 1 alone, over a QPD for both.
    let file = in_main(
        &cs,
        &[qp(Some(1), 0, 3, &rescaled(&q, 0..1)), qp(None, 0, 3, &q)].concat(),
    );
    let got = decoded(&file).unwrap();
    assert_eq!(got[0].data, plain[0].data);
    assert_eq!(
        got[1].data,
        mixed(&all[1].data, &plain[1].data, lower_right)
    );
    // The same in the tile-part header, with the SOT extended, outranking the main header's.
    let file = extended_sot(&in_tile(
        &in_main(&cs, &qp(None, 0, 3, &q)),
        &qp(None, 0, 3, &rescaled(&q, 0..1)),
    ));
    let got = decoded(&file).unwrap();
    for c in 0..2 {
        assert_eq!(
            got[c].data,
            mixed(&all[c].data, &plain[c].data, lower_right)
        );
    }
}

#[test]
fn a_level_takes_its_steps_in_its_own_order() {
    // Two levels, one precinct a level: a QPD for level 2 (bands 4 to 6 of the QCD, in its
    // own order 0 to 2) gives what the QCD so changed gives.
    let cs = codestream(2, 15);
    let q = qcd(&cs);
    let want = decoded(&with_qcd(&cs, &rescaled(&q, 4..7))).unwrap();
    assert_ne!(want, decoded(&cs).unwrap(), "a test that tells them apart");
    let mut level = rescaled(&q, 4..7);
    level.drain(1..9);
    let got = decoded(&in_main(&cs, &qp(None, 2, 0, &level))).unwrap();
    assert_eq!(got, want);
    // A tile's QCD sets the main header's QPD aside.
    let got = decoded(&in_tile(
        &in_main(&cs, &qp(None, 2, 0, &level)),
        &segment(0xff5c, &q),
    ));
    assert_eq!(got.unwrap(), decoded(&cs).unwrap());
}

#[test]
fn malformed_precinct_quantization_is_refused() {
    let cs = codestream(0, 4);
    let q = qcd(&cs);
    let corrupt = |file: &[u8], what: &str| {
        assert!(matches!(decoded(file), Err(Error::Corrupt(_))), "{what}");
    };
    corrupt(
        &in_main(&cs, &qp(None, 0, 4, &q)),
        "a precinct past the level's",
    );
    corrupt(
        &in_main(&cs, &[qp(None, 0, 1, &q), qp(None, 0, 1, &q)].concat()),
        "two QPDs for one precinct",
    );
    corrupt(
        &in_main(&cs, &qp(Some(2), 0, 1, &q)),
        "a QPC for no component",
    );
    // Derived quantization in a QPD is not read.
    let derived = [(q[0] & !31) | 1, q[1], q[2]];
    assert!(matches!(
        decoded(&in_main(&cs, &qp(None, 0, 1, &derived))),
        Err(Error::Unsupported(_))
    ));
    // The extended SOT without Rsiz's precinct-dependent quantization.
    corrupt(&extended_sot(&cs), "an extended SOT Rsiz does not state");
    assert_eq!(
        decoded(&extended_sot(&in_main(&cs, &[]))).unwrap(),
        decoded(&cs).unwrap()
    );
}
