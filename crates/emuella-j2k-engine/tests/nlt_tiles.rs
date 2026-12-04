// SPDX-License-Identifier: Apache-2.0
//! Part 2's NLT in tile-part headers (T.801 A.3.10): a tile's own NLT outranks the main
//! header's for that tile only, per component before all components; a later tile-part may
//! not carry one; a tile's NLT may not change the depth or sign the main header's gives.

use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Error, Plane, TileParts, decode, parse,
};

const W: u32 = 16;
const H: u32 = 8;
const NLT: [u8; 2] = [0xff, 0x76];

/// A signed 8-bit ramp coded losslessly in two 8×8 tiles, side by side.
fn source() -> Vec<i32> {
    (0..(W * H) as i32).map(|i| (i * 37) % 256 - 128).collect()
}

fn codestream(tile_parts: TileParts) -> Vec<u8> {
    let plane = source();
    emuella_j2k_engine::encode(
        &[EncodeComponent {
            samples: &plane,
            precision: 8,
            signed: true,
            dx: 1,
            dy: 1,
        }],
        &EncodeParams {
            width: W,
            height: H,
            tile_size: Some((8, 8)),
            levels: 1,
            tile_parts,
            ..Default::default()
        },
    )
    .unwrap()
}

/// An NLT segment: Cnlt, BDnlt, Tnlt and its parameters.
fn nlt(c: u16, bd: u8, tnlt: u8, params: &[u8]) -> Vec<u8> {
    let mut body = c.to_be_bytes().to_vec();
    body.extend_from_slice(&[bd, tnlt]);
    body.extend_from_slice(params);
    let mut seg = NLT.to_vec();
    seg.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(&body);
    seg
}

/// `cs` with `seg` after SIZ.
fn in_main(cs: &[u8], seg: &[u8]) -> Vec<u8> {
    let end = 4 + usize::from(u16::from_be_bytes([cs[4], cs[5]]));
    [&cs[..end], seg, &cs[end..]].concat()
}

/// `cs` with `seg` in the header of tile `tile`'s tile-part `part`, its Psot grown to match.
fn in_tile(cs: &[u8], tile: u16, part: u8, seg: &[u8]) -> Vec<u8> {
    // The main header's segments, up to the first SOT.
    let mut at = 2;
    while cs[at..at + 2] != [0xff, 0x90] {
        at += 2 + usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
    }
    loop {
        assert_eq!(cs[at..at + 2], [0xff, 0x90], "a tile-part at {at}");
        let isot = u16::from_be_bytes([cs[at + 4], cs[at + 5]]);
        let psot = u32::from_be_bytes(cs[at + 6..at + 10].try_into().unwrap());
        if (isot, cs[at + 10]) == (tile, part) {
            let mut out = cs[..at + 12].to_vec();
            out[at + 6..at + 10].copy_from_slice(&(psot + seg.len() as u32).to_be_bytes());
            out.extend_from_slice(seg);
            out.extend_from_slice(&cs[at + 12..]);
            return out;
        }
        at += psot as usize;
    }
}

fn decoded(cs: &[u8]) -> Result<Plane, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?.remove(0))
}

/// Amendment 3's binary complement of an 8-bit signed sample.
fn complement(v: i32) -> i32 {
    if v < 0 { (-128 - v - 1).min(-1) } else { v }
}

/// The source with the binary complement in the tiles `on` names (left, right).
fn expected(on: [bool; 2]) -> Vec<i32> {
    source()
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            if on[(i as u32 % W / 8) as usize] {
                complement(v)
            } else {
                v
            }
        })
        .collect()
}

#[test]
fn a_tile_nlt_transforms_that_tile_alone() {
    let cs = codestream(TileParts::One);
    assert_eq!(decoded(&cs).unwrap().data, source());
    // BDnlt 0x87: signed, 8 bits, as the component; Tnlt 3 keeps them.
    let cs = in_tile(&cs, 1, 0, &nlt(0xffff, 0x87, 3, &[]));
    let plane = decoded(&cs).unwrap();
    assert_eq!(plane.data, expected([false, true]));
    assert_eq!((plane.precision, plane.signed), (8, true));
}

#[test]
fn a_tile_nlt_outranks_the_main_header() {
    let cs = in_main(&codestream(TileParts::One), &nlt(0xffff, 0x87, 3, &[]));
    assert_eq!(decoded(&cs).unwrap().data, expected([true, true]));
    // Tile 0's own NLT for component 0, type 0, undoes the main header's there.
    let left = in_tile(&cs, 0, 0, &nlt(0, 0x87, 0, &[]));
    assert_eq!(decoded(&left).unwrap().data, expected([false, true]));
    // A tile's per-component NLT outranks its all-components one.
    let both = in_tile(
        &cs,
        1,
        0,
        &[nlt(0xffff, 0x87, 0, &[]), nlt(0, 0x87, 3, &[])].concat(),
    );
    assert_eq!(decoded(&both).unwrap().data, expected([true, true]));
    let all = in_tile(&cs, 1, 0, &nlt(0xffff, 0x87, 0, &[]));
    assert_eq!(decoded(&all).unwrap().data, expected([true, false]));
}

#[test]
fn a_later_tile_part_may_not_carry_an_nlt() {
    let cs = codestream(TileParts::ByResolution);
    assert_eq!(decoded(&cs).unwrap().data, source());
    let cs = in_tile(&cs, 1, 1, &nlt(0xffff, 0x87, 3, &[]));
    assert!(
        matches!(decoded(&cs), Err(Error::Corrupt(_))),
        "{:?}",
        decoded(&cs)
    );
}

#[test]
fn a_tile_nlt_may_not_change_the_depth() {
    // A table-style NLT giving unsigned 8-bit samples in tile 1 alone (Table A.46): two
    // points less one, Dmin 0, Dmax 1, 8-bit points 0 and 255.
    let table = [0, 1, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 8, 0, 0xff];
    let cs = in_tile(
        &codestream(TileParts::One),
        1,
        0,
        &nlt(0xffff, 0x07, 2, &table),
    );
    assert!(
        matches!(decoded(&cs), Err(Error::Unsupported(_))),
        "{:?}",
        decoded(&cs)
    );
}
