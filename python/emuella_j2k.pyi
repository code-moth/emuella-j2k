# SPDX-License-Identifier: Apache-2.0
"""JPEG 2000 and HTJ2K codec: Part 1, HTJ2K and HTMIX codestreams, bare or in JP2, JPH, JPX
and Motion JPEG 2000 files, decoded to and encoded from numpy arrays."""

import os
from collections.abc import Sequence
from typing import Any, Literal, TypedDict

import numpy as np
import numpy.typing as npt
from typing_extensions import Buffer

__version__: str

Data = bytes | bytearray | memoryview | Buffer | str | os.PathLike[str]
"""Bytes in memory (``bytes`` is read without a copy; other buffers are copied once),
or the path of a file to read."""

class J2kError(Exception):
    """Any failure of the codec."""

class CorruptError(J2kError):
    """The data breaks the standard."""

class TruncatedError(CorruptError):
    """The data ends before what its markers say it holds."""

class UnsupportedError(J2kError):
    """Something the standard allows that the codec does not handle."""

class LimitError(J2kError):
    """The work would pass ``max_samples``, or need more memory than can be had."""

class RequestError(J2kError):
    """The request cannot be served: an area outside the image, a codestream, frame or
    component the file lacks, a reduction past the levels coded."""

def decode(
    data: Data,
    *,
    reduce: int = 0,
    layers: int | None = None,
    area: tuple[int, int, int, int] | None = None,
    components: Sequence[int] | None = None,
    codestream: int = 0,
    frame: int = 0,
    apply_jp2: bool = True,
    max_samples: int | None = None,
    threads: int | None = None,
    track: int | None = None,
    field: int | None = None,
    to_srgb: bool = False,
) -> npt.NDArray[np.uint8 | np.uint16 | np.int16 | np.int32] | list[
    npt.NDArray[np.uint8 | np.uint16 | np.int16 | np.int32]
]:
    """Decode an image.

    Returns an ``(height, width)`` array for one component, ``(height, width, components)``
    for more, in the smallest of uint8, uint16, int16 and int32 that holds every component.
    Where the components differ in size (subsampled chroma, say) it returns instead a list
    of 2-D arrays, one a component, each in its own dtype.

    ``reduce`` discards resolution levels (each halves the size); ``layers`` decodes only
    the first quality layers; ``area`` is ``(x0, y0, x1, y1)`` on the full-resolution
    reference grid, clipped to the image; ``components`` picks components by index, in
    that order (and skips ``apply_jp2``). ``codestream`` picks a JPX file's codestream (or
    an MJ2 frame's second field, 1); ``frame`` picks a Motion JPEG 2000 frame, of the first
    Motion JPEG 2000 track or of ``track``. A frame of two fields is decoded to both woven
    into one frame (the top field's rows the even ones; ``area`` is then refused), or to one
    alone with ``field`` 1 (the one stored first) or 2.
    ``apply_jp2`` maps a JP2 file's palette and channel definitions; no colour space
    conversion is done unless ``to_srgb``, which delivers the colours in sRGB: through the
    file's ICC profile, from sYCC, or as they are for sRGB and greyscale (other spaces and
    subsampled sYCC raise :class:`UnsupportedError`). ``max_samples`` bounds the samples delivered. ``threads`` defaults
    to every core. The GIL is released while decoding.
    """

class ComponentInfo(TypedDict):
    precision: int
    signed: bool
    subsampling: tuple[int, int]
    width: int
    height: int

class PaletteInfo(TypedDict):
    columns: list[tuple[int, bool]]
    entries: int

class Jp2Info(TypedDict):
    header_boxes: list[str]
    color_space: int | None
    color_space_name: str | None
    icc: bool
    icc_profile: bytes | None
    capture_resolution: tuple[float, float] | None
    display_resolution: tuple[float, float] | None
    channel_definitions: list[tuple[int, int, int]]
    component_mapping: list[tuple[int, int, int]]
    palette: PaletteInfo | None

