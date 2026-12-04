// SPDX-License-Identifier: Apache-2.0
//! Files: what a buffer holds, its codestreams or frames, and writing MJ2 and JPX files.

use emuella_j2k_engine::{
    Jp2Info, JpxParams, Mj2Params, Mj2VideoTrack, codestream_of, is_mj2, jpx, jpx_file, mj2_file,
    mj2_frames, mj2_movie, mj2_tracks,
};

use crate::{
    Result, Versioned, argument, ej2k_buffer, ej2k_status, guard, into_handle, put, request, slice,
    write_versioned,
};

/// A bare codestream.
pub const EJ2K_KIND_CODESTREAM: u32 = 0;
/// A JP2 or JPH file.
pub const EJ2K_KIND_JP2: u32 = 1;
/// A JPX file.
pub const EJ2K_KIND_JPX: u32 = 2;
/// A Motion JPEG 2000 file, or ISO media with a track of `mjp2` samples.
pub const EJ2K_KIND_MJ2: u32 = 3;

/// What a buffer holds (`ej2k_file_info`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ej2k_file_info {
    pub struct_size: u32,
    pub kind: u32,
    pub count: u32,
    pub brand: [u8; 4],
    pub mj2_width: u32,
    pub mj2_height: u32,
    pub mj2_timescale: u32,
    /// Appended in ABI version 1's second revision: the track's `fiel` box (field count and
    /// order; 0 and 0 where it has none), and the movie's tracks of every kind.
    pub mj2_field_count: u32,
    pub mj2_field_order: u32,
    pub mj2_track_count: u32,
}

// SAFETY: repr(C), a u32 first, every field plain integers.
unsafe impl Versioned for ej2k_file_info {
    /// The structure before its three MJ2 fields were appended.
    const V1_SIZE: usize = 7 * 4;
    fn defaults() -> Self {
        Self::default()
    }
}

/// One MJ2 frame's timing (`ej2k_frame_info`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ej2k_frame_info {
    pub struct_size: u32,
    pub duration: u32,
    pub time: u64,
    pub has_second_field: u32,
    pub reserved: u32,
}

// SAFETY: repr(C), a u32 first, every field plain integers.
unsafe impl Versioned for ej2k_frame_info {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

/// The caller's buffer as a slice; null only where empty.
///
/// # Safety
/// A non-null `data` points to `size` readable bytes that outlive the call.
pub(crate) unsafe fn input<'a>(data: *const u8, size: usize) -> Result<&'a [u8]> {
    if size == 0 {
        return request("the data is empty");
    }
    // SAFETY: the caller's contract.
    unsafe { slice(data, size, "data") }
}

/// A chosen codestream's bytes, its file's header information, and the kind of file.
pub(crate) struct Selected {
    pub bytes: Vec<u8>,
    pub info: Option<Jp2Info>,
    /// An MJ2 frame's second field, to weave with the first, and whether the first holds
    /// the top line.
    pub second: Option<(Vec<u8>, bool)>,
}

/// Which of an MJ2 frame's fields [`select`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// Both, where it has two, to weave into the frame.
    Both,
    First,
    Second,
}

fn is_codestream(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0x4f])
}

