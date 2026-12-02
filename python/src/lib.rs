// SPDX-License-Identifier: Apache-2.0
//! Python bindings for emuella-j2k: decode, inspect and encode JPEG 2000 and HTJ2K, bare or in
//! JP2, JPH, JPX and Motion JPEG 2000 files, through the general engine
//! (`emuella_j2k::engine`). Samples go to and from numpy arrays; the GIL is released while
//! the engine works.

use std::borrow::Cow;
use std::ops::Deref;

use ::emuella_j2k::engine::{self, Error, Jp2Info, Plane};
use numpy::ndarray::{ArrayD, ArrayViewD, Axis, IxDyn};
use numpy::{
    Element, IntoPyArray, PyArrayDescrMethods, PyArrayDyn, PyArrayMethods, PyUntypedArray,
    PyUntypedArrayMethods,
};
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyDict, PyList, PyMemoryView, PyString, PyTuple};

create_exception!(
    emuella_j2k,
    J2kError,
    PyException,
    "Any failure of the codec."
);
create_exception!(
    emuella_j2k,
    CorruptError,
    J2kError,
    "The data breaks the standard."
);
create_exception!(
    emuella_j2k,
    TruncatedError,
    CorruptError,
    "The data ends before what its markers say it holds."
);
create_exception!(
    emuella_j2k,
    UnsupportedError,
    J2kError,
    "Something the standard allows that the codec does not handle."
);
create_exception!(
    emuella_j2k,
    LimitError,
    J2kError,
    "The work would pass a limit the caller set, or need more memory than can be had."
);
create_exception!(
    emuella_j2k,
    RequestError,
    J2kError,
    "The request cannot be served: an area outside the image, a codestream the file lacks."
);

fn py_err(e: Error) -> PyErr {
    match e {
        Error::Truncated(m) => TruncatedError::new_err(m),
        Error::Corrupt(m) => CorruptError::new_err(m),
        Error::Unsupported(m) => UnsupportedError::new_err(m),
        Error::Limit(m) => LimitError::new_err(m),
        Error::Request(m) => RequestError::new_err(m),
        Error::Stopped => J2kError::new_err("stopped"),
    }
}

fn request<T>(m: impl Into<String>) -> Result<T, Error> {
    Err(Error::Request(m.into()))
}

/// Input bytes: borrowed from an immutable `bytes` object, else copied out of a buffer or
/// read from a path.
enum Input<'a> {
    Borrowed(&'a [u8]),
    Owned(Vec<u8>),
}

impl Deref for Input<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(b) => b,
            Self::Owned(v) => v,
        }
    }
}

fn input<'a>(obj: &'a Bound<'_, PyAny>) -> PyResult<Input<'a>> {
    if let Ok(bytes) = obj.cast::<PyBytes>() {
        return Ok(Input::Borrowed(bytes.as_bytes()));
    }
    if let Ok(array) = obj.cast::<PyByteArray>() {
        return Ok(Input::Owned(array.to_vec()));
    }
    if obj.is_instance_of::<PyString>() || obj.hasattr("__fspath__")? {
        let path = obj.extract::<std::path::PathBuf>()?;
        return Ok(Input::Owned(obj.py().detach(|| std::fs::read(path))?));
    }
    // Any other buffer (memoryview, array.array, a numpy array), copied as raw bytes.
    let view = PyMemoryView::from(obj).map_err(|_| {
        PyTypeError::new_err("expected bytes, bytearray, memoryview (or another buffer), or a path")
    })?;
    let bytes = view.call_method0("tobytes")?;
    Ok(Input::Owned(bytes.cast::<PyBytes>()?.as_bytes().to_vec()))
}

