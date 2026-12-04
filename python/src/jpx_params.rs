// SPDX-License-Identifier: Apache-2.0
//! `jpx_write`'s layers, composition and compositing layer extensions, read from Python
//! dicts and lists into the engine's `JpxParams`.

use ::emuella_j2k::engine;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;

/// `d[key]`, where it is given and not None.
fn get<'py>(d: &Bound<'py, PyDict>, key: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    Ok(d.get_item(key)?.filter(|v| !v.is_none()))
}

/// `d[key]` extracted, or its default.
fn field<'py, T: FromPyObjectOwned<'py>>(
    d: &Bound<'py, PyDict>,
    key: &str,
    what: &str,
) -> PyResult<Option<T>> {
    get(d, key)?
        .map(|v| {
            v.extract::<T>()
                .map_err(|_| PyTypeError::new_err(format!("{what}: `{key}` of the wrong type")))
        })
        .transpose()
}

/// Every key of `d` one of `known`: a misspelt one would be silently left out.
fn check_keys(d: &Bound<'_, PyDict>, known: &[&str], what: &str) -> PyResult<()> {
    for k in d.keys() {
        let k: String = k.extract()?;
        if !known.contains(&k.as_str()) {
            return Err(PyValueError::new_err(format!(
                "{what}: no key `{k}` (known: {})",
                known.join(", ")
            )));
        }
    }
    Ok(())
}

fn dict<'a, 'py>(v: &'a Bound<'py, PyAny>, what: &str) -> PyResult<&'a Bound<'py, PyDict>> {
    v.cast::<PyDict>()
        .map_err(|_| PyTypeError::new_err(format!("{what} is a dict")))
}

/// A pixel format by name (Table M.35bis) or code: int, mantissa, exponent, fixed:<n>,
/// float:<n>, half or single.
pub fn pixel_format(v: &Bound<'_, PyAny>) -> PyResult<engine::PixelFormat> {
    if let Ok(code) = v.extract::<u16>() {
        return engine::PixelFormat::from_code(code)
            .map_err(|e| PyValueError::new_err(e.to_string()));
    }
    let name: String = v
        .extract()
        .map_err(|_| PyTypeError::new_err("a pixel format is a name or a code"))?;
    let bits = |n: &str| -> PyResult<u16> {
        n.parse()
            .ok()
            .filter(|&b: &u16| b < 0x1000)
            .ok_or_else(|| PyValueError::new_err(format!("`{n}` is not 0 to 4095 bits")))
    };
    Ok(match name.to_ascii_lowercase().as_str() {
        "int" | "integer" => engine::PixelFormat::Integer,
        "mantissa" => engine::PixelFormat::Mantissa,
        "exponent" => engine::PixelFormat::Exponent,
        "half" => engine::PixelFormat::Float { mantissa_bits: 10 },
        "single" => engine::PixelFormat::Float { mantissa_bits: 23 },
        other => match other.split_once(':') {
            Some(("fixed", n)) => engine::PixelFormat::Fixed {
                fraction_bits: bits(n)?,
            },
            Some(("float", n)) => engine::PixelFormat::Float {
                mantissa_bits: bits(n)?,
            },
            _ => {
                return Err(PyValueError::new_err(format!(
                    "pixel format {name:?} is not int, mantissa, exponent, fixed:<n>, \
                     float:<n>, half or single"
                )));
            }
        },
    })
}

/// A layer's codestream: its number, or `(codestream, xr, yr, xo, yo)`.
fn registration(v: &Bound<'_, PyAny>) -> PyResult<engine::Registration> {
    if let Ok(codestream) = v.extract::<u16>() {
        return Ok(engine::Registration {
            codestream,
            xr: 1,
            yr: 1,
            xo: 0,
            yo: 0,
        });
    }
    let (codestream, xr, yr, xo, yo) = v.extract::<(u16, u8, u8, u8, u8)>().map_err(|_| {
        PyTypeError::new_err("a layer's codestream is its number or (codestream, xr, yr, xo, yo)")
    })?;
    Ok(engine::Registration {
        codestream,
        xr,
        yr,
        xo,
        yo,
    })
}

