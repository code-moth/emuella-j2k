// SPDX-License-Identifier: Apache-2.0
//! Tiled codestreams with PLT segments decode through the native multi-tile route exactly as
//! the same codestreams without them; a PLT series that does not describe its tile-part's
//! packets is refused.

use emuella_j2k::{
    ImageData, ImageViewMut, Part1DecodeWorkspace, Part1ExecutionOptions, PartialDecodeOptions,
    PlaneMut, Region, SliceSource, TileRegionRequest, TileSelection, decode_partial,
    decode_partial_info, execute_prepared_part1_decode, prepare_part1_decode,
    prepare_part1_decode_from_source,
};
use emuella_j2k_engine::{EncodeComponent, EncodeParams, encode};

const WIDTH: u32 = 131;
const HEIGHT: u32 = 99;

fn samples() -> Vec<i32> {
    (0..WIDTH * HEIGHT)
        .map(|i| ((i * 37 + i / WIDTH * 19 + 11) % 251) as i32)
        .collect()
}

/// The route's profile: grey, 8 bits, two levels, tiles of 64 by 48; with PLT or without.
fn codestream(plt: bool) -> Vec<u8> {
    let samples = samples();
    let component = [EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let params = EncodeParams {
        width: WIDTH,
        height: HEIGHT,
        levels: 2,
        tile_size: Some((64, 48)),
        plt,
        ..EncodeParams::default()
    };
    encode(&component, &params).unwrap()
}

fn planes(input: &[u8], options: &PartialDecodeOptions) -> Vec<Vec<u8>> {
    match decode_partial(input, options).unwrap().data {
        ImageData::Planes(planes) => planes,
        ImageData::Interleaved(samples) => vec![samples],
    }
}

/// The prepared route, from bytes and from a source, over `region`.
fn prepared(input: &[u8], region: Region) -> (Vec<u8>, Vec<u8>) {
    let execute = |prepared: &emuella_j2k::PreparedPart1Decode<'_>| {
        let info = prepared.info().clone();
        let component = &prepared.component_info()[0];
        let stride = component.width as usize;
        let mut samples = vec![0_u8; stride * component.height as usize];
        {
            let plane = PlaneMut::new(
                &mut samples,
                component.width,
                component.height,
                stride,
                component.sample_format,
            )
            .unwrap();
            let mut planes = [plane];
            let mut target = ImageViewMut::Planar {
                info: &info,
                planes: &mut planes,
            };
            execute_prepared_part1_decode(
                prepared,
                &mut target,
                &mut Part1DecodeWorkspace::new(),
                &Part1ExecutionOptions::default(),
            )
            .unwrap();
        }
        samples
    };
    let mut options = PartialDecodeOptions::default();
    options.region = Some(region);
    let from_bytes = execute(&prepare_part1_decode(input, &options).unwrap());
    let source = SliceSource::new(input);
    let from_source = execute(
        &prepare_part1_decode_from_source(
            &source,
            emuella_j2k::Part1ComponentDecodeRequest {
                component_indices: &[0],
                region: TileRegionRequest {
                    x: region.x,
                    y: region.y,
                    width: region.width,
                    height: region.height,
                },
                discard_levels: 0,
                max_layers: Some(1),
            },
        )
        .unwrap(),
    );
    (from_bytes, from_source)
}

#[test]
fn plt_leaves_tiled_partial_decodes_unchanged() {
    let without = codestream(false);
    let with = codestream(true);
    assert!(with.windows(2).filter(|w| *w == [0xff, 0x58]).count() >= 6);
    let all = samples();
    for region in [
        Region {
            x: 37,
            y: 21,
            width: 60,
            height: 50,
        },
        Region {
            x: 0,
            y: 0,
            width: WIDTH,
            height: HEIGHT,
        },
        Region {
            x: 120,
            y: 90,
            width: 11,
            height: 9,
        },
    ] {
        let mut options = PartialDecodeOptions::default();
        options.region = Some(region);
        let expected = planes(&without, &options);
        assert_eq!(planes(&with, &options), expected, "{region:?}");
        // Lossless: the region of the input.
        let crop: Vec<u8> = (region.y..region.y + region.height)
            .flat_map(|y| {
                let row = (y * WIDTH) as usize;
                all[row + region.x as usize..row + (region.x + region.width) as usize]
                    .iter()
                    .map(|&v| v as u8)
            })
            .collect();
        assert_eq!(expected[0], crop, "{region:?}");
        assert_eq!(
            decode_partial_info(&with, &options).unwrap(),
            decode_partial_info(&without, &options).unwrap()
        );
        let (from_bytes, from_source) = prepared(&with, region);
        assert_eq!(from_bytes, crop, "{region:?}");
        assert_eq!(from_source, crop, "{region:?}");
    }
    let mut tile = PartialDecodeOptions::default();
    tile.tile = Some(TileSelection {
        tile_x: 1,
        tile_y: 1,
    });
    assert_eq!(planes(&with, &tile), planes(&without, &tile));
}

/// Packet lengths, seven bits a byte, most significant first.
fn lengths(bytes: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut value = 0;
    for &b in bytes {
        value = (value << 7) | usize::from(b & 0x7f);
        if b & 0x80 == 0 {
            out.push(value);
            value = 0;
        }
    }
    out
}

fn encoded(lengths: &[usize]) -> Vec<u8> {
    let mut out = Vec::new();
    for &n in lengths {
        let mut groups = vec![(n & 0x7f) as u8];
        let mut rest = n >> 7;
        while rest > 0 {
            groups.push((rest & 0x7f) as u8 | 0x80);
            rest >>= 7;
        }
        out.extend(groups.iter().rev());
    }
    out
}

#[test]
fn a_plt_that_does_not_fit_its_packets_is_refused() {
    let with = codestream(true);
    let plt = with.windows(2).rposition(|w| w == [0xff, 0x58]).unwrap();
    let len = usize::from(u16::from_be_bytes([with[plt + 2], with[plt + 3]]));
    let body = plt + 5..plt + 2 + len;
    let first = lengths(&with[body.clone()]);
    assert!(first.len() >= 2 && first[1] > 1, "{first:?}");
    let mut options = PartialDecodeOptions::default();
    options.region = Some(Region {
        x: 0,
        y: 0,
        width: WIDTH,
        height: HEIGHT,
    });
    // Lengths that no longer sum to the payload, and lengths that sum to it but split the
    // packets elsewhere.
    let mut short = first.clone();
    short[0] -= 1;
    let mut moved = first.clone();
    moved[0] += 1;
    moved[1] -= 1;
    for changed in [short, moved] {
        let bytes = encoded(&changed);
        if bytes.len() != body.len() {
            continue;
        }
        let mut damaged = with.clone();
        damaged[body.clone()].copy_from_slice(&bytes);
        // With the `general` feature the engine decodes what the native route refuses (it
        // reads no PLT), so only the route's refusal is asked of it.
        if !cfg!(feature = "general") {
            assert!(decode_partial(&damaged, &options).is_err(), "{changed:?}");
        }
        assert!(
            prepare_part1_decode(&damaged, &options).is_err(),
            "{changed:?}"
        );
    }
}