/// Codestream `index` of `data` (a frame of an MJ2 file: both its fields where it has two,
/// or the one asked).
pub(crate) fn select(data: &[u8], index: u32, field: Field) -> Result<Selected> {
    let index = index as usize;
    let second_field = field == Field::Second;
    if field != Field::Both && !is_mj2(data) {
        return request("a second field asked of a file that is not Motion JPEG 2000");
    }
    if is_codestream(data) {
        if index != 0 {
            return request(format!("codestream {index} of a bare codestream"));
        }
        return Ok(Selected {
            bytes: data.to_vec(),
            info: None,
            second: None,
        });
    }
    if is_mj2(data) {
        let movie = mj2_frames(data)?;
        let Some(frame) = movie.frames.get(index) else {
            return request(format!(
                "frame {index} of a movie of {}",
                movie.frames.len()
            ));
        };
        let bytes = if second_field {
            frame.second_field.ok_or_else(|| crate::Fail {
                status: crate::EJ2K_ERR_REQUEST,
                message: format!("frame {index} has no second field"),
            })?
        } else {
            frame.codestream
        };
        let second = match field {
            Field::Both => frame
                .second_field
                .map(|s| (s.to_vec(), movie.top_stored_first())),
            _ => None,
        };
        return Ok(Selected {
            bytes: bytes.to_vec(),
            info: Some(movie.info),
            second,
        });
    }
    match jpx(data) {
        Ok(file) => {
            let count = file.codestreams.len();
            let Some(cs) = file.codestreams.into_iter().nth(index) else {
                return request(format!("codestream {index} of a file of {count}"));
            };
            Ok(Selected {
                bytes: cs.bytes.into_owned(),
                info: Some(cs.info),
                second: None,
            })
        }
        // A JP2 or JPH file the JPX reader turns down may still hold a codestream box.
        Err(_) if index == 0 => {
            let (cs, info) = codestream_of(data)?;
            Ok(Selected {
                bytes: cs.to_vec(),
                info,
                second: None,
            })
        }
        Err(e) => Err(e.into()),
    }
}

fn probe(data: &[u8]) -> Result<ej2k_file_info> {
    let mut out = ej2k_file_info::default();
    if is_codestream(data) {
        out.kind = EJ2K_KIND_CODESTREAM;
        out.count = 1;
    } else if is_mj2(data) {
        let movie = mj2_frames(data)?;
        out.kind = EJ2K_KIND_MJ2;
        out.count = u32::try_from(movie.frames.len()).unwrap_or(u32::MAX);
        out.brand = *b"mjp2";
        out.mj2_width = movie.width.into();
        out.mj2_height = movie.height.into();
        out.mj2_timescale = movie.timescale;
        if let Some(f) = movie.fields {
            out.mj2_field_count = f.count.into();
            out.mj2_field_order = f.order.into();
        }
        out.mj2_track_count = u32::try_from(mj2_tracks(data)?.tracks.len()).unwrap_or(u32::MAX);
    } else {
        match jpx(data) {
            Ok(file) => {
                out.kind = if &file.brand == b"jpx " {
                    EJ2K_KIND_JPX
                } else {
                    EJ2K_KIND_JP2
                };
                out.brand = file.brand;
                out.count = u32::try_from(file.codestreams.len()).unwrap_or(u32::MAX);
            }
            Err(_) => {
                codestream_of(data)?;
                out.kind = EJ2K_KIND_JP2;
                out.count = 1;
            }
        }
    }
    Ok(out)
}

/// Identify `data` and count its codestreams or frames.
///
/// # Safety
/// `data` points to `size` readable bytes; `out` is null or points to an `ej2k_file_info`
/// whose `struct_size` the caller set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_probe(
    data: *const u8,
    size: usize,
    out: *mut ej2k_file_info,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let data = unsafe { input(data, size) }?;
        let info = probe(data)?;
        // SAFETY: the caller's contract.
        unsafe { write_versioned(out, info, "out") }
    })
}

/// Frame `index` of an MJ2 file: its timing.
///
/// # Safety
/// As [`ej2k_probe`], with an `ej2k_frame_info`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_mj2_frame_info(
    data: *const u8,
    size: usize,
    index: u32,
    out: *mut ej2k_frame_info,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let data = unsafe { input(data, size) }?;
        if !is_mj2(data) {
            return request("not a Motion JPEG 2000 file");
        }
        let movie = mj2_frames(data)?;
        let Some(frame) = movie.frames.get(index as usize) else {
            return request(format!(
                "frame {index} of a movie of {}",
                movie.frames.len()
            ));
        };
        let info = ej2k_frame_info {
            struct_size: 0,
            duration: frame.duration,
            time: frame.time,
            has_second_field: frame.second_field.is_some().into(),
            reserved: 0,
        };
        // SAFETY: the caller's contract.
        unsafe { write_versioned(out, info, "out") }
    })
}

