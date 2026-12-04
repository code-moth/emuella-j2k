// SPDX-License-Identifier: Apache-2.0
//! The encoder's Part 2 DC offsets (DCO, T.801 Annex B), variable scalar quantization
//! (Annex C), trellis coded quantization (Annex D) and gamma- and table-style non-linear point
//! transforms (Annex K): written as the decoder reads them, with Rsiz's bits.

use emuella_j2k_engine::{
    ArrayMct, DecodeParams, EncodeComponent, EncodeParams, Error, NonLinearity, decode, encode,
    parse,
};

const W: u32 = 24;
const H: u32 = 20;

fn ramp(seed: u32, bits: u32, signed: bool) -> Vec<i32> {
    let n = 1_i64 << bits;
    let lo = if signed { -(n / 2) } else { 0 };
    (0..W * H)
        .map(|i| {
            let v = i64::from((i % W) * 37 + (i / W) * 11 + seed * 7 + (i * 7919 % 13));
            (lo + v * (n / 256).max(1) % n) as i32
        })
        .collect()
}

fn inputs(planes: &[(Vec<i32>, u32, bool)]) -> Vec<EncodeComponent<'_>> {
    planes
        .iter()
        .map(|(s, precision, signed)| EncodeComponent {
            samples: s,
            precision: *precision,
            signed: *signed,
            dx: 1,
            dy: 1,
        })
        .collect()
}

fn decoded(cs: &[u8]) -> Vec<Vec<i32>> {
    decode(&parse(cs).unwrap(), &DecodeParams::default())
        .unwrap()
        .into_iter()
        .map(|p| p.data)
        .collect()
}