fn threads(threads: Option<usize>) -> usize {
    threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

const SIGNATURE: &[u8] = &[0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];

/// One codestream chosen from a file, and what the file says of it.
struct Selected<'a> {
    bytes: Cow<'a, [u8]>,
    jp2: Option<Jp2Info>,
    format: String,
    /// The file's codestreams (JPX), or frames (MJ2).
    count: usize,
    timescale: Option<u32>,
    /// An MJ2 frame's second field, to weave with the first, and whether the first holds the
    /// top line.
    second: Option<(&'a [u8], bool)>,
}

fn brand(input: &[u8]) -> Option<&[u8]> {
    (input.len() >= 24 && &input[16..20] == b"ftyp").then(|| &input[20..24])
}

/// Codestream `codestream` of a JPX file, or frame `frame` of an MJ2 file's first Motion
/// JPEG 2000 track (or of `track`): both its fields where it has two and no `field` is
/// asked (1 or 2; or `codestream` 1, the second).
fn select(
    input: &[u8],
    codestream: usize,
    frame: usize,
    track: Option<usize>,
    field: Option<u8>,
) -> Result<Selected<'_>, Error> {
    if engine::is_mj2(input) {
        let mj2 = match track {
            Some(t) => engine::mj2_track_frames(input, t)?,
            None => engine::mj2_frames(input)?,
        };
        let count = mj2.frames.len();
        let Some(f) = mj2.frames.get(frame) else {
            return request(format!("frame {frame} of {count}"));
        };
        let (bytes, second) = match (field, codestream, f.second_field) {
            (Some(1) | None, 0, None) => (f.codestream, None),
            (None, 0, Some(s)) => (f.codestream, Some((s, mj2.top_stored_first()))),
            (Some(1), 0, Some(_)) => (f.codestream, None),
            (Some(2), 0, Some(s)) | (None, 1, Some(s)) => (s, None),
            (Some(2), 0, None) => return request("field 2 of a frame of one field"),
            (Some(f), 0, _) => return request(format!("field {f}: 1 or 2")),
            _ => return request(format!("codestream {codestream} of an MJ2 frame")),
        };
        return Ok(Selected {
            bytes: Cow::Borrowed(bytes),
            jp2: Some(mj2.info),
            format: "mj2".into(),
            count,
            timescale: Some(mj2.timescale),
            second,
        });
    }
    if frame != 0 || track.is_some() || field.is_some() {
        return request("frame, track and field are for Motion JPEG 2000 files");
    }
    if input.starts_with(SIGNATURE) {
        let format = match brand(input) {
            Some(b"jp2 ") => "jp2".to_string(),
            Some(b"jph ") => "jph".to_string(),
            Some(b"jpx ") => "jpx".to_string(),
            Some(b) => String::from_utf8_lossy(b).trim().to_lowercase(),
            None => "jp2".to_string(),
        };
        if format != "jpx" && codestream == 0 {
            let (bytes, jp2) = engine::codestream_of(input)?;
            return Ok(Selected {
                bytes: Cow::Borrowed(bytes),
                jp2,
                format,
                count: 1,
                timescale: None,
                second: None,
            });
        }
        let file = engine::jpx(input)?;
        let count = file.codestreams.len();
        let Some(chosen) = file.codestreams.into_iter().nth(codestream) else {
            return request(format!("codestream {codestream} of {count}"));
        };
        return Ok(Selected {
            bytes: chosen.bytes,
            jp2: Some(chosen.info),
            format,
            count,
            timescale: None,
            second: None,
        });
    }
    if codestream != 0 {
        return request("a bare codestream holds one codestream");
    }
    let (bytes, jp2) = engine::codestream_of(input)?;
    Ok(Selected {
        bytes: Cow::Borrowed(bytes),
        jp2,
        format: "j2k".into(),
        count: 1,
        timescale: None,
        second: None,
    })
}

/// Decoded samples in the numpy dtype they fit.
enum Typed {
    U8(ArrayD<u8>),
    U16(ArrayD<u16>),
    I16(ArrayD<i16>),
    I32(ArrayD<i32>),
}

impl Typed {
    fn into_py(self, py: Python<'_>) -> Bound<'_, PyAny> {
        match self {
            Self::U8(a) => a.into_pyarray(py).into_any(),
            Self::U16(a) => a.into_pyarray(py).into_any(),
            Self::I16(a) => a.into_pyarray(py).into_any(),
            Self::I32(a) => a.into_pyarray(py).into_any(),
        }
    }
}

/// `planes` (all of one size) as an `h x w` array, or `h x w x c` for more than one,
/// in the smallest of uint8, uint16, int16 and int32 that holds every component.
fn typed(planes: &[&Plane]) -> Typed {
    let unsigned = planes.iter().filter(|p| !p.signed).map(|p| p.precision);
    let signed = planes.iter().filter(|p| p.signed).map(|p| p.precision);
    let (u, s) = (unsigned.max(), signed.max());
    let (h, w, n) = (
        planes[0].height as usize,
        planes[0].width as usize,
        planes.len(),
    );
    let shape = if n == 1 {
        IxDyn(&[h, w])
    } else {
        IxDyn(&[h, w, n])
    };
    fn build<T>(planes: &[&Plane], shape: IxDyn, f: impl Fn(i32) -> T) -> ArrayD<T> {
        let n = planes.len();
        let len = planes[0].data.len();
        let mut out = Vec::with_capacity(len * n);
        if n == 1 {
            out.extend(planes[0].data.iter().map(|&v| f(v)));
        } else {
            for i in 0..len {
                out.extend(planes.iter().map(|p| f(p.data[i])));
            }
        }
        ArrayD::from_shape_vec(shape, out).expect("planes of one size")
    }
    match s {
        None => match u.unwrap_or(8) {
            0..=8 => Typed::U8(build(planes, shape, |v| v as u8)),
            9..=16 => Typed::U16(build(planes, shape, |v| v as u16)),
            _ => Typed::I32(build(planes, shape, |v| v)),
        },
        Some(s) if s.max(u.map_or(0, |u| u + 1)) <= 16 => {
            Typed::I16(build(planes, shape, |v| v as i16))
        }
        Some(_) => Typed::I32(build(planes, shape, |v| v)),
    }
}

enum Decoded {
    One(Typed),
    Many(Vec<Typed>),
}

/// Decode an image to a numpy array.
#[pyfunction]
#[pyo3(signature = (data, *, reduce=0, layers=None, area=None, components=None, codestream=0,
    frame=0, apply_jp2=true, max_samples=None, threads=None, track=None, field=None))]