def info(data: Data, *, codestream: int = 0, frame: int = 0) -> dict[str, Any]:
    """Describe a file or codestream without decoding samples.

    Keys: ``format`` ('j2k', 'jp2', 'jph', 'jpx', 'mj2' or another brand), ``codestreams``
    (or ``frames`` and ``timescale`` for MJ2), ``width``, ``height``, ``origin``,
    ``tile_size``, ``tile_origin``, ``tiles``, ``components`` (a list of
    :class:`ComponentInfo`), from the COD marker ``progression``, ``layers``, ``mct``,
    ``levels``, ``codeblock``, ``reversible``, ``sop``, ``eph``, ``ht``, ``mixed``; then
    ``comments`` and ``jp2`` (a :class:`Jp2Info`, or None for a bare codestream; its
    resolutions ``(across, down)`` in pixels per metre), and a file's top-level ``xml`` boxes
    (a list of str) and ``xmp`` packet (bytes, or None).
    """

def encode(
    array: npt.NDArray[np.uint8 | np.uint16 | np.uint32 | np.int8 | np.int16 | np.int32]
    | Sequence[npt.NDArray[Any]],
    *,
    lossless: bool = True,
    step: float | None = None,
    rates: Sequence[float] | None = None,
    psnr: Sequence[float] | None = None,
    levels: int = 5,
    ht: bool | None = None,
    mixed: bool = False,
    tiles: tuple[int, int] | None = None,
    progression: Literal["LRCP", "RLCP", "RPCL", "PCRL", "CPRL"] | str = "LRCP",
    codeblock: tuple[int, int] = (64, 64),
    precision: int | None = None,
    mct: bool | None = None,
    subsampling: Sequence[tuple[int, int]] | None = None,
    format: Literal["j2k", "jp2", "jph", "jpx"] = "j2k",
    sop: bool = False,
    eph: bool = False,
    tlm: bool = False,
    plt: bool = False,
    comment: str | None = None,
    threads: int | None = None,
    alpha: bool | Literal["auto", "straight", "premultiplied", "none"] | None = None,
    origin: tuple[int, int] = (0, 0),
    tile_origin: tuple[int, int] = (0, 0),
    precincts: tuple[int, int] | Sequence[tuple[int, int]] | None = None,
    icc_profile: bytes | None = None,
    xml: str | Sequence[str] | None = None,
    xmp: bytes | str | None = None,
    capture_resolution: tuple[float, float] | None = None,
    display_resolution: tuple[float, float] | None = None,
    color_space: int | Literal["srgb", "grey", "gray", "sycc", "cmyk"] | None = None,
    cinema_mode: Literal["cinema2k-24", "cinema2k-48", "cinema4k-24"] | None = None,
    codeblock_style: str | None = None,
    decomposition: Sequence[int] | None = None,
    sub_levels: Sequence[int] | tuple[Sequence[int], Sequence[int]] | None = None,
    kernel: Literal["rev53", "irv53", "irv97"] | None = None,
    array_mct: Sequence[float] | tuple[Sequence[float], Sequence[float]] | None = None,
    nlt: Literal["binary-complement"]
    | tuple[Literal["gamma"], float, float, float, float, float]
    | tuple[Literal["table"], float, float, Sequence[float]]
    | None = None,
    bypass_extension: int = 0,
    dc_offsets: Sequence[int] | None = None,
    dead_zone: float = 0.0,
    tcq: bool = False,
) -> bytes:
    """Encode an image.

    ``array`` is ``(height, width)`` or ``(height, width, components)``, or a list of 2-D
    arrays, one a component, sized by ``subsampling`` (``(dx, dy)`` each). The precision is
    the dtype's (8 or 16 bits) or, for 32-bit dtypes, the bits the samples need; give
    ``precision`` to state fewer. Signed dtypes give signed components.

    ``lossless`` codes with the reversible 5-3 wavelet; ``lossless=False`` with the 9-7,
    quantized by ``step`` (a fraction of the range, default 1/256). ``rates`` makes quality
    layers of these bits per pixel, rising (``math.inf`` for all that is left); ``psnr``
    makes them by decibels instead. ``ht`` writes HTJ2K code-blocks (default for 'jph'),
    ``mixed`` HTMIX. ``mct`` defaults to on for three or more alike components. ``format``
    'jp2' and 'jph' wrap the codestream in a file (grey or sRGB), 'jpx' in a JPX file.
    ``alpha`` says what the last component is in such a file: by default (None) straight
    alpha of a 2nd or 4th component; True or 'straight', 'premultiplied', or False or 'none'
    (every component colour). ``threads`` defaults to every core; the output does not
    depend on it. The GIL is released while encoding.

    ``origin`` places the image on the reference grid and ``tile_origin`` the tile grid, at or
    before it. ``precincts`` is one ``(w, h)`` for every resolution or one a resolution, the
    lowest first (the last repeated), powers of two. A 'jp2' or 'jph' file can carry an
    ``icc_profile`` (in place of the enumerated colour space), ``xml`` boxes, an ``xmp``
    packet and ``capture_resolution`` and ``display_resolution`` ``(across, down)`` in
    pixels per metre.

    ``color_space`` names the file's enumerated colour space in place of grey or sRGB by the
    number of colours: 'srgb' (16), 'grey' (17), 'sycc' (18) or 'cmyk' (12), as Pillow labels
    its YCbCr and CMYK modes; a 'jpx' file takes any number. The samples are written as
    given ('sycc' takes Y, Cb and Cr, and ``mct`` then defaults to off), and the default
    ``alpha`` takes one component past the space's colours for alpha.

    ``cinema_mode`` (Pillow's names) writes a digital-cinema codestream: three components of
    12 bits (``precision`` defaults to 12), as wide or as high as 2048x1080 or 4096x2160.
    It codes with the 9-7 (``lossless`` is ignored) and takes the profile's settings where
    the arguments keep their defaults: ``step`` 1/4096, 5 levels (4K: 6), 32x32 code-blocks,
    its precincts, CPRL, a tile-part a component, TLM, and its size caps (one value in
    ``rates`` may ask for less). What the profile does not admit is refused.

    ``codeblock_style`` is Part 1's code-block style, comma-separated: 'bypass', 'reset',
    'restart', 'causal', 'erterm', 'segmark'. The Part 2 options: ``decomposition``, each
    level's split, finest first (1 both ways, 2 across, 3 down; DFS; sets the levels); ``sub_levels``, each
    level's most sub-levels (1 to 3), or ``(most, splits)`` with each sub-band's split (0
    whole, 1 both ways, 2 across, 3 down; ADS); ``kernel``, the wavelet written as an
    arbitrary kernel ('rev53', 'irv53', 'irv97'; ATK); ``array_mct``, an irreversible
    component transform's decoding matrix row by row, or ``(matrix, offsets)`` (offsets
    default to the level shifts; needs ``lossless=False``); ``nlt='binary-complement'``,
    Amendment 3's transform of signed components (for floats stored as integers); and
    ``bypass_extension`` 1 to 3, with 'bypass', raw passes from an earlier bit-plane
    (Annex P); ``dc_offsets``, one a component, subtracted in place of the level shift (DCO,
    Annex B); and ``dead_zone``, the dead-zone adjustment -1 to below 1 of a lossy coding
    (variable scalar quantization, Annex C); ``tcq``, trellis coded quantization of a lossy
    coding (Annex D). ``nlt`` may also be ``('gamma', E, S, T, A, B)`` or ``('table', dmin,
    dmax, values)`` (Annex K): the samples are mapped by the inverse of the curve the decoder
    applies.
    """

