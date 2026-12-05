// SPDX-License-Identifier: Apache-2.0
//! Part 2's variable scalar quantization (T.801 Annex C, Tables A.12 to A.15): QCD rewritten
//! to the variable dead-zone styles 3, 4 and 5, and the reconstruction (C-3) checked against
//! Part 1's on the same codestream. With no wavelet levels each coefficient is a sample, so
//! every non-zero sample moves by nz_b · Δ_b towards zero and zeros stay.

use emuella_j2k_engine::{DecodeParams, EncodeComponent, EncodeParams, Error, decode, parse};

const W: u32 = 24;
const H: u32 = 16;

/// An irreversible codestream of one 8-bit component, `levels` levels, step 1/16 of the
/// range (Δ = 16 sample values at no levels).
fn codestream(levels: u8) -> Vec<u8> {
    let samples: Vec<i32> = (0..(W * H) as i32)
        .map(|i| (i * 53 + i / 7 * 11) % 256)
        .collect();
    emuella_j2k_engine::encode(
        &[EncodeComponent {
            samples: &samples,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }],
        &EncodeParams {
            width: W,
            height: H,
            levels,
            reversible: false,
            step: 1.0 / 16.0,
            ..Default::default()
        },
    )
    .unwrap()
}

/// `cs` with its QCD's style and body replaced: Sqcd's guard bits kept.
fn requantized(cs: &[u8], style: u8, body: impl Fn(&[u16]) -> Vec<u8>) -> Vec<u8> {
    let at = cs.windows(2).position(|w| w == [0xff, 0x5c]).unwrap();
    let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
    let sq = cs[at + 4];
    // Style 2's steps, 16 bits a band.
    let steps: Vec<u16> = cs[at + 5..at + 2 + len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c))
        .collect();
    assert_eq!(sq & 31, 2, "the encoder writes scalar expounded");
    let mut new = vec![(sq & 0xe0) | style];
    new.extend(body(&steps));
    let mut out = cs[..at + 2].to_vec();
    out.extend_from_slice(&((new.len() + 2) as u16).to_be_bytes());
    out.extend(new);
    out.extend_from_slice(&cs[at + 2 + len..]);
    out
}

fn decoded(cs: &[u8]) -> Result<Vec<i32>, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?
        .remove(0)
        .data)
}

/// num_nz for nz (C-1).
fn num(nz: f64) -> [u8; 2] {
    ((nz * 32768.0) as i16).to_be_bytes()
}

#[test]
fn dead_zones_move_reconstructions_towards_zero() {
    let cs = codestream(0);
    let part1 = decoded(&cs).unwrap();
    let style5 = |nz: f64| {
        requantized(&cs, 5, |steps| {
            steps
                .iter()
                .flat_map(|&s| [num(nz), s.to_be_bytes()].concat())
                .collect()
        })
    };
    let style4 = |nz: f64| {
        requantized(&cs, 4, |steps| {
            let mut b = num(nz).to_vec();
            for s in steps {
                b.extend_from_slice(&s.to_be_bytes());
            }
            b
        })
    };
    // nz 0 is Part 1's quantizer.
    assert_eq!(decoded(&style5(0.0)).unwrap(), part1);
    for (file, nz) in [
        (style5(0.5), 0.5),
        (style4(0.5), 0.5),
        (style5(-0.25), -0.25),
    ] {
        let got = decoded(&file).unwrap();
        let delta = 16.0;
        let mut checked = 0;
        for (i, (&g, &p)) in got.iter().zip(&part1).enumerate() {
            // Clamped samples hide their reconstruction: left out.
            if p == 0 || p == 255 {
                continue;
            }
            // Part 1's reconstruction less 128 is (q ± r)Δ; q = 0 gives the shift exactly.
            let a = f64::from(p - 128);
            let want = if a == 0.0 {
                p
            } else {
                ((a - a.signum() * nz * delta) + 128.0)
                    .round()
                    .clamp(0.0, 255.0) as i32
            };
            assert_eq!(g, want, "nz {nz}, sample {i}: Part 1 gives {p}");
            checked += 1;
        }
        assert!(checked > (W * H) as usize / 2, "{checked} samples checked");
        assert_ne!(got, part1, "nz {nz} changes something");
    }
}

#[test]
fn derived_dead_zone_and_steps() {
    // Style 3 with levels: the LL band's step and dead-zone, the rest derived (E-5, C-2);
    // nz 0 decodes as Part 1's derived style 1 does.
    let cs = codestream(2);
    let derived = |style: u8, nz: f64| {
        requantized(&cs, style, |steps| {
            if style == 3 {
                [num(nz), steps[0].to_be_bytes()].concat()
            } else {
                steps[0].to_be_bytes().to_vec()
            }
        })
    };
    let part1 = decoded(&derived(1, 0.0)).unwrap();
    assert_eq!(decoded(&derived(3, 0.0)).unwrap(), part1);
    assert_ne!(decoded(&derived(3, 0.5)).unwrap(), part1);
}

#[test]
fn malformed_variable_dead_zones() {
    let cs = codestream(1);
    let corrupt = |file: Vec<u8>, what: &str| {
        let r = decoded(&file);
        assert!(
            matches!(r, Err(Error::Corrupt(_))),
            "{what}: {:?}",
            r.map(|_| ())
        );
    };
    corrupt(
        requantized(&cs, 3, |s| [num(0.5), s[0].to_be_bytes(), [0, 0]].concat()),
        "a derived style of two entries",
    );
    corrupt(
        requantized(&cs, 5, |s| [num(0.5), s[0].to_be_bytes(), [0, 0]].concat()),
        "a style-5 entry cut short",
    );
    corrupt(
        requantized(&cs, 4, |_| num(0.5).to_vec()),
        "style 4 without steps",
    );
    // Fewer entries than bands.
    corrupt(
        requantized(&cs, 5, |s| [num(0.5), s[0].to_be_bytes()].concat()),
        "a dead-zone for the LL band only in style 5",
    );
}