/// A compositing layer: `codestreams`, `grid`, `opacity` ('last', 'last-premultiplied' or a
/// chroma key's values), `channel_definitions` ((channel, type, association) triples),
/// `colour_params` ((primaries, transfer, matrix[, full_range])) and `pixel_formats`.
pub fn layer(v: &Bound<'_, PyAny>) -> PyResult<engine::JpxLayerParams> {
    let what = "a layer";
    let d = dict(v, what)?;
    check_keys(
        d,
        &[
            "codestreams",
            "grid",
            "opacity",
            "channel_definitions",
            "colour_params",
            "color_params",
            "pixel_formats",
        ],
        what,
    )?;
    let mut l = engine::JpxLayerParams::default();
    if let Some(list) = get(d, "codestreams")? {
        l.codestreams = list
            .try_iter()?
            .map(|r| registration(&r?))
            .collect::<PyResult<_>>()?;
    }
    if let Some(grid) = field(d, "grid", what)? {
        l.grid = grid;
    }
    l.opacity = match get(d, "opacity")? {
        None => None,
        Some(o) => Some(if let Ok(name) = o.extract::<String>() {
            match name.as_str() {
                "last" => engine::Opacity::Last,
                "last-premultiplied" => engine::Opacity::LastPremultiplied,
                other => {
                    return Err(PyValueError::new_err(format!(
                        "opacity {other:?} is not 'last', 'last-premultiplied' or a chroma key"
                    )));
                }
            }
        } else {
            engine::Opacity::ChromaKey(o.extract().map_err(|_| {
                PyTypeError::new_err("a chroma key is a list of one value a colour channel")
            })?)
        }),
    };
    if let Some(defs) = field(d, "channel_definitions", what)? {
        l.channel_definitions = defs;
    }
    let params = get(d, "colour_params")?.or(get(d, "color_params")?);
    if let Some(p) = params {
        let (primaries, transfer, matrix, full_range) = match p.extract::<(u16, u16, u16, bool)>() {
            Ok(t) => t,
            Err(_) => {
                let (a, b, c) = p.extract::<(u16, u16, u16)>().map_err(|_| {
                    PyTypeError::new_err(
                        "colour_params is (primaries, transfer, matrix[, full_range])",
                    )
                })?;
                (a, b, c, true)
            }
        };
        l.colour_params = Some(engine::ColourParams {
            primaries,
            transfer,
            matrix,
            full_range,
        });
    }
    if let Some(list) = get(d, "pixel_formats")? {
        l.pixel_formats = list
            .try_iter()?
            .map(|f| pixel_format(&f?))
            .collect::<PyResult<_>>()?;
    }
    Ok(l)
}

/// An instruction: any of `offset` (x, y), `size` (w, h), `life` (ticks, persist[,
/// next_use]), `crop` (x, y, w, h) and `rotation` (quarter_turns[, flip]); every instruction
/// of a set must give the same ones.
fn instruction(v: &Bound<'_, PyAny>) -> PyResult<engine::Instruction> {
    let what = "an instruction";
    let d = dict(v, what)?;
    check_keys(d, &["offset", "size", "life", "crop", "rotation"], what)?;
    let life = match get(d, "life")? {
        None => None,
        Some(l) => {
            let (ticks, persist, next_use) = match l.extract::<(u32, bool, u32)>() {
                Ok(t) => t,
                Err(_) => {
                    let (t, p) = l.extract::<(u32, bool)>().map_err(|_| {
                        PyTypeError::new_err("life is (ticks, persist[, next_use])")
                    })?;
                    (t, p, 0)
                }
            };
            Some(engine::Life {
                ticks,
                persist,
                next_use,
            })
        }
    };
    let rotation = match get(d, "rotation")? {
        None => None,
        Some(r) => {
            let (quarter_turns, flip) = match r.extract::<(u8, bool)>() {
                Ok(t) => t,
                Err(_) => (
                    r.extract::<u8>().map_err(|_| {
                        PyTypeError::new_err("rotation is quarter_turns or (quarter_turns, flip)")
                    })?,
                    false,
                ),
            };
            Some(engine::Rotation {
                quarter_turns,
                flip,
            })
        }
    };
    Ok(engine::Instruction {
        offset: field(d, "offset", what)?,
        size: field(d, "size", what)?,
        life,
        crop: field(d, "crop", what)?,
        rotation,
    })
}

