// SPDX-License-Identifier: Apache-2.0
//! The JavaScript bindings: `decode`, `decodeToImageData`, `info`, `encode` and `jpxWrite`.
//!
//! Options are plain objects; a missing or `undefined` field takes its default. Failures are
//! thrown as `Error`s carrying the decoder's or encoder's message. On targets other than
//! WebAssembly these compile but must not be called.

use js_sys::{Array, Object, Reflect, Uint8Array, Uint8ClampedArray, Uint16Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::{DecodeOptions, EncodeOptions, Image, Pixels, Samples};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(message: &str);
}

/// Reports a panic's message on the console before the module traps.
#[wasm_bindgen(start)]
pub fn start() {
    std::panic::set_hook(Box::new(|p| console_error(&format!("emuella-j2k: {p}"))));
}

fn field(options: &JsValue, name: &str) -> Result<Option<JsValue>, JsError> {
    if options.is_undefined() || options.is_null() {
        return Ok(None);
    }
    if !options.is_object() {
        return Err(JsError::new("options must be an object"));
    }
    let v = Reflect::get(options, &JsValue::from_str(name))
        .map_err(|_| JsError::new(&format!("cannot read option {name}")))?;
    Ok((!v.is_undefined() && !v.is_null()).then_some(v))
}

fn number(options: &JsValue, name: &str) -> Result<Option<f64>, JsError> {
    match field(options, name)? {
        None => Ok(None),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| JsError::new(&format!("option {name} must be a number"))),
    }
}

fn whole(options: &JsValue, name: &str, max: f64) -> Result<Option<u64>, JsError> {
    match number(options, name)? {
        None => Ok(None),
        Some(v) if v >= 0.0 && v <= max && v.fract() == 0.0 => Ok(Some(v as u64)),
        Some(v) => Err(JsError::new(&format!(
            "option {name} must be a whole number from 0 to {max}, not {v}"
        ))),
    }
}

fn flag(options: &JsValue, name: &str, default: bool) -> Result<bool, JsError> {
    match field(options, name)? {
        None => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| JsError::new(&format!("option {name} must be true or false"))),
    }
}