/// The main header's segment of `marker`, its body.
fn segment(cs: &[u8], marker: u16) -> Option<Vec<u8>> {
    let mut at = 2;
    while at + 4 <= cs.len() {
        let m = u16::from_be_bytes([cs[at], cs[at + 1]]);
        if m == 0xff90 {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        if m == marker {
            return Some(cs[at + 4..at + 2 + len].to_vec());
        }
        at += 2 + len;
    }
    None
}

fn rsiz(cs: &[u8]) -> u16 {
    u16::from_be_bytes([cs[6], cs[7]])
}

#[test]
fn dc_offsets_round_trip_losslessly() {
    let planes = [
        (ramp(0, 8, false), 8, false),
        (ramp(1, 8, false), 8, false),
        (ramp(2, 8, true), 8, true),
    ];
    let params = EncodeParams {
        width: W,
        height: H,
        levels: 2,
        mct: false,
        dc_offsets: vec![100, 10, -5],
        ..Default::default()
    };
    let cs = encode(&inputs(&planes), &params).unwrap();
    assert_eq!(rsiz(&cs), 0x8001);
    assert_eq!(
        segment(&cs, 0xff70).unwrap(),
        [1, 0, 100, 0, 10, 0xff, 0xfb]
    );
    let got = decoded(&cs);
    for (g, (p, ..)) in got.iter().zip(&planes) {
        assert_eq!(g, p);
    }
    // With the colour transform: the offsets after it, as the decoder takes them (B.1).
    let cs = encode(
        &inputs(
            &planes[..2]
                .iter()
                .chain(&planes[..1])
                .cloned()
                .collect::<Vec<_>>(),
        ),
        &EncodeParams {
            mct: true,
            dc_offsets: vec![128, 90, 140],
            ..params.clone()
        },
    )
    .unwrap();
    assert_eq!(
        decoded(&cs),
        [
            planes[0].0.clone(),
            planes[1].0.clone(),
            planes[0].0.clone()
        ]
    );
    // Past 16 bits: 32-bit floats, on 16-bit components.
    let wide = [(ramp(3, 16, false), 16, false)];
    let cs = encode(
        &inputs(&wide),
        &EncodeParams {
            width: W,
            height: H,
            levels: 2,
            guard_bits: 3,
            dc_offsets: vec![40_000],
            ..Default::default()
        },
    )
    .unwrap();
    let dco = segment(&cs, 0xff70).unwrap();
    assert_eq!(dco[0], 2);
    assert_eq!(f32::from_be_bytes(dco[1..5].try_into().unwrap()), 40_000.0);
    assert_eq!(decoded(&cs)[0], wide[0].0);
}

#[test]
fn dead_zone_adjustments_are_written_and_read() {
    let planes = [(ramp(0, 8, false), 8, false)];
    let at = |dead_zone: f32| {
        encode(
            &inputs(&planes),
            &EncodeParams {
                width: W,
                height: H,
                levels: 2,
                reversible: false,
                step: 1.0 / 64.0,
                dead_zone,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let plain = at(0.0);
    assert_eq!(rsiz(&plain), 0);
    assert_eq!(segment(&plain, 0xff5c).unwrap()[0] & 31, 2);
    let error = |cs: &[u8]| -> f64 {
        let got = &decoded(cs)[0];
        got.iter()
            .zip(&planes[0].0)
            .map(|(&a, &b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / got.len() as f64
    };
    for nz in [0.25_f32, -0.5] {
        let cs = at(nz);
        assert_eq!(rsiz(&cs), 0x8002);
        let qcd = segment(&cs, 0xff5c).unwrap();
        assert_eq!(qcd[0] & 31, 4, "style 4: one adjustment, a step a band");
        assert_eq!(i16::from_be_bytes([qcd[1], qcd[2]]), (nz * 32768.0) as i16);
        assert_eq!(qcd.len(), 3 + 2 * 7, "seven bands' steps");
        assert_ne!(decoded(&cs), decoded(&plain));
        // Still a faithful coding: within a few grey levels.
        assert!(
            error(&cs) < 4.0 * error(&plain).max(1.0),
            "nz {nz}: {}",
            error(&cs)
        );
    }
}

#[test]
fn part2_requests_out_of_reach_are_refused() {
    let planes = [(ramp(0, 8, false), 8, false), (ramp(1, 8, false), 8, false)];
    let base = EncodeParams {
        width: W,
        height: H,
        levels: 1,
        mct: false,
        ..Default::default()
    };
    let refused = |p: EncodeParams| {
        assert!(matches!(
            encode(&inputs(&planes), &p),
            Err(Error::Request(_))
        ));
    };
    refused(EncodeParams {
        dc_offsets: vec![1],
        ..base.clone()
    });
    refused(EncodeParams {
        dc_offsets: vec![1, 2],
        array_mct: Some(ArrayMct {
            matrix: vec![1.0, 0.0, 0.0, 1.0],
            offsets: vec![128.0, 128.0],
        }),
        ..base.clone()
    });
    refused(EncodeParams {
        dc_offsets: vec![1 << 25, 0],
        ..base.clone()
    });
    refused(EncodeParams {
        dead_zone: 0.5,
        ..base.clone()
    });
    refused(EncodeParams {
        reversible: false,
        dead_zone: 1.0,
        ..base
    });
}

/// The largest difference between two planes, and their mean squared difference.
fn errors(a: &[i32], b: &[i32]) -> (i32, f64) {
    let max = a
        .iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .max()
        .unwrap_or(0);
    let mse = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(x - y).powi(2))
        .sum::<f64>()
        / a.len() as f64;
    (max, mse)
}

#[test]
fn gamma_and_table_nlts_are_inverted_and_written() {
    let ramp8: Vec<i32> = (0..W * H).map(|i| (i * 255 / (W * H - 1)) as i32).collect();
    let coded = |planes: &[(Vec<i32>, u32, bool)], nlt: NonLinearity| {
        encode(
            &inputs(planes),
            &EncodeParams {
                width: W,
                height: H,
                levels: 2,
                nlt: Some(nlt),
                ..Default::default()
            },
        )
    };
    // BT.709's curve undone: the decoder's K-2 takes code values to linear light
    // (((V + 0.099) / 1.099)^(1/0.45), V / 4.5 below 0.081); the encoder makes code values.
    let gamma = NonLinearity::Gamma {
        e: 0.45,
        s: 4.5,
        t: 0.081,
        a: 1.099,
        b: 0.099,
    };
    let planes = [(ramp8.clone(), 8, false)];
    let cs = coded(&planes, gamma).unwrap();
    assert_eq!(rsiz(&cs), 0x8200);
    let nlt = segment(&cs, 0xff76).unwrap();
    assert_eq!(nlt[..4], [0xff, 0xff, 7, 1]);
    assert_eq!(nlt.len(), 4 + 15);
    // E to 16 fractional bits: 0.45 is 0x00_7333.
    assert_eq!(nlt[4..7], [0x00, 0x73, 0x33]);
    let (max, mse) = errors(&decoded(&cs)[0], &ramp8);
    assert!(max <= 2 && mse < 0.5, "gamma: {max} {mse}");
    // A rising table on unsigned samples, a falling one on signed 10-bit ones.
    let table = NonLinearity::Lut {
        dmin: 0.0,
        dmax: 1.0,
        values: vec![0.0, 0.5, 0.75, 1.0],
    };
    let cs = coded(&planes, table).unwrap();
    let nlt = segment(&cs, 0xff76).unwrap();
    assert_eq!(nlt[..6], [0xff, 0xff, 7, 2, 0, 3]);
    assert_eq!(nlt[14], 16);
    let (max, _) = errors(&decoded(&cs)[0], &ramp8);
    assert!(max <= 1, "table: {max}");
    let signed: Vec<i32> = (0..W * H)
        .map(|i| (i * 1023 / (W * H - 1)) as i32 - 512)
        .collect();
    let cs = coded(
        &[(signed.clone(), 10, true)],
        NonLinearity::Lut {
            dmin: 0.0,
            dmax: 1.0,
            values: vec![1.0, 0.3, 0.0],
        },
    )
    .unwrap();
    let (max, _) = errors(&decoded(&cs)[0], &signed);
    assert!(max <= 2, "falling table: {max}");
    // Refused: a table that turns back, E of 0, a parameter past 8 integer bits.
    for nlt in [
        NonLinearity::Lut {
            dmin: 0.0,
            dmax: 1.0,
            values: vec![0.0, 1.0, 0.5],
        },
        NonLinearity::Gamma {
            e: 0.0,
            s: 1.0,
            t: 0.0,
            a: 1.0,
            b: 0.0,
        },
        NonLinearity::Gamma {
            e: 1.0,
            s: 300.0,
            t: 0.0,
            a: 1.0,
            b: 0.0,
        },
    ] {
        assert!(matches!(coded(&planes, nlt), Err(Error::Request(_))));
    }
}

#[test]
fn trellis_coded_quantization_is_written_and_read() {
    let planes = [(ramp(0, 8, false), 8, false), (ramp(4, 8, false), 8, false)];
    let at = |tcq: bool, step: f32| {
        encode(
            &inputs(&planes),
            &EncodeParams {
                width: W,
                height: H,
                levels: 2,
                reversible: false,
                mct: false,
                step,
                tcq,
                ..Default::default()
            },
        )
        .unwrap()
    };
    for step in [1.0 / 128.0, 1.0 / 16.0] {
        let plain = at(false, step);
        let cs = at(true, step);
        assert_eq!(rsiz(&cs), 0x8004);
        assert_eq!(segment(&cs, 0xff5c).unwrap()[0] & 31, 10);
        let got = decoded(&cs);
        let back = decoded(&plain);
        for c in 0..2 {
            let (max, mse) = errors(&got[c], &planes[c].0);
            let (_, plain_mse) = errors(&back[c], &planes[c].0);
            // TCQ's union quantizers are twice as fine: no worse than Part 1's at the step.
            assert!(
                mse <= plain_mse * 1.25 + 0.25,
                "step {step}: {mse} against {plain_mse}"
            );
            assert!(
                f64::from(max) <= 4.0 + 256.0 * f64::from(step),
                "step {step}: {max}"
            );
        }
    }
    let refused = |p: EncodeParams| {
        assert!(matches!(
            encode(&inputs(&planes), &p),
            Err(Error::Request(_))
        ));
    };
    let base = EncodeParams {
        width: W,
        height: H,
        levels: 1,
        mct: false,
        tcq: true,
        ..Default::default()
    };
    refused(base.clone());
    refused(EncodeParams {
        reversible: false,
        dead_zone: 0.25,
        ..base.clone()
    });
    refused(EncodeParams {
        reversible: false,
        ht: true,
        ..base
    });
}
