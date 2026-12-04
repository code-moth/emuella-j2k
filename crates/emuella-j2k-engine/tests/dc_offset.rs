// SPDX-License-Identifier: Apache-2.0
//! Part 2's variable DC offset (DCO, T.801 A.3.1 and Annex B): each component's samples take
//! its offset in place of Part 1's level shift, I' = I + O (B-1), from the main header or a
//! tile's own. The codestreams are lossless codings with a DCO put in by hand, and the
//! expected samples are worked here from the coded values.

use emuella_j2k_engine::{DecodeParams, EncodeComponent, EncodeParams, Error, decode, parse};

const W: u32 = 11;
const H: u32 = 7;

fn codestream(planes: &[Vec<i32>], precision: u32, signed: bool, mct: bool) -> Vec<u8> {
    let input: Vec<_> = planes
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision,
            signed,
            dx: 1,
            dy: 1,
        })
        .collect();
    emuella_j2k_engine::encode(
        &input,
        &EncodeParams {
            width: W,
            height: H,
            levels: 2,
            mct,
            ..Default::default()
        },
    )
    .unwrap()
}

fn marker(m: u16, body: &[u8]) -> Vec<u8> {
    let mut out = m.to_be_bytes().to_vec();
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// `cs` with `seg` after SIZ.
fn in_main(cs: &[u8], seg: &[u8]) -> Vec<u8> {
    // SOC, then SIZ's marker and its Lsiz bytes.
    let end = 4 + usize::from(u16::from_be_bytes([cs[4], cs[5]]));
    [&cs[..end], seg, &cs[end..]].concat()
}

/// `cs` (one tile) with `seg` in its first tile-part header, Psot updated.
fn in_tile(cs: &[u8], seg: &[u8]) -> Vec<u8> {
    let sot = cs.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
    let mut out = cs[..sot + 12].to_vec();
    let psot = u32::from_be_bytes(cs[sot + 6..sot + 10].try_into().unwrap());
    if psot != 0 {
        out[sot + 6..sot + 10].copy_from_slice(&(psot + seg.len() as u32).to_be_bytes());
    }
    out.extend_from_slice(seg);
    out.extend_from_slice(&cs[sot + 12..]);
    out
}

/// A DCO body: Sdco, then the offsets in its type.
fn dco(sdco: u8, offsets: &[f64]) -> Vec<u8> {
    let mut b = vec![sdco];
    for &o in offsets {
        match sdco {
            0 => b.push(o as u8),
            1 => b.extend_from_slice(&(o as i16).to_be_bytes()),
            2 => b.extend_from_slice(&(o as f32).to_be_bytes()),
            _ => b.extend_from_slice(&o.to_be_bytes()),
        }
    }
    marker(0xff70, &b)
}

fn decoded(cs: &[u8]) -> Result<Vec<Vec<i32>>, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?
        .into_iter()
        .map(|p| p.data)
        .collect())
}

fn planes(count: usize, lo: i32, hi: i32) -> Vec<Vec<i32>> {
    (0..count)
        .map(|c| {
            (0..(W * H) as i32)
                .map(|i| lo + (i * (13 + 5 * c as i32) + 7 * c as i32) % (hi - lo + 1))
                .collect()
        })
        .collect()
}

/// B-1 over coded values `coded` (the samples less Part 1's shift): + O, rounded to the
/// nearest (ties to even), clamped to the output's range.
fn offset(coded: &[i32], o: f64, (lo, hi): (i64, i64)) -> Vec<i32> {
    coded
        .iter()
        .map(|&v| ((f64::from(v) + o).round_ties_even() as i64).clamp(lo, hi) as i32)
        .collect()
}