class Mj2FrameInfo(TypedDict):
    codestream: bytes
    second_field: bytes | None
    time: int
    duration: int
    presentation: int | None

class Mj2Info(TypedDict):
    track: int
    width: int
    height: int
    timescale: int
    fields: tuple[int, int] | None
    top_first: bool
    jp2: Jp2Info
    frames: list[Mj2FrameInfo]

def mj2_frames(data: Data, *, track: int | None = None) -> Mj2Info:
    """The video track of a Motion JPEG 2000 file (or an MP4/QuickTime file of ``mjp2``
    samples), the first or ``track``: its frames' codestreams (two where a frame is two
    fields), times and durations in ``timescale`` units, and when each is shown
    (``presentation``: by composition offsets and the edit list; None where cut). ``fields``
    is the ``fiel`` box's field count and order; ``top_first`` whether a frame's first field
    holds its top line."""

class Mj2SampleInfo(TypedDict):
    data: bytes
    time: int
    duration: int
    presentation: int | None
    units: int

class Mj2TrackInfo(TypedDict, total=False):
    index: int
    id: int
    kind: str
    handler: str
    codec: str
    timescale: int
    duration: int
    language: str | None
    samples: int
    width: int
    height: int
    fields: tuple[int, int] | None
    channels: int
    sample_bits: int
    sample_rate: float
    edits: list[tuple[int, int, int]]
    sample_list: list[Mj2SampleInfo]