#[allow(clippy::too_many_arguments)]
fn decode<'py>(
    py: Python<'py>,
    data: &Bound<'py, PyAny>,
    reduce: u32,
    layers: Option<u16>,
    area: Option<(u32, u32, u32, u32)>,
    components: Option<Vec<usize>>,
    codestream: usize,
    frame: usize,
    apply_jp2: bool,
    max_samples: Option<u64>,
    threads: Option<usize>,
    track: Option<usize>,
    field: Option<u8>,
) -> PyResult<Bound<'py, PyAny>> {
    let input = input(data)?;
    let present = apply_jp2 && components.is_none();
    let params = engine::DecodeParams {
        area,
        reduce,
        components,
        layers,
        threads: self::threads(threads),
        max_samples,
    };
    let decoded = py
        .detach(|| -> Result<Decoded, Error> {
            let selected = select(&input, codestream, frame, track, field)?;
            let parsed = engine::parse(&selected.bytes)?;
            if selected.second.is_some() && params.area.is_some() {
                return request("an area of a frame of two fields: give field=1 or field=2");
            }
            let mut planes = engine::decode(&parsed, &params)?;
            if let Some((second, top_first)) = selected.second {
                let other = engine::decode(&engine::parse(second)?, &params)?;
                planes = engine::weave_fields(planes, other, top_first)?;
            }
            if let (true, Some(info)) = (present, &selected.jp2) {
                planes = engine::apply_jp2(planes, info)?;
            }
            if planes.is_empty() {
                return request("no components to deliver");
            }
            let size = (planes[0].width, planes[0].height);
            Ok(if planes.iter().all(|p| (p.width, p.height) == size) {
                Decoded::One(typed(&planes.iter().collect::<Vec<_>>()))
            } else {
                Decoded::Many(planes.iter().map(|p| typed(&[p])).collect())
            })
        })
        .map_err(py_err)?;
    Ok(match decoded {
        Decoded::One(a) => a.into_py(py),
        Decoded::Many(list) => PyList::new(py, list.into_iter().map(|a| a.into_py(py)))?.into_any(),
    })
}

/// What COD, CAP and COM in a main header state.
#[derive(Default)]
struct MainHeader {
    cod: Option<[u8; 10]>,
    cap: bool,
    comments: Vec<String>,
}

fn main_header(cs: &[u8]) -> MainHeader {
    let mut out = MainHeader::default();
    let mut pos = 2;
    while pos + 4 <= cs.len() {
        let marker = u16::from_be_bytes([cs[pos], cs[pos + 1]]);
        if marker == 0xFF90 || marker == 0xFFD9 || marker >> 8 != 0xFF {
            break;
        }
        let len = u16::from_be_bytes([cs[pos + 2], cs[pos + 3]]) as usize;
        let Some(seg) = cs.get(pos + 4..pos + 2 + len.max(2)) else {
            break;
        };
        match marker {
            0xFF52 if seg.len() >= 10 => out.cod = seg[..10].try_into().ok(),
            0xFF50 => out.cap = true,
            0xFF64 if seg.len() >= 2 && seg[1] == 1 => {
                out.comments
                    .push(String::from_utf8_lossy(&seg[2..]).into_owned());
            }
            _ => {}
        }
        pos += 2 + len.max(2);
    }
    out
}

fn jp2_dict<'py>(py: Python<'py>, info: &Jp2Info) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("header_boxes", info.header_boxes.clone())?;
    d.set_item("color_space", info.color_space)?;
    d.set_item(
        "color_space_name",
        info.color_space.and_then(engine::color_space_name),
    )?;
    d.set_item("icc", info.icc)?;
    d.set_item("channel_definitions", info.channel_definitions.clone())?;
    d.set_item("component_mapping", info.component_mapping.clone())?;
    match &info.palette {
        Some(p) => {
            let pd = PyDict::new(py);
            pd.set_item("columns", p.columns.clone())?;
            pd.set_item("entries", p.entries.first().map_or(0, Vec::len))?;
            d.set_item("palette", pd)?;
        }
        None => d.set_item("palette", py.None())?,
    }
    Ok(d)
}