#[test]
fn offsets_of_every_type_replace_the_level_shift() {
    let p = planes(3, 0, 255);
    let cs = codestream(&p, 8, false, false);
    // The coded values: each sample less 128.
    let coded: Vec<Vec<i32>> = p
        .iter()
        .map(|c| c.iter().map(|v| v - 128).collect())
        .collect();
    for (sdco, o) in [
        (0, [128.0, 0.0, 255.0]),
        (1, [100.0, -40.0, 300.0]),
        (2, [127.5, 64.25, -0.5]),
        (3, [128.0, 128.5, 1e3]),
    ] {
        let got = decoded(&in_main(&cs, &dco(sdco, &o))).unwrap();
        for (k, g) in got.iter().enumerate() {
            assert_eq!(
                g,
                &offset(&coded[k], o[k], (0, 255)),
                "Sdco {sdco}, component {k}"
            );
        }
    }
    // An offset of 2^(precision - 1) is Part 1's shift: the samples come back as coded.
    assert_eq!(decoded(&in_main(&cs, &dco(1, &[128.0; 3]))).unwrap(), p);
}

#[test]
fn signed_components_and_the_colour_transform() {
    // Signed: no shift in Part 1, so the offset is all there is.
    let p = planes(2, -2048, 2047);
    let cs = codestream(&p, 12, true, false);
    let got = decoded(&in_main(&cs, &dco(1, &[1000.0, -3000.0]))).unwrap();
    assert_eq!(got[0], offset(&p[0], 1000.0, (-2048, 2047)));
    assert_eq!(got[1], offset(&p[1], -3000.0, (-2048, 2047)));
    // With Part 1's reversible colour transform: the offsets after it (Figure B.1).
    let p = planes(3, 0, 255);
    let cs = codestream(&p, 8, false, true);
    let got = decoded(&in_main(&cs, &dco(1, &[128.0, 120.0, 140.0]))).unwrap();
    assert_eq!(got[0], p[0]);
    assert_eq!(
        got[1],
        offset(
            &p[1].iter().map(|v| v - 128).collect::<Vec<_>>(),
            120.0,
            (0, 255)
        )
    );
    assert_eq!(
        got[2],
        offset(
            &p[2].iter().map(|v| v - 128).collect::<Vec<_>>(),
            140.0,
            (0, 255)
        )
    );
}

#[test]
fn a_tile_dco_outranks_the_main_one() {
    let p = planes(1, 0, 255);
    let cs = codestream(&p, 8, false, false);
    let coded: Vec<i32> = p[0].iter().map(|v| v - 128).collect();
    let both = in_tile(&in_main(&cs, &dco(1, &[10.0])), &dco(1, &[200.0]));
    assert_eq!(decoded(&both).unwrap()[0], offset(&coded, 200.0, (0, 255)));
    let tile_only = in_tile(&cs, &dco(2, &[50.5]));
    assert_eq!(
        decoded(&tile_only).unwrap()[0],
        offset(&coded, 50.5, (0, 255))
    );
}

#[test]
fn malformed_dcos_are_corrupt() {
    let p = planes(2, 0, 255);
    let cs = codestream(&p, 8, false, false);
    let corrupt = |cs: &[u8], what: &str| {
        let r = decoded(cs);
        assert!(
            matches!(r, Err(Error::Corrupt(_))),
            "{what}: {:?}",
            r.map(|_| ())
        );
    };
    corrupt(
        &in_main(&cs, &marker(0xff70, &[4, 0, 0])),
        "a reserved Sdco",
    );
    corrupt(&in_main(&cs, &dco(1, &[1.0])), "too few offsets");
    corrupt(&in_main(&cs, &dco(0, &[1.0; 3])), "too many offsets");
    corrupt(&in_main(&cs, &dco(2, &[f64::NAN, 0.0])), "a NaN offset");
    let twice = in_main(&in_main(&cs, &dco(0, &[1.0; 2])), &dco(0, &[2.0; 2]));
    corrupt(&twice, "two DCOs in the main header");
    let twice = in_tile(&in_tile(&cs, &dco(0, &[1.0; 2])), &dco(0, &[2.0; 2]));
    corrupt(&twice, "two DCOs in a tile-part header");
}
