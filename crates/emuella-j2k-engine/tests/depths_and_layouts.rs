// SPDX-License-Identifier: Apache-2.0
//! What `docs/reference/coverage.md` claims and no other test held: every bit depth from 1 to
//! 31, the refusal of 32 to 38, subsampled components, a POC in a tile-part header, and the
//! CRG marker, which decoders may ignore.

use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Error, Plane, Progression, ProgressionChange,
    decode, encode, parse,
};

fn decode_cs(cs: &[u8]) -> Result<Vec<Plane>, Error> {
    decode(&parse(cs)?, &DecodeParams::default())
}

/// Samples of `bits` bits over a `w` by `h` grid, every value of a small depth and both ends
/// of a large one.
fn samples(w: u32, h: u32, bits: u32, signed: bool, salt: u64) -> Vec<i32> {
    let top = (1_u64 << bits) - 1;
    (0..u64::from(h))
        .flat_map(|y| {
            (0..u64::from(w)).map(move |x| {
                let mix = (x * 0x9e37_79b9 + y * 0x85eb_ca6b + (x ^ y) * 0x27d4_eb2f + salt)
                    .wrapping_mul(0x2545_f491_4f6c_dd1d);
                let v = match (x + y) % 7 {
                    0 => 0,
                    1 => top,
                    _ => (mix >> 17) & top,
                };
                let shift = if signed { 1_i64 << (bits - 1) } else { 0 };
                (v as i64 - shift) as i32
            })
        })
        .collect()
}

/// Encode the components, decode, and assert the samples come back exactly.
fn lossless(name: &str, comps: &[(Vec<i32>, u32, bool, u32, u32)], params: &EncodeParams) {
    let input: Vec<_> = comps
        .iter()
        .map(|(s, precision, signed, dx, dy)| EncodeComponent {
            samples: s,
            precision: *precision,
            signed: *signed,
            dx: *dx,
            dy: *dy,
        })
        .collect();
    let cs = encode(&input, params).unwrap_or_else(|e| panic!("{name}: encode: {e:?}"));
    let out = decode_cs(&cs).unwrap_or_else(|e| panic!("{name}: decode: {e:?}"));
    assert_eq!(out.len(), comps.len(), "{name}: components");
    for (k, (plane, (s, precision, signed, _, _))) in out.iter().zip(comps).enumerate() {
        assert_eq!(
            (plane.precision, plane.signed),
            (*precision, *signed),
            "{name}: component {k}'s depth"
        );
        assert_eq!(&plane.data, s, "{name}: component {k}'s samples");
    }
}

fn base(width: u32, height: u32) -> EncodeParams {
    EncodeParams {
        width,
        height,
        levels: 3,
        ..Default::default()
    }
}

/// With the default two guard bits the encoder codes 1 to 27 bits, unsigned and signed, Part 1
/// and HT, losslessly; 28 to 31 bits need more than the 30 magnitude bit-planes its block
/// coders hold, and it says so rather than writing a wrong codestream. (Decoding 28 to 31 bits
/// is checked against OpenJPEG-written files by `scripts/nightly/interop.py`.)
#[test]
fn depths_from_1_to_27_round_trip_and_28_to_31_are_refused_by_the_encoder() {
    let (w, h) = (37, 23);
    for bits in 1..=31 {
        for signed in [false, true] {
            for ht in [false, true] {
                let name = format!("{bits} bits, signed {signed}, HT {ht}");
                let s = samples(w, h, bits, signed, u64::from(bits));
                let params = EncodeParams { ht, ..base(w, h) };
                if bits <= 27 {
                    lossless(&name, &[(s, bits, signed, 1, 1)], &params);
                } else {
                    let refused = encode(
                        &[EncodeComponent {
                            samples: &s,
                            precision: bits,
                            signed,
                            dx: 1,
                            dy: 1,
                        }],
                        &params,
                    );
                    assert!(
                        matches!(refused, Err(Error::Request(_))),
                        "{name}: {refused:?}"
                    );
                }
            }
        }
    }
}

/// SIZ's Ssiz with 32 to 38 bits is legal, and the engine says it refuses it: an error, not a
/// panic or a wrong image.
#[test]
fn depths_of_32_to_38_bits_are_refused() {
    let s = samples(16, 16, 8, false, 1);
    let cs = encode(
        &[EncodeComponent {
            samples: &s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }],
        &base(16, 16),
    )
    .unwrap();
    // SOC, SIZ's marker and length, Rsiz, eight 32-bit fields, Csiz: Ssiz of component 0.
    assert_eq!(&cs[2..4], &[0xff, 0x51]);
    let ssiz = 2 + 2 + 2 + 2 + 32 + 2;
    for bits in 32..=38_u8 {
        for sign in [0, 0x80] {
            let mut bad = cs.clone();
            bad[ssiz] = sign | (bits - 1);
            assert!(
                decode_cs(&bad).is_err(),
                "{bits} bits (sign bit {sign:#x}) should be refused"
            );
        }
    }
}