/// Describe a file or codestream without decoding its samples.
#[pyfunction]
#[pyo3(signature = (data, *, codestream=0, frame=0))]
fn info<'py>(
    py: Python<'py>,
    data: &Bound<'py, PyAny>,
    codestream: usize,
    frame: usize,
) -> PyResult<Bound<'py, PyDict>> {
    let input = input(data)?;
    let (header, main, format, count, timescale, jp2) = py
        .detach(|| -> Result<_, Error> {
            let s = select(&input, codestream, frame, None, None)?;
            let header = engine::parse(&s.bytes)?.header;
            let main = main_header(&s.bytes);
            Ok((header, main, s.format, s.count, s.timescale, s.jp2))
        })
        .map_err(py_err)?;
    let d = PyDict::new(py);
    d.set_item("format", &format)?;
    if format == "mj2" {
        d.set_item("frames", count)?;
        d.set_item("timescale", timescale)?;
    } else {
        d.set_item("codestreams", count)?;
    }
    d.set_item("width", header.x1 - header.x0)?;
    d.set_item("height", header.y1 - header.y0)?;
    d.set_item("origin", (header.x0, header.y0))?;
    d.set_item("tile_size", (header.tw, header.th))?;
    d.set_item("tile_origin", (header.tx0, header.ty0))?;
    d.set_item("tiles", header.tile_count())?;
    let comps = PyList::empty(py);
    for c in &header.components {
        let cd = PyDict::new(py);
        cd.set_item("precision", c.precision)?;
        cd.set_item("signed", c.signed)?;
        cd.set_item("subsampling", (c.dx, c.dy))?;
        cd.set_item("width", header.x1.div_ceil(c.dx) - header.x0.div_ceil(c.dx))?;
        cd.set_item(
            "height",
            header.y1.div_ceil(c.dy) - header.y0.div_ceil(c.dy),
        )?;
        comps.append(cd)?;
    }
    d.set_item("components", comps)?;
    if let Some(c) = main.cod {
        let progression = ["LRCP", "RLCP", "RPCL", "PCRL", "CPRL"]
            .get(c[1] as usize)
            .copied();
        d.set_item("progression", progression)?;
        d.set_item("layers", u16::from_be_bytes([c[2], c[3]]))?;
        d.set_item("mct", c[4] != 0)?;
        d.set_item("levels", c[5])?;
        d.set_item(
            "codeblock",
            (
                1u32 << ((c[6] & 0x0F) + 2).min(31),
                1u32 << ((c[7] & 0x0F) + 2).min(31),
            ),
        )?;
        d.set_item("reversible", c[9] == 1)?;
        d.set_item("sop", c[0] & 2 != 0)?;
        d.set_item("eph", c[0] & 4 != 0)?;
        d.set_item("ht", main.cap || c[8] & 0x40 != 0)?;
        d.set_item("mixed", c[8] & 0xC0 == 0xC0)?;
    }
    d.set_item("comments", main.comments)?;
    match &jp2 {
        Some(info) => d.set_item("jp2", jp2_dict(py, info)?)?,
        None => d.set_item("jp2", py.None())?,
    }
    Ok(d)
}

/// The components of a 2-D (one component) or 3-D (`h x w x c`) array, as `i32` planes.
struct Samples {
    width: u32,
    height: u32,
    planes: Vec<Vec<i32>>,
    precision: u32,
    signed: bool,
}

fn planes_of<T: Element + Copy + Into<i64>>(
    view: ArrayViewD<'_, T>,
    bits: u32,
    signed: bool,
    precision: Option<u32>,
    plane: bool,
) -> PyResult<Samples> {
    let (h, w, n) = match *view.shape() {
        [h, w] => (h, w, 1),
        [h, w, c] if !plane => (h, w, c),
        _ if plane => {
            return Err(PyValueError::new_err(
                "each array of a list of components must be 2-D",
            ));
        }
        _ => {
            return Err(PyValueError::new_err(
                "array must be 2-D (rows, columns) or 3-D (rows, columns, components)",
            ));
        }
    };
    if h == 0 || w == 0 || n == 0 {
        return Err(PyValueError::new_err("array is empty"));
    }
    let (lo, hi) = view.iter().fold((i64::MAX, i64::MIN), |(lo, hi), &v| {
        let v = v.into();
        (lo.min(v), hi.max(v))
    });
    let needed = if signed {
        let m = hi.max(-lo - 1).max(0);
        65 - m.leading_zeros()
    } else {
        64 - hi.max(1).leading_zeros()
    };
    let precision = match precision {
        Some(p) => {
            if !(1..=bits.min(31)).contains(&p) {
                return Err(PyValueError::new_err(format!(
                    "precision must be 1 to {} for this dtype",
                    bits.min(31)
                )));
            }
            if needed > p {
                return Err(PyValueError::new_err(format!(
                    "samples from {lo} to {hi} do not fit {p} bits"
                )));
            }
            p
        }
        None if bits <= 16 => bits,
        None if needed <= 31 => needed,
        None => {
            return Err(PyValueError::new_err(
                "samples need more than 31 bits; JPEG 2000 holds at most 31 here",
            ));
        }
    };
    let width = u32::try_from(w).map_err(|_| PyValueError::new_err("array too wide"))?;
    let height = u32::try_from(h).map_err(|_| PyValueError::new_err("array too tall"))?;
    let planes = if n == 1 && view.ndim() == 2 {
        vec![view.iter().map(|&v| v.into() as i32).collect()]
    } else {
        (0..n)
            .map(|c| {
                view.index_axis(Axis(2), c)
                    .iter()
                    .map(|&v| v.into() as i32)
                    .collect()
            })
            .collect()
    };
    Ok(Samples {
        width,
        height,
        planes,
        precision,
        signed,
    })
}