/// An instruction set: `instructions`, `repeat` (REPT, 65535 without end) and `tick` (ms).
pub fn instruction_set(v: &Bound<'_, PyAny>) -> PyResult<engine::InstructionSet> {
    let what = "an instruction set";
    let d = dict(v, what)?;
    check_keys(d, &["instructions", "repeat", "tick"], what)?;
    let instructions = match get(d, "instructions")? {
        Some(list) => list
            .try_iter()?
            .map(|i| instruction(&i?))
            .collect::<PyResult<_>>()?,
        None => Vec::new(),
    };
    Ok(engine::InstructionSet {
        repeat: field(d, "repeat", what)?.unwrap_or(0),
        tick: field(d, "tick", what)?.unwrap_or(0),
        instructions,
    })
}

fn sets(v: Option<Bound<'_, PyAny>>) -> PyResult<Vec<engine::InstructionSet>> {
    match v {
        Some(list) => list.try_iter()?.map(|s| instruction_set(&s?)).collect(),
        None => Ok(Vec::new()),
    }
}

/// The composition: `width`, `height`, `loops` and `sets`.
pub fn composition(v: &Bound<'_, PyAny>) -> PyResult<engine::Composition> {
    let what = "the composition";
    let d = dict(v, what)?;
    check_keys(d, &["width", "height", "loops", "sets"], what)?;
    Ok(engine::Composition {
        width: field(d, "width", what)?
            .ok_or_else(|| PyValueError::new_err("the composition needs width"))?,
        height: field(d, "height", what)?
            .ok_or_else(|| PyValueError::new_err("the composition needs height"))?,
        loops: field(d, "loops", what)?.unwrap_or(0),
        sets: sets(get(d, "sets")?)?,
    })
}

/// A compositing layer extensions box: `repeat`, `codestreams` (a replica's), `groups`
/// (each `layers` and `sets`) and `life_start_ms`.
pub fn extension(v: &Bound<'_, PyAny>) -> PyResult<engine::JpxExtensionParams> {
    let what = "an extension";
    let d = dict(v, what)?;
    check_keys(
        d,
        &["repeat", "codestreams", "groups", "life_start_ms"],
        what,
    )?;
    let groups = match get(d, "groups")? {
        Some(list) => list
            .try_iter()?
            .map(|g| {
                let g = g?;
                let gd = dict(&g, "a group")?;
                check_keys(gd, &["layers", "sets"], "a group")?;
                let layers = match get(gd, "layers")? {
                    Some(list) => list
                        .try_iter()?
                        .map(|l| layer(&l?))
                        .collect::<PyResult<_>>()?,
                    None => Vec::new(),
                };
                Ok(engine::JpxGroupParams {
                    layers,
                    sets: sets(get(gd, "sets")?)?,
                })
            })
            .collect::<PyResult<_>>()?,
        None => Vec::new(),
    };
    Ok(engine::JpxExtensionParams {
        repeat: field(d, "repeat", what)?.unwrap_or(1),
        codestreams: field(d, "codestreams", what)?.unwrap_or(0),
        groups,
        life_start_ms: field(d, "life_start_ms", what)?,
    })
}