/// The caller's codestreams as slices.
///
/// # Safety
/// `codestreams` and `sizes` each point to `count` items; each codestream to its size's
/// readable bytes.
pub(crate) unsafe fn codestream_list<'a>(
    codestreams: *const *const u8,
    sizes: *const usize,
    count: usize,
) -> Result<Vec<&'a [u8]>> {
    // SAFETY: the caller's contract.
    let (ptrs, sizes) = unsafe {
        (
            slice(codestreams, count, "codestreams")?,
            slice(sizes, count, "sizes")?,
        )
    };
    ptrs.iter()
        .zip(sizes)
        // SAFETY: the caller's contract.
        .map(|(&p, &n)| unsafe { slice(p, n, "a codestream") })
        .collect()
}

pub(crate) fn give_buffer(out: *mut *mut ej2k_buffer, bytes: Vec<u8>) -> Result<()> {
    if out.is_null() {
        return argument("out is null");
    }
    let buffer = into_handle(ej2k_buffer { bytes });
    // SAFETY: checked non-null; writable by the caller's contract.
    unsafe { put(out, buffer, "out") }
}

/// Write codestreams as a Motion JPEG 2000 file of one video track.
///
/// # Safety
/// `codestreams` and `sizes` point to `count` items each, every codestream to its size's
/// readable bytes; `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_write_mj2(
    codestreams: *const *const u8,
    sizes: *const usize,
    count: usize,
    timescale: u32,
    frame_duration: u32,
    out: *mut *mut ej2k_buffer,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        // SAFETY: the caller's contract.
        let list = unsafe { codestream_list(codestreams, sizes, count) }?;
        let bytes = mj2_file(
            &list,
            &Mj2Params {
                timescale,
                frame_duration,
            },
        )?;
        give_buffer(out, bytes)
    })
}

/// Write frames of two fields each as a Motion JPEG 2000 file of one video track: frame n
/// the codestreams `first[n]`, stored first, and `second[n]`; `top_first` (0 or 1) whether
/// the first fields hold the frames' top lines.
///
/// # Safety
/// `first`, `first_sizes`, `second` and `second_sizes` point to `count` items each, every
/// codestream to its size's readable bytes; `out` is null or writable.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_write_mj2_fields(
    first: *const *const u8,
    first_sizes: *const usize,
    second: *const *const u8,
    second_sizes: *const usize,
    count: usize,
    timescale: u32,
    frame_duration: u32,
    top_first: u32,
    out: *mut *mut ej2k_buffer,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        if top_first > 1 {
            return argument(format!("top_first {top_first}: 0 or 1"));
        }
        // SAFETY: the caller's contract.
        let a = unsafe { codestream_list(first, first_sizes, count) }?;
        // SAFETY: the caller's contract.
        let b = unsafe { codestream_list(second, second_sizes, count) }?;
        let pairs: Vec<(&[u8], &[u8])> = a.into_iter().zip(b).collect();
        let track = Mj2VideoTrack::interlaced(
            &pairs,
            Mj2Params {
                timescale,
                frame_duration,
            },
            top_first == 1,
        );
        give_buffer(out, mj2_movie(&[track], &[])?)
    })
}

/// Write codestreams into one JPX file, one compositing layer each.
///
/// # Safety
/// As [`ej2k_write_mj2`]; `color_spaces` is null or points to `color_space_count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_write_jpx(
    codestreams: *const *const u8,
    sizes: *const usize,
    count: usize,
    color_spaces: *const u32,
    color_space_count: usize,
    fragment_size: usize,
    out: *mut *mut ej2k_buffer,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        // SAFETY: the caller's contract.
        let list = unsafe { codestream_list(codestreams, sizes, count) }?;
        // SAFETY: the caller's contract.
        let spaces = unsafe { slice(color_spaces, color_space_count, "color_spaces") }?;
        let params = JpxParams {
            color_spaces: spaces.to_vec(),
            fragment_size: (fragment_size != 0).then_some(fragment_size),
            ..JpxParams::default()
        };
        give_buffer(out, jpx_file(&list, &params)?)
    })
}