fn samples(array: &Bound<'_, PyAny>, precision: Option<u32>, plane: bool) -> PyResult<Samples> {
    let Ok(untyped) = array.cast::<PyUntypedArray>() else {
        return Err(PyTypeError::new_err(
            "expected a numpy array, or a list of 2-D numpy arrays (one a component)",
        ));
    };
    let dtype = untyped.dtype();
    macro_rules! try_dtype {
        ($t:ty, $bits:expr, $signed:expr) => {
            if dtype.is_equiv_to(&numpy::dtype::<$t>(array.py())) {
                let a = array.cast::<PyArrayDyn<$t>>()?.readonly();
                return planes_of(a.as_array(), $bits, $signed, precision, plane);
            }
        };
    }
    try_dtype!(u8, 8, false);
    try_dtype!(u16, 16, false);
    try_dtype!(i8, 8, true);
    try_dtype!(i16, 16, true);
    try_dtype!(i32, 32, true);
    try_dtype!(u32, 32, false);
    Err(PyTypeError::new_err(format!(
        "dtype {dtype} is not one of uint8, uint16, uint32, int8, int16, int32"
    )))
}

fn progression(name: &str) -> PyResult<engine::Progression> {
    Ok(match name.to_ascii_uppercase().as_str() {
        "LRCP" => engine::Progression::Lrcp,
        "RLCP" => engine::Progression::Rlcp,
        "RPCL" => engine::Progression::Rpcl,
        "PCRL" => engine::Progression::Pcrl,
        "CPRL" => engine::Progression::Cprl,
        _ => {
            return Err(PyValueError::new_err(format!(
                "progression {name:?} is not one of LRCP, RLCP, RPCL, PCRL, CPRL"
            )));
        }
    })
}

/// `alpha=`: None for the last of two or four components straight alpha, True or
/// "straight", "premultiplied", False or "none".
fn alpha_kind(alpha: Option<&Bound<'_, PyAny>>) -> PyResult<engine::ChannelDefinitions> {
    use engine::ChannelDefinitions as C;
    let Some(a) = alpha.filter(|a| !a.is_none()) else {
        return Ok(C::Auto);
    };
    if let Ok(b) = a.cast::<pyo3::types::PyBool>() {
        return Ok(if b.is_true() { C::Opacity } else { C::None });
    }
    let name: String = a.extract().map_err(|_| {
        PyValueError::new_err("alpha is None, a bool, 'straight', 'premultiplied' or 'none'")
    })?;
    Ok(match name.to_ascii_lowercase().as_str() {
        "auto" => C::Auto,
        "straight" => C::Opacity,
        "premultiplied" => C::PremultipliedOpacity,
        "none" => C::None,
        _ => {
            return Err(PyValueError::new_err(format!(
                "alpha {name:?} is not 'straight', 'premultiplied' or 'none'"
            )));
        }
    })
}

fn exponent(size: u32) -> PyResult<u8> {
    if size.is_power_of_two() && (4..=1024).contains(&size) {
        Ok(size.trailing_zeros() as u8)
    } else {
        Err(PyValueError::new_err(format!(
            "code-block side {size} is not a power of two from 4 to 1024"
        )))
    }
}

/// Encode a numpy array.
#[pyfunction]
#[pyo3(signature = (array, *, lossless=true, step=None, rates=None, psnr=None, levels=5,
    ht=None, mixed=false, tiles=None, progression="LRCP", codeblock=(64, 64), precision=None,
    mct=None, subsampling=None, format="j2k", sop=false, eph=false, tlm=false, comment=None, threads=None, alpha=None))]