class Mj2Tracks(TypedDict):
    timescale: int
    duration: int
    tracks: list[Mj2TrackInfo]

def mj2_tracks(data: Data) -> Mj2Tracks:
    """The tracks of a Motion JPEG 2000 or other ISO media file: ``kind`` ('video',
    'audio' or 'other'), handler, codec (sample entry type), timing, a video track's size
    and fields, an audio track's channels, bits and rate, and the edit list (duration in
    the movie's timescale, media time, rate in 16.16)."""

def mj2_track_samples(data: Data, track: int) -> Mj2TrackInfo:
    """Track ``track``'s description (as ``mj2_tracks``) and its samples as stored, in
    ``sample_list``; no audio is decoded. QuickTime's uncompressed sound is read a chunk
    at a time, ``units`` sample frames each."""

def mj2_write(
    codestreams: Sequence[Data],
    *,
    timescale: int = 25,
    frame_duration: int = 1,
    second_fields: Sequence[Data] | None = None,
    top_first: bool = True,
    audio: Sequence[Data] = (),
) -> bytes:
    """A Motion JPEG 2000 file of one video track, a codestream a frame, all of one size
    and the same components. With ``second_fields``, each frame is two fields: its
    codestream, stored first, and the second field's; ``top_first`` says whether the first
    holds the frame's top line. The audio tracks of each file in ``audio`` (MP4, QuickTime
    or MJ2) are copied into the movie as stored."""

def jpx_codestreams(data: Data) -> list[bytes]:
    """The codestreams of a JPX file (or a JP2 or JPH one), fragments joined."""

def jpx_write(
    codestreams: Sequence[Data],
    *,
    color_spaces: Sequence[int] | None = None,
    fragment_size: int | None = None,
    layers: Sequence[dict[str, Any]] | None = None,
    composition: dict[str, Any] | None = None,
    extensions: Sequence[dict[str, Any]] | None = None,
    multiple_codestreams: bool = False,
) -> bytes:
    """A JPX file of codestreams, one compositing layer each. ``color_spaces`` are
    enumerated colour spaces (16 sRGB, 17 greyscale, 18 sYCC, ...), by default sRGB for
    three components or more and greyscale for fewer; ``fragment_size`` splits each
    codestream into fragments of at most that many bytes.

    ``layers`` are dicts: ``codestreams`` (numbers, or ``(codestream, xr, yr, xo, yo)``
    registrations), ``grid`` ``(xs, ys)``, ``opacity`` ('last', 'last-premultiplied' or a
    chroma key's values), ``channel_definitions`` ``(channel, type, association)`` triples,
    ``colour_params`` ``(primaries, transfer, matrix[, full_range])`` (H.273) and
    ``pixel_formats`` (int, mantissa, exponent, 'fixed:<n>', 'float:<n>', half, single, or
    codes). ``composition`` is a dict of ``width``, ``height``, ``loops`` and ``sets``, each
    set ``repeat`` (65535 without end), ``tick`` (ms) and ``instructions``, each any of
    ``offset`` ``(x, y)``, ``size`` ``(w, h)``, ``life`` ``(ticks, persist[, next_use])``,
    ``crop`` ``(x, y, w, h)`` and ``rotation`` ``(quarter_turns, flip)``. ``extensions`` are
    compositing layer extensions boxes: ``repeat``, ``codestreams`` (a replica's; the last
    ones given), ``groups`` (``layers`` and ``sets``) and ``life_start_ms``;
    ``multiple_codestreams`` puts their codestreams in a multiple codestream box."""
