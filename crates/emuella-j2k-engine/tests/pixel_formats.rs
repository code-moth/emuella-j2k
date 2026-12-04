// SPDX-License-Identifier: Apache-2.0
//! JPX pixel formats (`pxfm`, T.801 M.11.7.8) and parameterized colour (`colr` method 5,
//! M.11.7.3.4): written, read back, the samples' values worked out, and what the renderer
//! does with them.

use emuella_j2k_engine::{
    ColourParams, DecodeParams, EncodeComponent, EncodeParams, Error, JpxLayerParams, JpxParams,
    LayerColour, NonLinearity, PixelFormat, RenderOptions, decode, encode, jpx, jpx_file,
    jpx_render, jpx_scene, mantissa_exponent, parse,
};

/// A lossless codestream of `planes`, each 4 by 4, of `precision` bits, signed or not.
fn stream(planes: &[Vec<i32>], precision: u32, signed: bool, nlt: bool) -> Vec<u8> {
    let input: Vec<EncodeComponent<'_>> = planes
        .iter()
        .map(|p| EncodeComponent {
            samples: p,
            precision,
            signed,
            dx: 1,
            dy: 1,
        })
        .collect();
    let params = EncodeParams {
        width: 4,
        height: 4,
        levels: 1,
        reversible: true,
        nlt: nlt.then_some(NonLinearity::BinaryComplement),
        ..Default::default()
    };
    encode(&input, &params).unwrap()
}

fn opts() -> RenderOptions<'static> {
    RenderOptions {
        max_samples: Some(1 << 20),
        ..Default::default()
    }
}

#[test]
fn formats_read_bit_patterns() {
    let half = PixelFormat::Float { mantissa_bits: 10 };
    // IEEE 754 binary16, given as the signed 16-bit samples a decoder returns.
    for (pattern, want) in [
        (0x3c00_u16, 1.0),
        (0xc000, -2.0),
        (0x3555, 0.333_251_953_125),
        (0x0001, 2_f64.powi(-24)),
        (0x0400, 2_f64.powi(-14)),
        (0x7bff, 65504.0),
        (0x7c00, f64::INFINITY),
        (0xfc00, f64::NEG_INFINITY),
        (0x8000, -0.0),
    ] {
        let got = half.value(i64::from(pattern as i16), 16, true).unwrap();
        assert_eq!(got, want, "{pattern:#06x}");
        assert_eq!(got, f64::from(f32::from_bits(f16_to_f32_bits(pattern))));
    }
    assert!(half.value(0x7e00, 16, true).unwrap().is_nan());
    // binary32 too, unsigned samples alike.
    let single = PixelFormat::Float { mantissa_bits: 23 };
    for v in [1.5_f32, -0.15625, 3.0e38, 1.0e-40] {
        let bits = v.to_bits();
        assert_eq!(
            single.value(i64::from(bits), 32, false).unwrap(),
            f64::from(v)
        );
        assert_eq!(
            single.value(i64::from(bits as i32), 32, true).unwrap(),
            f64::from(v)
        );
    }
    // No exponent bits left: refused.
    assert!(
        PixelFormat::Float { mantissa_bits: 15 }
            .value(0, 16, true)
            .is_err()
    );

    let fixed = PixelFormat::Fixed { fraction_bits: 4 };
    assert_eq!(fixed.value(24, 8, false).unwrap(), 1.5);
    assert_eq!(fixed.value(-8, 8, true).unwrap(), -0.5);
    assert_eq!(PixelFormat::Integer.value(-3, 8, true).unwrap(), -3.0);
    assert_eq!(mantissa_exponent(3.0, 137.0), 6.0);
    assert_eq!(mantissa_exponent(128.0, 129.0), 1.0);

    // Codes: Table M.35bis, round trip, reserved values refused.
    for (code, f) in [
        (0x0000, PixelFormat::Integer),
        (0x1000, PixelFormat::Mantissa),
        (0x2000, PixelFormat::Exponent),
        (0x3007, PixelFormat::Fixed { fraction_bits: 7 }),
        (0x400a, half),
    ] {
        assert_eq!(PixelFormat::from_code(code).unwrap(), f);
        assert_eq!(f.code(), Some(code));
    }
    for code in [0x0001, 0x1001, 0x2fff, 0x5000, 0xffff] {
        assert!(matches!(
            PixelFormat::from_code(code),
            Err(Error::Unsupported(_))
        ));
    }
}

/// binary16 to binary32 bits, apart from the engine's arithmetic.
fn f16_to_f32_bits(h: u16) -> u32 {
    let sign = u32::from(h >> 15) << 31;
    let e = u32::from(h >> 10 & 0x1f);
    let m = u32::from(h & 0x3ff);
    match e {
        0 if m == 0 => sign,
        0 => {
            // Subnormal: normalize.
            let shift = m.leading_zeros() - 21;
            sign | (113 - shift) << 23 | (m << shift & 0x3ff) << 13
        }
        31 => sign | 0xff << 23 | m << 13,
        _ => sign | (e + 112) << 23 | m << 13,
    }
}