#[allow(clippy::too_many_arguments)]
fn encode<'py>(
    py: Python<'py>,
    array: &Bound<'py, PyAny>,
    lossless: bool,
    step: Option<f32>,
    rates: Option<Vec<f64>>,
    psnr: Option<Vec<f64>>,
    levels: u8,
    ht: Option<bool>,
    mixed: bool,
    tiles: Option<(u32, u32)>,
    progression: &str,
    codeblock: (u32, u32),
    precision: Option<u32>,
    mct: Option<bool>,
    subsampling: Option<Vec<(u32, u32)>>,
    format: &str,
    sop: bool,
    eph: bool,
    tlm: bool,
    comment: Option<String>,
    threads: Option<usize>,
    alpha: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyBytes>> {
    let format = format.to_ascii_lowercase();
    let channels = alpha_kind(alpha)?;
    if format == "j2k" && channels != engine::ChannelDefinitions::Auto {
        return Err(PyValueError::new_err(
            "alpha is for a file: format 'jp2', 'jph' or 'jpx'",
        ));
    }
    if !["j2k", "jp2", "jph", "jpx"].contains(&format.as_str()) {
        return Err(PyValueError::new_err(format!(
            "format {format:?} is not one of j2k, jp2, jph, jpx"
        )));
    }
    let ht = ht.unwrap_or(format == "jph");
    if format == "jph" && !ht {
        return Err(PyValueError::new_err(
            "a JPH file holds HTJ2K: ht cannot be False",
        ));
    }
    if format == "jp2" && ht {
        return Err(PyValueError::new_err(
            "an HTJ2K codestream goes in a JPH file: use format='jph'",
        ));
    }
    if mixed && !ht {
        return Err(PyValueError::new_err("mixed (HTMIX) needs ht=True"));
    }
    if lossless && step.is_some() {
        return Err(PyValueError::new_err("step is for lossless=False"));
    }
    if rates.is_some() && psnr.is_some() {
        return Err(PyValueError::new_err("give rates or psnr, not both"));
    }
    let parts: Vec<Samples> = match array.cast::<PyList>() {
        Ok(list) => list
            .iter()
            .map(|a| samples(&a, precision, true))
            .collect::<PyResult<_>>()?,
        Err(_) => match array.cast::<PyTuple>() {
            Ok(tuple) => tuple
                .iter()
                .map(|a| samples(&a, precision, true))
                .collect::<PyResult<_>>()?,
            Err(_) => vec![samples(array, precision, false)?],
        },
    };
    // Each component: its samples, size, precision, sign and subsampling.
    let mut comps = Vec::new();
    for part in parts {
        for plane in part.planes {
            comps.push((plane, part.width, part.height, part.precision, part.signed));
        }
    }
    if comps.is_empty() {
        return Err(PyValueError::new_err("no components to encode"));
    }
    let sub = subsampling.unwrap_or_else(|| vec![(1, 1); comps.len()]);
    if sub.len() != comps.len()
        || sub
            .iter()
            .any(|&(dx, dy)| !(1..=255).contains(&dx) || !(1..=255).contains(&dy))
    {
        return Err(PyValueError::new_err(format!(
            "subsampling needs one (dx, dy) from 1 to 255 for each of the {} components",
            comps.len()
        )));
    }
    // The smallest image each component's size allows: ceil(width / dx) columns.
    let least = |n: u32, d: u32| (n as u64 - 1) * d as u64 + 1;
    let width = comps
        .iter()
        .zip(&sub)
        .map(|(c, s)| least(c.1, s.0))
        .max()
        .unwrap_or(0);
    let height = comps
        .iter()
        .zip(&sub)
        .map(|(c, s)| least(c.2, s.1))
        .max()
        .unwrap_or(0);
    if comps.iter().zip(&sub).any(|(c, s)| {
        width.div_ceil(s.0 as u64) != c.1 as u64 || height.div_ceil(s.1 as u64) != c.2 as u64
    }) {
        return Err(PyValueError::new_err(format!(
            "component sizes do not agree with one image of {width} x {height} subsampled as given"
        )));
    }
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(PyValueError::new_err("image too large"));
    };
    let alike = comps.len() >= 3 && sub[..3].iter().all(|&s| s == sub[0]);
    let params = engine::EncodeParams {
        width,
        height,
        tile_size: tiles,
        reversible: lossless,
        step: step.unwrap_or(1.0 / 256.0),
        levels,
        code_block: (exponent(codeblock.0)?, exponent(codeblock.1)?),
        progression: self::progression(progression)?,
        mct: mct.unwrap_or(alike),
        ht,
        mixed,
        sop,
        eph,
        tlm,
        comment,
        jp2: format == "jp2" || format == "jph",
        jp2_boxes: engine::Jp2Boxes {
            channels: if format == "jpx" {
                engine::ChannelDefinitions::Auto
            } else {
                channels.clone()
            },
            ..Default::default()
        },
        threads: self::threads(threads),
        layers: rates.unwrap_or_default(),
        layer_psnr: psnr.unwrap_or_default(),
        ..Default::default()
    };
    // A JPX file's channel definitions are its compositing layer's.
    let jpx = engine::JpxParams {
        layers: vec![engine::JpxLayerParams {
            channel_definitions: channels.definitions(comps.len()).map_err(py_err)?,
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = py
        .detach(|| -> Result<Vec<u8>, Error> {
            let components: Vec<_> = comps
                .iter()
                .zip(&sub)
                .map(|(c, &(dx, dy))| engine::EncodeComponent {
                    samples: &c.0,
                    precision: c.3,
                    signed: c.4,
                    dx,
                    dy,
                })
                .collect();
            let cs = engine::encode(&components, &params)?;
            if format == "jpx" {
                engine::jpx_file(&[&cs], &jpx)
            } else {
                Ok(cs)
            }
        })
        .map_err(py_err)?;
    Ok(PyBytes::new(py, &out))
}

/// The frames of a Motion JPEG 2000 file (or an MP4/QuickTime file of `mjp2` samples): of
/// its first Motion JPEG 2000 track, or of `track`.
#[pyfunction]
#[pyo3(signature = (data, *, track=None))]
fn mj2_frames<'py>(
    py: Python<'py>,
    data: &Bound<'py, PyAny>,
    track: Option<usize>,
) -> PyResult<Bound<'py, PyDict>> {
    let input = input(data)?;
    let mj2 = match track {
        Some(t) => engine::mj2_track_frames(&input, t),
        None => engine::mj2_frames(&input),
    }
    .map_err(py_err)?;
    let d = PyDict::new(py);
    d.set_item("track", mj2.track)?;
    d.set_item("width", mj2.width)?;
    d.set_item("height", mj2.height)?;
    d.set_item("timescale", mj2.timescale)?;
    d.set_item("fields", mj2.fields.map(|f| (f.count, f.order)))?;
    d.set_item("top_first", mj2.top_stored_first())?;
    d.set_item("jp2", jp2_dict(py, &mj2.info)?)?;
    let frames = PyList::empty(py);
    for f in &mj2.frames {
        let fd = PyDict::new(py);
        fd.set_item("codestream", PyBytes::new(py, f.codestream))?;
        fd.set_item("second_field", f.second_field.map(|b| PyBytes::new(py, b)))?;
        fd.set_item("time", f.time)?;
        fd.set_item("duration", f.duration)?;
        fd.set_item("presentation", f.presentation)?;
        frames.append(fd)?;
    }
    d.set_item("frames", frames)?;
    Ok(d)
}

