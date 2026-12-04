// SPDX-License-Identifier: Apache-2.0
//! Part 2's trellis coded quantization (T.801 Annex D): an irreversible codestream's QCD
//! rewritten to style 10 (expounded) or 9 (derived), its indices then read through the
//! trellis (D.4.1). With no wavelet levels each coefficient is a sample, so the expected
//! samples are worked here from the Part 1 decode of the same indices: each index recovered,
//! the trellis walked in Part 1's scan order, reconstructed by Figure D.2's levels.

use emuella_j2k_engine::{DecodeParams, EncodeComponent, EncodeParams, decode, parse};

const W: u32 = 24;
const H: u32 = 16;

/// Samples kept between 40 and 215, so that no reconstruction is clamped.
fn samples() -> Vec<i32> {
    (0..(W * H) as i32)
        .map(|i| 40 + (i * 53 + i / 7 * 11) % 176)
        .collect()
}

fn codestream(levels: u8, layers: Vec<f64>) -> Vec<u8> {
    let s = samples();
    emuella_j2k_engine::encode(
        &[EncodeComponent {
            samples: &s,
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
            layers,
            ..Default::default()
        },
    )
    .unwrap()
}

/// `cs` with its QCD (style 2) given another style, the steps kept (style 9 keeps the first).
fn restyled(cs: &[u8], style: u8) -> Vec<u8> {
    let at = cs.windows(2).position(|w| w == [0xff, 0x5c]).unwrap();
    let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
    let sq = cs[at + 4];
    assert_eq!(sq & 31, 2);
    let steps = &cs[at + 5..at + 2 + len];
    let steps = if matches!(style, 1 | 9) {
        &steps[..2]
    } else {
        steps
    };
    let mut out = cs[..at + 2].to_vec();
    out.extend_from_slice(&((steps.len() + 3) as u16).to_be_bytes());
    out.push((sq & 0xe0) | style);
    out.extend_from_slice(steps);
    out.extend_from_slice(&cs[at + 2 + len..]);
    out
}

fn decoded(cs: &[u8], layers: Option<u16>) -> Vec<i32> {
    let params = DecodeParams {
        layers,
        ..Default::default()
    };
    decode(&parse(cs).unwrap(), &params).unwrap().remove(0).data
}

/// Figure D.2's reconstruction levels, in units of Δ, for indices -6 to 6.
fn level(a1: bool, q: i32) -> i32 {
    const A0: [i32; 13] = [-12, -10, -8, -6, -4, -2, 0, 1, 3, 5, 7, 9, 11];
    const A1: [i32; 13] = [-11, -9, -7, -5, -3, -1, 0, 2, 4, 6, 8, 10, 12];
    let table = if a1 { A1 } else { A0 };
    table[(q + 6) as usize]
}

#[test]
fn trellis_reconstruction_of_a_code_block() {
    let cs = codestream(0, Vec::new());
    let part1 = decoded(&cs, None);
    // Part 1's reconstruction less 128 is (q ± 1/2)·16: the index of each sample.
    let index: Vec<i32> = part1
        .iter()
        .map(|&p| {
            let a = f64::from(p - 128);
            if a == 0.0 {
                0
            } else {
                (a.signum() * (a.abs() / 16.0 - 0.5)) as i32
            }
        })
        .collect();
    assert!(index.iter().all(|q| q.abs() <= 6));
    // Tables D.4 and D.5, walked over the one 24x16 code-block in stripes of four rows.
    let a1 = |s: usize| matches!(s, 2 | 3 | 6 | 7);
    let next = |s: usize, odd: bool| -> usize {
        let even = [0, 4, 1, 5, 6, 2, 7, 3];
        let odd_ = [4, 0, 5, 1, 2, 6, 3, 7];
        if odd { odd_[s] } else { even[s] }
    };
    let mut want = vec![0; part1.len()];
    let mut s = 0;
    for top in (0..H as usize).step_by(4) {
        for col in 0..W as usize {
            for row in top..top + 4 {
                let k = row * W as usize + col;
                let mut q = index[k];
                if a1(s) && q.abs() == 1 {
                    q = -q;
                }
                let r = level(a1(s), q);
                let pull = if q.abs() <= 2 { 0.125 } else { 0.0 };
                // Δ of D-1 is half Part 1's 16.
                let x = (f64::from(r) - f64::from(r.signum()) * pull) * 8.0;
                want[k] = (x + 128.0).round() as i32;
                s = next(s, q % 2 != 0);
            }
        }
    }
    let got = decoded(&restyled(&cs, 10), None);
    assert_eq!(got, want);
    assert_ne!(got, part1);
    // Derived steps (style 9) are style 1's.
    let cs = codestream(2, Vec::new());
    assert_eq!(decoded(&restyled(&cs, 9), None).len(), part1.len());
}

#[test]
fn partial_blocks_take_the_approximate_reconstruction() {
    // Two layers: the first leaves the lowest bit-planes out, so the trellis is not walked
    // (D.4): the approximate reconstruction is Part 1's where those bits are missing.
    let cs = codestream(0, vec![0.3, f64::INFINITY]);
    let tcq = restyled(&cs, 10);
    let part1 = decoded(&cs, Some(1));
    assert_ne!(
        part1,
        decoded(&cs, None),
        "the first layer leaves bit-planes out"
    );
    let got = decoded(&tcq, Some(1));
    // Part 1's reconstruction less 128, in half steps of 8: odd where the lowest bit was
    // decoded (then cleared for TCQ), even where it was not (then the same).
    for (k, (&g, &p)) in got.iter().zip(&part1).enumerate() {
        let v = (p - 128) / 8;
        let want = if v % 2 != 0 {
            let q = ((v.abs() - 1) / 2) & !1;
            if q == 0 {
                128
            } else {
                128 + v.signum() * (2 * q + 1) * 8
            }
        } else {
            p
        };
        assert_eq!(g, want, "sample {k}: Part 1 gives {p}");
    }
}
