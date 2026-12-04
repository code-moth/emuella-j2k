// SPDX-License-Identifier: Apache-2.0
//! Part 2's visual masking (VMS, T.801 A.3.2 and E.3): an irreversible codestream with no
//! wavelet levels (its one LL band each sample) and a VMS put in by hand with minlevel 0.
//! The expected samples are E-4 to E-6 worked here over the Part 1 decode's coefficients, in
//! raster order, with Figure E.3's causal neighbourhood.

use emuella_j2k_engine::{DecodeParams, EncodeComponent, EncodeParams, Error, decode, parse};

const W: usize = 24;
const H: usize = 16;

/// Samples within 128 ± 20, so that neither decode clamps.
fn samples() -> Vec<i32> {
    (0..(W * H) as i32)
        .map(|i| 108 + (i * 29 + i / 5 * 7) % 41)
        .collect()
}

fn codestream(reversible: bool) -> Vec<u8> {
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
            width: W as u32,
            height: H as u32,
            levels: 0,
            reversible,
            step: 1.0 / 64.0,
            code_block: (3, 3),
            ..Default::default()
        },
    )
    .unwrap()
}

/// `cs` with a VMS for every component after SIZ.
fn with_vms(cs: &[u8], body: &[u8]) -> Vec<u8> {
    let mut seg = 0xff71_u16.to_be_bytes().to_vec();
    seg.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(body);
    let end = 4 + usize::from(u16::from_be_bytes([cs[4], cs[5]]));
    [&cs[..end], &seg, &cs[end..]].concat()
}

fn vms(min_level: u8, blocks: bool, width: u8, bits: u8, a: u8, b: u8) -> Vec<u8> {
    vec![
        0xff,
        0xff,
        min_level | if blocks { 0x80 } else { 0 },
        width,
        bits,
        a,
        b,
    ]
}

fn decoded(cs: &[u8]) -> Result<Vec<i32>, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?
        .remove(0)
        .data)
}

/// The LL band's step and magnitude bit-planes, from QCD (style 2) and its guard bits.
fn step_and_mb(cs: &[u8]) -> (f64, u32) {
    let at = cs.windows(2).position(|w| w == [0xff, 0x5c]).unwrap();
    let sq = cs[at + 4];
    let v = u16::from_be_bytes([cs[at + 5], cs[at + 6]]);
    let (e, m) = (u32::from(v >> 11), f64::from(v & 0x7ff));
    // Part 1's E-3 for an 8-bit LL band (gain 1): 2^(8 - e) (1 + m / 2^11).
    let delta = 2_f64.powi(8 - e as i32) * (1.0 + m / 2048.0);
    (delta, e + u32::from(sq >> 5) - 1)
}

/// E-4 to E-6 over `z` (W by H) in raster order; `block` gives each coefficient's code-block
/// where the neighbourhood keeps within it.
fn masked(z: &[f64], delta: f64, mb: u32, v: (bool, usize, u32, f64, f64)) -> Vec<f64> {
    let (blocks, win, bits, alpha, beta) = v;
    let a = (1000.0_f64 / 128.0).powf(beta);
    let block = |k: usize| ((k % W) / 8, (k / W) / 8);
    let mut hat = vec![0.0; z.len()];
    let mut out = vec![0.0; z.len()];
    for j in 0..H {
        for i in 0..W {
            let k = j * W + i;
            let mut terms = Vec::new();
            for jj in j.saturating_sub(win)..j {
                for ii in i.saturating_sub(win)..=(i + win).min(W - 1) {
                    terms.push(jj * W + ii);
                }
            }
            for ii in i.saturating_sub(win)..i {
                terms.push(j * W + ii);
            }
            terms.retain(|&n| !blocks || block(n) == block(k));
            let weight = if terms.is_empty() {
                1.0
            } else {
                let s: f64 = terms.iter().map(|&n| f64::abs(hat[n]).powf(beta)).sum();
                1.0 + a * s / terms.len() as f64
            };
            let q = (z[k].abs() / delta).floor() as u64;
            let q = if bits >= mb {
                q
            } else {
                q >> (mb - bits) << (mb - bits)
            };
            hat[k] = (q as f64 * delta * weight).powf(1.0 / alpha);
            out[k] = z[k].signum() * (z[k].abs() * weight).powf(1.0 / alpha);
        }
    }
    out
}

#[test]
fn masking_follows_e4_to_e6() {
    let cs = codestream(false);
    let part1 = decoded(&cs).unwrap();
    let z: Vec<f64> = part1.iter().map(|&p| f64::from(p - 128)).collect();
    let (delta, mb) = step_and_mb(&cs);
    for (blocks, win, bits, a, b) in [
        (false, 2_u8, 9_u8, 90_u8, 26_u8),
        (true, 3, 3, 100, 40),
        (false, 1, 9, 128, 0),
    ] {
        let got = decoded(&with_vms(&cs, &vms(0, blocks, win, bits, a, b))).unwrap();
        let (alpha, beta) = (f64::from(a) / 128.0, f64::from(b) / 128.0);
        let want: Vec<i32> = masked(
            &z,
            delta,
            mb,
            (blocks, win.into(), bits.into(), alpha, beta),
        )
        .iter()
        .map(|x| (x + 128.0).round().clamp(0.0, 255.0) as i32)
        .collect();
        let off: Vec<i32> = got.iter().zip(&want).map(|(g, w)| (g - w).abs()).collect();
        let exact = off.iter().filter(|&&d| d == 0).count();
        assert!(
            off.iter().all(|&d| d <= 1),
            "blocks {blocks}, win {win}: {off:?}"
        );
        assert!(
            exact * 20 >= off.len() * 19,
            "blocks {blocks}, win {win}: {exact} exact"
        );
        if (a, b) == (128, 0) {
            // α 1, β 0: a = 1 and w = 2 wherever there are neighbours, so x = 2z.
            assert_ne!(got, part1);
        }
    }
    // minlevel 1 leaves the only band, the LL band, alone.
    assert_eq!(
        decoded(&with_vms(&cs, &vms(1, false, 2, 9, 90, 26))).unwrap(),
        part1
    );
}

#[test]
fn malformed_and_refused_vms() {
    let cs = codestream(false);
    let corrupt = |file: Vec<u8>, what: &str| {
        let r = decoded(&file);
        assert!(
            matches!(r, Err(Error::Corrupt(_))),
            "{what}: {:?}",
            r.map(|_| ())
        );
    };
    corrupt(with_vms(&cs, &vms(0, false, 2, 9, 0, 26)), "α zero");
    corrupt(with_vms(&cs, &vms(0, false, 9, 9, 90, 26)), "win_width 9");
    corrupt(with_vms(&cs, &vms(33, false, 2, 9, 90, 26)), "minlevel 33");
    corrupt(
        with_vms(&cs, &vms(0, false, 2, 9, 90, 26)[..6]),
        "a short VMS",
    );
    let twice = with_vms(
        &with_vms(&cs, &vms(0, false, 2, 9, 90, 26)),
        &vms(0, false, 2, 9, 90, 26),
    );
    corrupt(twice, "two VMS for all components");
    // A reversible component: not decoded.
    let r = decoded(&with_vms(&codestream(true), &vms(0, false, 2, 9, 90, 26)));
    assert!(
        matches!(r, Err(Error::Unsupported(_))),
        "{:?}",
        r.map(|_| ())
    );
}