fn track_dict<'py>(py: Python<'py>, t: &engine::Mj2Track) -> PyResult<Bound<'py, PyDict>> {
    let text = |b: &[u8; 4]| String::from_utf8_lossy(b).into_owned();
    let d = PyDict::new(py);
    d.set_item("index", t.index)?;
    d.set_item("id", t.id)?;
    d.set_item(
        "kind",
        match t.kind {
            engine::Mj2TrackKind::Video => "video",
            engine::Mj2TrackKind::Audio => "audio",
            engine::Mj2TrackKind::Other => "other",
        },
    )?;
    d.set_item("handler", text(&t.handler))?;
    d.set_item("codec", text(&t.codec))?;
    d.set_item("timescale", t.timescale)?;
    d.set_item("duration", t.duration)?;
    d.set_item("language", t.language.clone())?;
    d.set_item("samples", t.samples)?;
    match t.kind {
        engine::Mj2TrackKind::Video => {
            d.set_item("width", t.width)?;
            d.set_item("height", t.height)?;
            d.set_item("fields", t.fields.map(|f| (f.count, f.order)))?;
        }
        engine::Mj2TrackKind::Audio => {
            d.set_item("channels", t.channels)?;
            d.set_item("sample_bits", t.sample_bits)?;
            d.set_item("sample_rate", t.sample_rate)?;
        }
        engine::Mj2TrackKind::Other => {}
    }
    let edits: Vec<(u64, i64, i32)> = t
        .edits
        .iter()
        .map(|e| (e.duration, e.media_time, e.rate))
        .collect();
    d.set_item("edits", edits)?;
    Ok(d)
}

/// The tracks of a Motion JPEG 2000 file, or of any ISO media file (MP4, QuickTime).
#[pyfunction]
fn mj2_tracks<'py>(py: Python<'py>, data: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let input = input(data)?;
    let movie = engine::mj2_tracks(&input).map_err(py_err)?;
    let d = PyDict::new(py);
    d.set_item("timescale", movie.timescale)?;
    d.set_item("duration", movie.duration)?;
    let tracks = PyList::empty(py);
    for t in &movie.tracks {
        tracks.append(track_dict(py, t)?)?;
    }
    d.set_item("tracks", tracks)?;
    Ok(d)
}

/// The samples of a track (audio, say), as stored: no audio is decoded.
#[pyfunction]
fn mj2_track_samples<'py>(
    py: Python<'py>,
    data: &Bound<'py, PyAny>,
    track: usize,
) -> PyResult<Bound<'py, PyDict>> {
    let input = input(data)?;
    let s = engine::mj2_track_samples(&input, track).map_err(py_err)?;
    let d = track_dict(py, &s.track)?;
    let list = PyList::empty(py);
    for x in &s.samples {
        let sd = PyDict::new(py);
        sd.set_item("data", PyBytes::new(py, x.data))?;
        sd.set_item("time", x.time)?;
        sd.set_item("duration", x.duration)?;
        sd.set_item("presentation", x.presentation)?;
        sd.set_item("units", x.units)?;
        list.append(sd)?;
    }
    d.set_item("sample_list", list)?;
    Ok(d)
}