#[test]
fn half_floats_round_trip_through_a_jpx_file() {
    // Half floats stored as 16-bit signed integers with NLT type 3, which turns their sign
    // and magnitude into two's complement for coding (M.2.8).
    let values: Vec<f32> = (0..16).map(|i| (i as f32 - 7.5) * 0.37).collect();
    let patterns: Vec<i32> = values
        .iter()
        .map(|&v| i32::from(half_bits(v) as i16))
        .collect();
    let cs = stream(std::slice::from_ref(&patterns), 16, true, true);
    let params = JpxParams {
        color_spaces: vec![17],
        layers: vec![JpxLayerParams {
            pixel_formats: vec![PixelFormat::Float { mantissa_bits: 10 }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let file = jpx_file(&[&cs], &params).unwrap();
    let parsed = jpx(&file).unwrap();
    assert!(parsed.requirements.contains(&81));
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(
        scene.layers[0].pixel_formats,
        vec![(0, PixelFormat::Float { mantissa_bits: 10 })]
    );
    let plane = &decode(
        &parse(&parsed.codestreams[0].bytes).unwrap(),
        &DecodeParams::default(),
    )
    .unwrap()[0];
    assert_eq!(plane.data, patterns);
    let format = scene.layers[0].pixel_formats[0].1;
    for (&s, &v) in plane.data.iter().zip(&values) {
        let got = format.value(i64::from(s), 16, true).unwrap();
        assert_eq!(
            got,
            f64::from(f32::from_bits(f16_to_f32_bits(half_bits(v))))
        );
        assert!((got - f64::from(v)).abs() < 2e-3, "{got} for {v}");
    }
    // The renderer draws them as intensities, 1.0 full, clamped to 0 to 1.
    let drawn = jpx_render(&file, 0, &opts()).unwrap();
    let grey = &drawn.planes[0];
    let max = f64::from((1_u32 << grey.precision) - 1);
    for (&d, &v) in grey.data.iter().zip(&values) {
        let half = f64::from(f32::from_bits(f16_to_f32_bits(half_bits(v))));
        let want = (half.clamp(0.0, 1.0) * max).round();
        assert!((f64::from(d) - want).abs() <= 1.0, "{d} for {v}");
    }
    // Fixed point: 16-bit unsigned, 15 fractional bits, 1.0 at 32,768 and past it clamped.
    let fixed: Vec<i32> = (0..16).map(|i| i * 4096).collect();
    let cs = stream(std::slice::from_ref(&fixed), 16, false, false);
    let params = JpxParams {
        color_spaces: vec![17],
        layers: vec![JpxLayerParams {
            pixel_formats: vec![PixelFormat::Fixed { fraction_bits: 15 }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let drawn = jpx_render(&jpx_file(&[&cs], &params).unwrap(), 0, &opts()).unwrap();
    let grey = &drawn.planes[0];
    let max = f64::from((1_u32 << grey.precision) - 1);
    for (&d, &f) in grey.data.iter().zip(&fixed) {
        let want = (f64::from(f) / 32768.0).min(1.0) * max;
        assert!((f64::from(d) - want.round()).abs() <= 1.0, "{d} for {f}");
    }
}

/// A mantissa channel and its exponent channel, associated with the same colour, render as
/// `mantissa · 2^(exponent − 136)`.
#[test]
fn mantissa_and_exponent_channels_render() {
    let mantissa: Vec<i32> = (0..16).map(|i| i * 17).collect();
    let exponent: Vec<i32> = (0..16).map(|i| 127 + i % 3).collect();
    let cs = stream(&[mantissa.clone(), exponent.clone()], 8, false, false);
    let params = JpxParams {
        color_spaces: vec![17],
        layers: vec![JpxLayerParams {
            pixel_formats: vec![PixelFormat::Mantissa, PixelFormat::Exponent],
            channel_definitions: vec![(0, 0, 1), (1, 65_535, 1)],
            ..Default::default()
        }],
        ..Default::default()
    };
    let drawn = jpx_render(&jpx_file(&[&cs], &params).unwrap(), 0, &opts()).unwrap();
    let grey = &drawn.planes[0];
    let max = f64::from((1_u32 << grey.precision) - 1);
    for ((&d, &m), &e) in grey.data.iter().zip(&mantissa).zip(&exponent) {
        let v = mantissa_exponent(f64::from(m), f64::from(e));
        let want = (v.min(1.0) * max).round();
        assert!((f64::from(d) - want).abs() <= 1.0, "{d} for {m}, {e}");
    }
}

/// The nearest binary16 to `v`, for the values above (normal, in range).
fn half_bits(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = (b >> 16 & 0x8000) as u16;
    if v == 0.0 {
        return sign;
    }
    let e = (b >> 23 & 0xff) as i32 - 127 + 15;
    let m = b & 0x7f_ffff;
    let mut h = u32::from(sign) | (e as u32) << 10 | m >> 13;
    if m & 0x1fff > 0x1000 || (m & 0x1fff == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    h as u16
}

#[test]
fn pixel_format_boxes_are_checked() {
    let one = vec![1; 16];
    let cs = stream(&[one.clone(), one.clone(), one], 8, false, false);
    let with = |formats: Vec<PixelFormat>, defs: Vec<(u16, u16, u16)>| JpxParams {
        layers: vec![JpxLayerParams {
            pixel_formats: formats,
            channel_definitions: defs,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fixed = PixelFormat::Fixed { fraction_bits: 8 };
    // One format a channel; a float needs an exponent bit; mantissas need cdef.
    assert!(jpx_file(&[&cs], &with(vec![fixed; 2], vec![])).is_err());
    assert!(
        jpx_file(
            &[&cs],
            &with(vec![PixelFormat::Float { mantissa_bits: 7 }; 3], vec![])
        )
        .is_err()
    );
    let rgbe = vec![
        PixelFormat::Mantissa,
        PixelFormat::Mantissa,
        PixelFormat::Exponent,
    ];
    assert!(jpx_file(&[&cs], &with(rgbe.clone(), vec![])).is_err());
    let defs = vec![(0, 0, 1), (1, 0, 2), (2, 0, 0)];
    let file = jpx_file(&[&cs], &with(rgbe, defs)).unwrap();
    assert!(jpx(&file).unwrap().requirements.contains(&82));
    let file = jpx_file(&[&cs], &with(vec![fixed; 3], vec![])).unwrap();
    assert!(jpx(&file).unwrap().requirements.contains(&80));
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.layers[0].pixel_formats.len(), 3);

    // A box whose length disagrees with its count, or with a reserved format, is refused.
    let at = file.windows(4).position(|w| w == b"pxfm").unwrap();
    let mut short = file.clone();
    short[at + 5] = 4;
    assert!(matches!(jpx_scene(&short), Err(Error::Corrupt(_))));
    let mut reserved = file.clone();
    reserved[at + 8] = 0x50;
    assert!(matches!(jpx_scene(&reserved), Err(Error::Unsupported(_))));
}

#[test]
fn parameterized_colour() {
    let p = ColourParams {
        primaries: 9,
        transfer: 16,
        matrix: 9,
        full_range: false,
    };
    assert_eq!(p.to_bytes(), [0, 9, 0, 16, 0, 9, 0]);
    assert_eq!(ColourParams::parse(&p.to_bytes()).unwrap(), p);
    let full = ColourParams {
        full_range: true,
        ..p
    };
    assert_eq!(full.to_bytes()[6], 0x80);
    // Reserved bits are read past.
    assert_eq!(
        ColourParams::parse(&[0, 9, 0, 16, 0, 9, 0xff]).unwrap(),
        full
    );
    assert!(ColourParams::parse(&[0, 1, 0, 13, 0, 0]).is_err());
    let srgb = ColourParams {
        primaries: 1,
        transfer: 13,
        matrix: 0,
        full_range: true,
    };
    assert_eq!(srgb.enumerated(), Some(16));
    assert_eq!(ColourParams { matrix: 6, ..srgb }.enumerated(), Some(18));
    assert_eq!(
        ColourParams {
            full_range: false,
            ..srgb
        }
        .enumerated(),
        None
    );

    let planes: Vec<Vec<i32>> = (0..3).map(|c| vec![40 * c + 20; 16]).collect();
    let cs = stream(&planes, 8, false, false);
    let layer = |params: ColourParams| JpxParams {
        // A space the renderer does not convert, so only method 5 can make it drawable.
        color_spaces: vec![21],
        layers: vec![JpxLayerParams {
            colour_params: Some(params),
            ..Default::default()
        }],
        ..Default::default()
    };
    // sRGB by code points: drawn as sRGB, the samples as they are.
    let file = jpx_file(&[&cs], &layer(srgb)).unwrap();
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.layers[0].colour(), LayerColour::Enumerated(16));
    assert_eq!(scene.layers[0].colours.len(), 2);
    assert_eq!(scene.layers[0].colours[0][..3], [5, 1, 1]);
    let r = jpx_render(&file, 0, &opts()).unwrap();
    let first: Vec<i32> = r.planes[..3].iter().map(|p| p.data[0]).collect();
    assert_eq!(first, [20, 60, 100]);
    // Others are reported, and drawn only through a colour hook.
    let file = jpx_file(&[&cs], &layer(p)).unwrap();
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.layers[0].colour(), LayerColour::Parameterized(p));
    match jpx_render(&file, 0, &opts()) {
        Err(Error::Unsupported(m)) => assert!(m.contains("H.273"), "{m}"),
        other => panic!("{:?}", other.map(|_| ())),
    }
}