fn numbers(options: &JsValue, name: &str) -> Result<Option<Vec<f64>>, JsError> {
    let Some(v) = field(options, name)? else {
        return Ok(None);
    };
    if !Array::is_array(&v) {
        return Err(JsError::new(&format!("option {name} must be an array")));
    }
    Array::from(&v)
        .iter()
        .map(|x| {
            x.as_f64()
                .ok_or_else(|| JsError::new(&format!("option {name} must hold numbers")))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn rect(options: &JsValue, name: &str, n: usize) -> Result<Option<Vec<u32>>, JsError> {
    let Some(v) = numbers(options, name)? else {
        return Ok(None);
    };
    if v.len() != n
        || v.iter()
            .any(|&x| !(0.0..=f64::from(u32::MAX)).contains(&x) || x.fract() != 0.0)
    {
        return Err(JsError::new(&format!(
            "option {name} must be {n} whole numbers"
        )));
    }
    Ok(Some(v.into_iter().map(|x| x as u32).collect()))
}

fn decode_options(options: &JsValue) -> Result<DecodeOptions, JsError> {
    let area = rect(options, "area", 4)?.map(|a| (a[0], a[1], a[2], a[3]));
    let components =
        numbers(options, "components")?.map(|c| c.into_iter().map(|x| x as usize).collect());
    Ok(DecodeOptions {
        reduce: whole(options, "reduce", 32.0)?.unwrap_or(0) as u32,
        layers: whole(options, "layers", 65535.0)?.map(|l| l as u16),
        area,
        components,
        index: whole(options, "index", 1e9)?.map(|i| i as usize),
        field: whole(options, "field", 2.0)?.map(|f| f as u8),
        raw: flag(options, "raw", false)?,
        max_samples: whole(options, "maxSamples", 9e15)?,
    })
}

fn set(o: &Object, name: &str, v: impl Into<JsValue>) -> Result<(), JsError> {
    Reflect::set(o, &JsValue::from_str(name), &v.into())
        .map(|_| ())
        .map_err(|_| JsError::new("cannot build the result"))
}

fn image_object(image: Image) -> Result<Object, JsError> {
    let o = Object::new();
    set(&o, "width", image.width)?;
    set(&o, "height", image.height)?;
    set(&o, "channels", image.channels as u32)?;
    set(&o, "bitDepth", image.bit_depth())?;
    let precisions: Array = image.precisions.iter().map(|&p| JsValue::from(p)).collect();
    set(&o, "precisions", precisions)?;
    let signed: Array = image.signed.iter().map(|&s| JsValue::from(s)).collect();
    set(&o, "signed", signed)?;
    set(
        &o,
        "colorSpace",
        image.color_space.map_or(JsValue::NULL, JsValue::from),
    )?;
    set(
        &o,
        "alpha",
        image
            .alpha
            .map_or(JsValue::NULL, |a| JsValue::from(a as u32)),
    )?;
    let data: JsValue = match &image.samples {
        Samples::U8(s) => Uint8Array::from(s.as_slice()).into(),
        Samples::U16(s) => Uint16Array::from(s.as_slice()).into(),
        Samples::I32(s) => js_sys::Int32Array::from(s.as_slice()).into(),
    };
    set(&o, "data", data)?;
    Ok(o)
}

/// Decode a codestream or a JP2, JPH, JPX or MJ2 file to
/// `{ width, height, channels, bitDepth, precisions, signed, colorSpace, alpha, data }`, its
/// channels interleaved in `data`: a `Uint8Array` where every channel is unsigned and of at
/// most 8 bits, a `Uint16Array` up to 16, an `Int32Array` otherwise.
///
/// Options: `reduce`, `layers`, `area` (`[x0, y0, x1, y1]` at full resolution), `components`,
/// `index` (JPX codestream or MJ2 frame), `field` (MJ2: of a frame of two fields, decode
/// only the one stored first, 1, or second, 2; by default the two are woven into the frame),
/// `raw` (no JP2 palette or channel definitions) and `maxSamples` (64 Mi by default; 0 for
/// no limit).
#[wasm_bindgen]
pub fn decode(bytes: &[u8], options: JsValue) -> Result<Object, JsError> {
    let options = decode_options(&options)?;
    let image = crate::decode(bytes, &options).map_err(|e| JsError::new(&e))?;
    image_object(image)
}

/// [`decode`] shown as 8-bit RGBA: an `ImageData` where the global `ImageData` exists (in a
/// page or a worker), else `{ width, height, data: Uint8ClampedArray }`.
#[wasm_bindgen(js_name = decodeToImageData)]
pub fn decode_to_image_data(bytes: &[u8], options: JsValue) -> Result<JsValue, JsError> {
    let options = decode_options(&options)?;
    let image = crate::decode(bytes, &options).map_err(|e| JsError::new(&e))?;
    let rgba = crate::to_rgba8(&image);
    let data = Uint8ClampedArray::from(rgba.as_slice());
    let constructor = Reflect::get(&js_sys::global(), &JsValue::from_str("ImageData"))
        .ok()
        .and_then(|c| c.dyn_into::<js_sys::Function>().ok());
    if let Some(constructor) = constructor {
        let args = Array::of3(&data, &image.width.into(), &image.height.into());
        if let Ok(v) = Reflect::construct(&constructor, &args) {
            return Ok(v);
        }
    }
    let o = Object::new();
    set(&o, "width", image.width)?;
    set(&o, "height", image.height)?;
    set(&o, "data", data)?;
    Ok(o.into())
}

/// Describe a file: its kind, the image and tile geometry, the components, the main coding
/// style (layers, levels, progression, reversible, HTJ2K) and its JP2 header. Option `index`
/// picks a JPX codestream or an MJ2 frame.
#[wasm_bindgen]
pub fn info(bytes: &[u8], options: JsValue) -> Result<JsValue, JsError> {
    let index = whole(&options, "index", 1e9)?.map(|i| i as usize);
    let json = crate::info_json(bytes, index).map_err(|e| JsError::new(&e))?;
    js_sys::JSON::parse(&json).map_err(|_| JsError::new("cannot build the description"))
}

/// Encode interleaved samples, a `Uint8Array`, `Uint8ClampedArray` (an `ImageData`'s data) or
/// `Uint16Array`, `width` by `height`, to a JP2 or JPH file (or a codestream).
///
/// Options: `channels` (from the length by default), `bitDepth`, `alpha` (keep the opacity
/// channel of two or four: `true` or `"straight"`, or `"premultiplied"` where the colours are
/// multiplied by it, as the file then says; `false`, the default, drops it), `lossless` (true), `step` (the 9-7 step as a
/// fraction of the range), `ht`, `levels`, `layers` (bits per pixel, rising), `psnr`
/// (decibels, rising), `jp2` (true), `progression` (`"LRCP"`...), `tileSize` (`[w, h]`),
/// `codeBlock` (`[xcb, ycb]` exponents), `mct` (true) and `comment`. Code-block style and Part 2:
/// `codeBlockStyle` (`"bypass,reset"`...), `decomposition` (each level's split, finest first;
/// sets the levels), `subLevels` (each level's most sub-levels) with `subLevelSplits`,
/// `kernel` (`"rev53"`, `"irv53"`, `"irv97"`), `arrayMct` (a decoding matrix, row by row,
/// with `lossless: false`) with `arrayMctOffsets`, `nlt` (`"binary-complement"`) and
/// `bypassExtension` (1 to 3, with bypass).
#[wasm_bindgen]
pub fn encode(
    pixels: JsValue,
    width: u32,
    height: u32,
    options: JsValue,
) -> Result<Uint8Array, JsError> {
    let mut o = EncodeOptions {
        channels: whole(&options, "channels", 16384.0)?.map(|c| c as usize),
        bit_depth: whole(&options, "bitDepth", 16.0)?.map(|b| b as u32),
        alpha: false,
        lossless: flag(&options, "lossless", true)?,
        step: number(&options, "step")?.map(|s| s as f32),
        ht: flag(&options, "ht", false)?,
        levels: whole(&options, "levels", 32.0)?.map(|l| l as u8),
        layers: numbers(&options, "layers")?.unwrap_or_default(),
        psnr: numbers(&options, "psnr")?.unwrap_or_default(),
        jp2: flag(&options, "jp2", true)?,
        tile_size: rect(&options, "tileSize", 2)?.map(|t| (t[0], t[1])),
        code_block: rect(&options, "codeBlock", 2)?.map(|c| (c[0] as u8, c[1] as u8)),
        mct: flag(&options, "mct", true)?,
        ..EncodeOptions::default()
    };
    if let Some(a) = field(&options, "alpha")? {
        (o.alpha, o.premultiplied) = match (a.as_bool(), a.as_string().as_deref()) {
            (Some(keep), _) => (keep, false),
            (_, Some("straight")) => (true, false),
            (_, Some("premultiplied")) => (true, true),
            (_, Some("none" | "drop")) => (false, false),
            _ => {
                return Err(JsError::new(
                    "option alpha must be true, false, \"straight\" or \"premultiplied\"",
                ));
            }
        };
    }
    if let Some(p) = field(&options, "progression")? {
        let p = p
            .as_string()
            .ok_or_else(|| JsError::new("option progression must be a string"))?;
        o.progression = crate::progression(&p).map_err(|e| JsError::new(&e))?;
    }
    let text = |name: &str| -> Result<Option<String>, JsError> {
        field(&options, name)?
            .map(|v| {
                v.as_string()
                    .ok_or_else(|| JsError::new(&format!("option {name} must be a string")))
            })
            .transpose()
    };
    let bytes = |name: &str| -> Result<Vec<u8>, JsError> {
        numbers(&options, name)?
            .unwrap_or_default()
            .into_iter()
            .map(|v| {
                if (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
                    Ok(v as u8)
                } else {
                    Err(JsError::new(&format!(
                        "option {name} holds {v}, not 0 to 255"
                    )))
                }
            })
            .collect()
    };
    o.code_block_style = text("codeBlockStyle")?;
    o.decomposition = bytes("decomposition")?;
    let most = bytes("subLevels")?;
    let splits = bytes("subLevelSplits")?;
    if !most.is_empty() {
        o.sub_levels = Some(emuella_j2k_engine::SubLevels { most, splits });
    } else if !splits.is_empty() {
        return Err(JsError::new("option subLevelSplits needs subLevels"));
    }
    o.kernel = text("kernel")?;
    if let Some(matrix) = numbers(&options, "arrayMct")? {
        let offsets = numbers(&options, "arrayMctOffsets")?.unwrap_or_default();
        o.array_mct = Some((
            matrix.into_iter().map(|v| v as f32).collect(),
            offsets.into_iter().map(|v| v as f32).collect(),
        ));
    }
    let nlt_params = numbers(&options, "nltParams")?.unwrap_or_default();
    o.nlt = match text("nlt")?.as_deref() {
        None | Some("none") => None,
        Some("binary-complement") => Some(emuella_j2k_engine::NonLinearity::BinaryComplement),
        Some("gamma") => match nlt_params[..] {
            [e, s, t, a, b] => Some(emuella_j2k_engine::NonLinearity::Gamma { e, s, t, a, b }),
            _ => {
                return Err(JsError::new(
                    "option nlt gamma takes nltParams [E, S, T, A, B]",
                ));
            }
        },
        Some("table") => match &nlt_params[..] {
            [dmin, dmax, values @ ..] => Some(emuella_j2k_engine::NonLinearity::Lut {
                dmin: *dmin,
                dmax: *dmax,
                values: values.to_vec(),
            }),
            _ => {
                return Err(JsError::new(
                    "option nlt table takes nltParams [dmin, dmax, ...values]",
                ));
            }
        },
        Some(other) => {
            return Err(JsError::new(&format!(
                "option nlt {other} is not \"binary-complement\", \"gamma\" or \"table\""
            )));
        }
    };
    o.tcq = field(&options, "tcq")?.is_some_and(|v| v.is_truthy());
    o.bypass_extension = whole(&options, "bypassExtension", 3.0)?.unwrap_or(0) as u8;
    if let Some(offsets) = numbers(&options, "dcOffsets")? {
        o.dc_offsets = offsets
            .into_iter()
            .map(|v| {
                if v.fract() == 0.0 && v.abs() <= f64::from(1 << 24) {
                    Ok(v as i32)
                } else {
                    Err(JsError::new(
                        "option dcOffsets must be whole numbers up to 2^24",
                    ))
                }
            })
            .collect::<Result<_, _>>()?;
    }
    o.dead_zone = number(&options, "deadZone")?.unwrap_or(0.0) as f32;
    if let Some(c) = field(&options, "comment")? {
        o.comment = Some(
            c.as_string()
                .ok_or_else(|| JsError::new("option comment must be a string"))?,
        );
    }
    let out = if let Some(a) = pixels.dyn_ref::<Uint16Array>() {
        crate::encode(Pixels::U16(&a.to_vec()), width, height, &o)
    } else if let Some(a) = pixels.dyn_ref::<Uint8Array>() {
        crate::encode(Pixels::U8(&a.to_vec()), width, height, &o)
    } else if let Some(a) = pixels.dyn_ref::<Uint8ClampedArray>() {
        crate::encode(Pixels::U8(&a.to_vec()), width, height, &o)
    } else {
        return Err(JsError::new(
            "pixels must be a Uint8Array, Uint8ClampedArray or Uint16Array",
        ));
    };
    out.map(|bytes| Uint8Array::from(bytes.as_slice()))
        .map_err(|e| JsError::new(&e))
}

/// The objects of option `name`, an array of them.
fn objects(options: &JsValue, name: &str) -> Result<Vec<JsValue>, JsError> {
    match field(options, name)? {
        None => Ok(Vec::new()),
        Some(v) if Array::is_array(&v) => Ok(Array::from(&v).iter().collect()),
        Some(_) => Err(JsError::new(&format!("option {name} must be an array"))),
    }
}

/// `n` whole numbers of at most `max` each, from option `name`.
fn wholes(options: &JsValue, name: &str, n: usize, max: f64) -> Result<Option<Vec<u32>>, JsError> {
    let Some(v) = numbers(options, name)? else {
        return Ok(None);
    };
    if v.len() != n
        || v.iter()
            .any(|&x| !(0.0..=max).contains(&x) || x.fract() != 0.0)
    {
        return Err(JsError::new(&format!(
            "option {name} must be {n} whole numbers up to {max}"
        )));
    }
    Ok(Some(v.into_iter().map(|x| x as u32).collect()))
}

fn jpx_layer(l: &JsValue) -> Result<emuella_j2k_engine::JpxLayerParams, JsError> {
    use emuella_j2k_engine::{ColourParams, JpxLayerParams, Opacity, Registration};
    let mut out = JpxLayerParams::default();
    for r in objects(l, "codestreams")? {
        out.codestreams.push(if let Some(n) = r.as_f64() {
            if !(0.0..=65535.0).contains(&n) || n.fract() != 0.0 {
                return Err(JsError::new("a layer's codestream must be 0 to 65535"));
            }
            Registration {
                codestream: n as u16,
                xr: 1,
                yr: 1,
                xo: 0,
                yo: 0,
            }
        } else {
            let at = |k: &str, max: f64, default: u64| -> Result<u64, JsError> {
                Ok(whole(&r, k, max)?.unwrap_or(default))
            };
            Registration {
                codestream: whole(&r, "codestream", 65535.0)?
                    .ok_or_else(|| JsError::new("a registration needs codestream"))?
                    as u16,
                xr: at("xr", 255.0, 1)? as u8,
                yr: at("yr", 255.0, 1)? as u8,
                xo: at("xo", 255.0, 0)? as u8,
                yo: at("yo", 255.0, 0)? as u8,
            }
        });
    }
    if let Some(g) = wholes(l, "grid", 2, 65535.0)? {
        out.grid = (g[0] as u16, g[1] as u16);
    }
    out.opacity = match field(l, "opacity")? {
        None => None,
        Some(o) => Some(match o.as_string().as_deref() {
            Some("last") => Opacity::Last,
            Some("last-premultiplied") => Opacity::LastPremultiplied,
            Some(other) => {
                return Err(JsError::new(&format!(
                    "opacity {other} is not \"last\", \"last-premultiplied\" or a chroma key"
                )));
            }
            None => Opacity::ChromaKey(
                numbers(l, "opacity")?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|v| v as i64)
                    .collect(),
            ),
        }),
    };
    for d in objects(l, "channelDefinitions")? {
        let t: Vec<f64> = if Array::is_array(&d) {
            Array::from(&d).iter().filter_map(|x| x.as_f64()).collect()
        } else {
            Vec::new()
        };
        if t.len() != 3 || t.iter().any(|&x| !(0.0..=65535.0).contains(&x)) {
            return Err(JsError::new(
                "a channel definition is [channel, type, association]",
            ));
        }
        out.channel_definitions
            .push((t[0] as u16, t[1] as u16, t[2] as u16));
    }
    if let Some(p) = field(l, "colourParams")?.or(field(l, "colorParams")?) {
        out.colour_params = Some(ColourParams {
            primaries: whole(&p, "primaries", 65535.0)?.unwrap_or(2) as u16,
            transfer: whole(&p, "transfer", 65535.0)?.unwrap_or(2) as u16,
            matrix: whole(&p, "matrix", 65535.0)?.unwrap_or(2) as u16,
            full_range: flag(&p, "fullRange", true)?,
        });
    }
    for f in objects(l, "pixelFormats")? {
        let name = f
            .as_string()
            .ok_or_else(|| JsError::new("a pixel format is a name"))?;
        out.pixel_formats
            .push(crate::pixel_format(&name).map_err(|e| JsError::new(&e))?);
    }
    Ok(out)
}

fn jpx_sets(o: &JsValue) -> Result<Vec<emuella_j2k_engine::InstructionSet>, JsError> {
    use emuella_j2k_engine::{Instruction, InstructionSet, Life, Rotation};
    objects(o, "sets")?
        .iter()
        .map(|s| {
            let instructions = objects(s, "instructions")?
                .iter()
                .map(|i| {
                    let pair = |k: &str| -> Result<Option<(u32, u32)>, JsError> {
                        Ok(wholes(i, k, 2, f64::from(u32::MAX))?.map(|v| (v[0], v[1])))
                    };
                    let life = match field(i, "life")? {
                        None => None,
                        Some(l) => Some(Life {
                            ticks: whole(&l, "ticks", f64::from(Life::FOREVER))?.unwrap_or(0)
                                as u32,
                            persist: flag(&l, "persist", false)?,
                            next_use: whole(&l, "nextUse", f64::from(u32::MAX))?.unwrap_or(0)
                                as u32,
                        }),
                    };
                    let rotation = match field(i, "rotation")? {
                        None => None,
                        Some(r) => Some(Rotation {
                            quarter_turns: whole(&r, "quarterTurns", 3.0)?.unwrap_or(0) as u8,
                            flip: flag(&r, "flip", false)?,
                        }),
                    };
                    Ok(Instruction {
                        offset: pair("offset")?,
                        size: pair("size")?,
                        life,
                        crop: wholes(i, "crop", 4, f64::from(u32::MAX))?
                            .map(|v| (v[0], v[1], v[2], v[3])),
                        rotation,
                    })
                })
                .collect::<Result<Vec<_>, JsError>>()?;
            Ok(InstructionSet {
                repeat: whole(s, "repeat", 65535.0)?.unwrap_or(0) as u16,
                tick: whole(s, "tick", f64::from(u32::MAX))?.unwrap_or(0) as u32,
                instructions,
            })
        })
        .collect()
}

/// Write `codestreams` (an array of `Uint8Array`s) into a JPX file. Options: `colorSpaces`
/// (enumerated, one a layer), `fragmentSize`, `layers` (each `codestreams` — numbers or
/// `{codestream, xr, yr, xo, yo}` — `grid`, `opacity` (`"last"`, `"last-premultiplied"` or
/// a chroma key's values), `channelDefinitions` (`[channel, type, association]`s),
/// `colourParams` (`{primaries, transfer, matrix, fullRange}`) and `pixelFormats` (names)),
/// `composition` (`{width, height, loops, sets}`, each set `{repeat, tick, instructions}`,
/// each instruction any of `offset`, `size`, `life` (`{ticks, persist, nextUse}`), `crop`
/// and `rotation` (`{quarterTurns, flip}`)), `extensions` (each `{repeat, codestreams,
/// groups, lifeStartMs}`, each group `{layers, sets}`) and `multipleCodestreams`.
#[wasm_bindgen(js_name = jpxWrite)]
pub fn jpx_write(codestreams: Array, options: JsValue) -> Result<Uint8Array, JsError> {
    use emuella_j2k_engine::{Composition, JpxExtensionParams, JpxGroupParams, JpxParams};
    let streams: Vec<Vec<u8>> = codestreams
        .iter()
        .map(|c| {
            c.dyn_into::<Uint8Array>()
                .map(|a| a.to_vec())
                .map_err(|_| JsError::new("codestreams must be Uint8Arrays"))
        })
        .collect::<Result<_, _>>()?;
    let composition = match field(&options, "composition")? {
        None => None,
        Some(c) => Some(Composition {
            width: whole(&c, "width", f64::from(u32::MAX))?
                .ok_or_else(|| JsError::new("the composition needs width"))?
                as u32,
            height: whole(&c, "height", f64::from(u32::MAX))?
                .ok_or_else(|| JsError::new("the composition needs height"))?
                as u32,
            loops: whole(&c, "loops", 255.0)?.unwrap_or(0) as u8,
            sets: jpx_sets(&c)?,
        }),
    };
    let extensions = objects(&options, "extensions")?
        .iter()
        .map(|x| {
            let groups = objects(x, "groups")?
                .iter()
                .map(|g| {
                    Ok(JpxGroupParams {
                        layers: objects(g, "layers")?
                            .iter()
                            .map(jpx_layer)
                            .collect::<Result<_, JsError>>()?,
                        sets: jpx_sets(g)?,
                    })
                })
                .collect::<Result<_, JsError>>()?;
            Ok(JpxExtensionParams {
                repeat: whole(x, "repeat", f64::from(u32::MAX))?.unwrap_or(1) as u32,
                codestreams: whole(x, "codestreams", 65535.0)?.unwrap_or(0) as usize,
                groups,
                life_start_ms: whole(x, "lifeStartMs", f64::from(u32::MAX))?.map(|v| v as u32),
            })
        })
        .collect::<Result<_, JsError>>()?;
    let params = JpxParams {
        color_spaces: numbers(&options, "colorSpaces")?
            .unwrap_or_default()
            .into_iter()
            .map(|v| v as u32)
            .collect(),
        fragment_size: whole(&options, "fragmentSize", 1e12)?.map(|v| v as usize),
        layers: objects(&options, "layers")?
            .iter()
            .map(jpx_layer)
            .collect::<Result<_, JsError>>()?,
        composition,
        extensions,
        multiple_codestreams: flag(&options, "multipleCodestreams", false)?,
    };
    let refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
    let out = crate::jpx_write(&refs, &params).map_err(|e| JsError::new(&e))?;
    Ok(Uint8Array::from(&out[..]))
}