fn inputs<'a>(list: &'a [Bound<'_, PyAny>]) -> PyResult<Vec<Input<'a>>> {
    list.iter().map(input).collect()
}

/// A Motion JPEG 2000 file of codestreams, one a frame (or with `second_fields`, two:
/// the field stored first, then the second), and the audio tracks of `audio`'s files
/// copied as stored.
#[pyfunction]
#[pyo3(signature = (codestreams, *, timescale=25, frame_duration=1, second_fields=None,
    top_first=true, audio=Vec::new()))]
fn mj2_write<'py>(
    py: Python<'py>,
    codestreams: Vec<Bound<'py, PyAny>>,
    timescale: u32,
    frame_duration: u32,
    second_fields: Option<Vec<Bound<'py, PyAny>>>,
    top_first: bool,
    audio: Vec<Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyBytes>> {
    let owned = inputs(&codestreams)?;
    let seconds = second_fields.as_deref().map(inputs).transpose()?;
    let audio = inputs(&audio)?;
    let out = py
        .detach(|| -> Result<Vec<u8>, Error> {
            let params = engine::Mj2Params {
                timescale,
                frame_duration,
            };
            let slices: Vec<&[u8]> = owned.iter().map(|i| &**i).collect();
            let video = match &seconds {
                None => engine::Mj2VideoTrack::progressive(&slices, params),
                Some(s) => {
                    if s.len() != slices.len() {
                        return request("as many second fields as codestreams");
                    }
                    let pairs: Vec<(&[u8], &[u8])> =
                        slices.iter().zip(s).map(|(a, b)| (*a, &**b)).collect();
                    engine::Mj2VideoTrack::interlaced(&pairs, params, top_first)
                }
            };
            let mut copies = Vec::new();
            for file in &audio {
                let movie = engine::mj2_tracks(file)?;
                let before = copies.len();
                for t in &movie.tracks {
                    if t.kind == engine::Mj2TrackKind::Audio {
                        copies.push(engine::mj2_track_samples(file, t.index)?);
                    }
                }
                if copies.len() == before {
                    return request("an audio file of no audio track");
                }
            }
            engine::mj2_movie(std::slice::from_ref(&video), &copies)
        })
        .map_err(py_err)?;
    Ok(PyBytes::new(py, &out))
}

/// The codestreams of a JPX file (or a JP2 or JPH one, read as JPX is).
#[pyfunction]
fn jpx_codestreams<'py>(py: Python<'py>, data: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    let input = input(data)?;
    let file = engine::jpx(&input).map_err(py_err)?;
    PyList::new(
        py,
        file.codestreams.iter().map(|c| PyBytes::new(py, &c.bytes)),
    )
}

/// A JPX file of codestreams, one compositing layer each.
#[pyfunction]
#[pyo3(signature = (codestreams, *, color_spaces=None, fragment_size=None))]
fn jpx_write<'py>(
    py: Python<'py>,
    codestreams: Vec<Bound<'py, PyAny>>,
    color_spaces: Option<Vec<u32>>,
    fragment_size: Option<usize>,
) -> PyResult<Bound<'py, PyBytes>> {
    let owned = inputs(&codestreams)?;
    if fragment_size == Some(0) {
        return Err(PyValueError::new_err("fragment_size must be positive"));
    }
    let params = engine::JpxParams {
        color_spaces: color_spaces.unwrap_or_default(),
        fragment_size,
        ..Default::default()
    };
    let out = py
        .detach(|| {
            let slices: Vec<&[u8]> = owned.iter().map(|i| &**i).collect();
            engine::jpx_file(&slices, &params)
        })
        .map_err(py_err)?;
    Ok(PyBytes::new(py, &out))
}

#[pymodule]
fn emuella_j2k(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(decode, m)?)?;
    m.add_function(wrap_pyfunction!(info, m)?)?;
    m.add_function(wrap_pyfunction!(encode, m)?)?;
    m.add_function(wrap_pyfunction!(mj2_frames, m)?)?;
    m.add_function(wrap_pyfunction!(mj2_write, m)?)?;
    m.add_function(wrap_pyfunction!(mj2_tracks, m)?)?;
    m.add_function(wrap_pyfunction!(mj2_track_samples, m)?)?;
    m.add_function(wrap_pyfunction!(jpx_codestreams, m)?)?;
    m.add_function(wrap_pyfunction!(jpx_write, m)?)?;
    m.add("J2kError", py.get_type::<J2kError>())?;
    m.add("CorruptError", py.get_type::<CorruptError>())?;
    m.add("TruncatedError", py.get_type::<TruncatedError>())?;
    m.add("UnsupportedError", py.get_type::<UnsupportedError>())?;
    m.add("LimitError", py.get_type::<LimitError>())?;
    m.add("RequestError", py.get_type::<RequestError>())?;
    Ok(())
}