/// Components subsampled on the reference grid, by whole factors, with and without image and
/// tile offsets, Part 1 and HT.
#[test]
fn subsampled_components_round_trip() {
    let (w, h) = (61_u32, 45_u32);
    for (x0, y0, tiles) in [(0, 0, None), (3, 5, None), (2, 1, Some((24, 20)))] {
        for ht in [false, true] {
            let mut comps = Vec::new();
            for (k, (dx, dy)) in [(1, 1), (2, 2), (2, 1), (1, 2), (3, 4)]
                .into_iter()
                .enumerate()
            {
                let cw = (x0 + w).div_ceil(dx) - x0.div_ceil(dx);
                let ch = (y0 + h).div_ceil(dy) - y0.div_ceil(dy);
                comps.push((
                    samples(cw, ch, 10, k % 2 == 1, k as u64),
                    10,
                    k % 2 == 1,
                    dx,
                    dy,
                ));
            }
            let params = EncodeParams {
                x0,
                y0,
                tile_size: tiles,
                mct: false,
                ht,
                ..base(w, h)
            };
            lossless(
                &format!("offset {x0},{y0}, tiles {tiles:?}, HT {ht}"),
                &comps,
                &params,
            );
        }
    }
}

/// The main header's marker segments: (offset of the marker, marker, whole segment).
fn main_segments(cs: &[u8]) -> Vec<(usize, u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        let m = u16::from_be_bytes([cs[at], cs[at + 1]]);
        if m == 0xff90 {
            return out;
        }
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        out.push((at, m, cs[at..at + 2 + len].to_vec()));
        at += 2 + len;
    }
}

/// A POC moved from the main header into the (only) tile-part header decodes as before.
#[test]
fn a_progression_change_in_a_tile_part_header() {
    let (w, h) = (64, 48);
    let comps: Vec<Vec<i32>> = (0..3).map(|k| samples(w, h, 8, false, k)).collect();
    let input: Vec<_> = comps
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let params = EncodeParams {
        layers: vec![1.0, f64::INFINITY],
        progression_changes: vec![
            ProgressionChange {
                resolutions: 0..2,
                components: 0..3,
                layers: 2,
                order: Progression::Rlcp,
            },
            ProgressionChange {
                resolutions: 2..4,
                components: 0..3,
                layers: 2,
                order: Progression::Cprl,
            },
        ],
        ..base(w, h)
    };
    let cs = encode(&input, &params).unwrap();
    let want = decode_cs(&cs).unwrap();
    for (plane, s) in want.iter().zip(&comps) {
        assert_eq!(&plane.data, s, "the main-header POC itself");
    }
    let segments = main_segments(&cs);
    let (at, _, poc) = segments
        .iter()
        .find(|(_, m, _)| *m == 0xff5f)
        .expect("a POC in the main header")
        .clone();
    // Without it in the main header, then after the first SOT segment, with Psot grown.
    let mut moved = [&cs[..at], &cs[at + poc.len()..]].concat();
    let sot = moved
        .windows(2)
        .position(|w| w == [0xff, 0x90])
        .expect("an SOT");
    let psot = u32::from_be_bytes(moved[sot + 6..sot + 10].try_into().unwrap());
    assert_ne!(psot, 0, "the encoder's tile-part states its length");
    moved[sot + 6..sot + 10].copy_from_slice(&(psot + poc.len() as u32).to_be_bytes());
    moved.splice(sot + 12..sot + 12, poc);
    assert!(
        !main_segments(&moved).iter().any(|(_, m, _)| *m == 0xff5f),
        "the main header holds no POC"
    );
    let got = decode_cs(&moved).expect("a tile-part POC");
    for (a, b) in got.iter().zip(&want) {
        assert_eq!(
            a.data, b.data,
            "a tile-part POC decodes as the main header's"
        );
    }
}

/// CRG (component registration) changes no sample: decoders may ignore it.
#[test]
fn component_registration_is_accepted_and_ignored() {
    let (w, h) = (40, 30);
    let comps: Vec<Vec<i32>> = (0..2).map(|k| samples(w, h, 8, false, k)).collect();
    let input: Vec<_> = comps
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let cs = encode(&input, &base(w, h)).unwrap();
    let siz = &main_segments(&cs)[0];
    let end = siz.0 + siz.2.len();
    // Xcrg and Ycrg for each component, in 1/65536 of a sample.
    let body = [0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x40, 0x00];
    let mut with_crg = cs[..end].to_vec();
    with_crg.extend([0xff, 0x63]);
    with_crg.extend(((body.len() + 2) as u16).to_be_bytes());
    with_crg.extend(body);
    with_crg.extend(&cs[end..]);
    let got = decode_cs(&with_crg).expect("a codestream with CRG");
    for (plane, s) in got.iter().zip(&comps) {
        assert_eq!(&plane.data, s);
    }
}
