# SPDX-License-Identifier: Apache-2.0
"""Tests of the Python bindings: round trips, options, containers and errors."""

import io
import threading

import numpy as np
import pytest

import emuella_j2k as j2k

RNG = np.random.default_rng(2026)


def smooth(h, w, c=None, dtype=np.uint8, lo=0, hi=255):
    """A smooth image with noise, so lossy coding has something to keep."""
    y, x = np.mgrid[0:h, 0:w]
    base = (np.sin(x / 7.0) + np.cos(y / 11.0) + 2) / 4
    shape = (h, w) if c is None else (h, w, c)
    if c is not None:
        base = np.stack([np.roll(base, k * 3, axis=1) for k in range(c)], axis=2)
    noise = RNG.normal(0, 0.02, shape)
    v = np.clip(base + noise, 0, 1) * (hi - lo) + lo
    return np.round(v).astype(dtype)


def psnr(a, b, peak):
    mse = np.mean((a.astype(np.float64) - b.astype(np.float64)) ** 2)
    return float("inf") if mse == 0 else 10 * np.log10(peak**2 / mse)


@pytest.mark.parametrize(
    "shape,dtype",
    [
        ((40, 57), np.uint8),
        ((40, 57, 3), np.uint8),
        ((33, 64, 4), np.uint8),
        ((40, 57), np.uint16),
        ((31, 45, 3), np.uint16),
        ((20, 30, 2), np.uint16),
    ],
)
@pytest.mark.parametrize("fmt", ["j2k", "jp2", "jph", "jpx"])
def test_lossless_round_trip(shape, dtype, fmt):
    hi = np.iinfo(dtype).max
    a = RNG.integers(0, hi + 1, size=shape, dtype=dtype)
    data = j2k.encode(a, format=fmt)
    out = j2k.decode(data)
    assert out.dtype == dtype
    assert out.shape == a.shape
    np.testing.assert_array_equal(out, a)


@pytest.mark.parametrize("dtype,lo,hi", [(np.int8, -128, 127), (np.int16, -32768, 32767)])
def test_signed_round_trip(dtype, lo, hi):
    a = RNG.integers(lo, hi + 1, size=(25, 37, 3), dtype=dtype)
    out = j2k.decode(j2k.encode(a))
    assert out.dtype == np.int16
    np.testing.assert_array_equal(out, a)
    assert j2k.info(j2k.encode(a))["components"][0]["signed"]


def test_int32_precision_from_data():
    a = RNG.integers(-(1 << 20), 1 << 20, size=(16, 16), dtype=np.int32)
    data = j2k.encode(a)
    assert j2k.info(data)["components"][0]["precision"] == 21
    out = j2k.decode(data)
    assert out.dtype == np.int32
    np.testing.assert_array_equal(out, a)


def test_explicit_precision():
    a = RNG.integers(0, 1024, size=(16, 20), dtype=np.uint16)
    data = j2k.encode(a, precision=10)
    assert j2k.info(data)["components"][0]["precision"] == 10
    np.testing.assert_array_equal(j2k.decode(data), a)
    with pytest.raises(ValueError):
        j2k.encode(a, precision=9)


def test_non_contiguous_input():
    a = RNG.integers(0, 256, size=(40, 60, 3), dtype=np.uint8)
    view = a[::2, ::3, ::-1]
    np.testing.assert_array_equal(j2k.decode(j2k.encode(view)), view)


@pytest.mark.parametrize("ht", [False, True])
def test_lossless_ht_and_mixed(ht):
    a = smooth(64, 80, 3)
    np.testing.assert_array_equal(j2k.decode(j2k.encode(a, ht=ht, mixed=ht)), a)


@pytest.mark.parametrize("ht", [False, True])
def test_lossy_step_psnr(ht):
    a = smooth(128, 128, 3)
    data = j2k.encode(a, lossless=False, step=1 / 128, ht=ht)
    assert not j2k.info(data)["reversible"]
    assert 35 < psnr(a, j2k.decode(data), 255) < 70
    assert len(data) < a.nbytes


def test_rates_layers():
    a = smooth(128, 128, 3)
    data = j2k.encode(a, lossless=False, rates=[0.25, 1.0, 4.0])
    assert j2k.info(data)["layers"] == 3
    assert len(data) <= 128 * 128 * 4 / 8 * 1.05
    q = [psnr(a, j2k.decode(data, layers=n), 255) for n in (1, 2, 3)]
    assert q[0] < q[1] < q[2]
    assert q[0] > 20


def test_psnr_layers():
    a = smooth(128, 128)
    data = j2k.encode(a, lossless=False, psnr=[30.0, 40.0])
    got = [psnr(a, j2k.decode(data, layers=n), 255) for n in (1, 2)]
    assert abs(got[0] - 30) < 3 and abs(got[1] - 40) < 3


def test_lossless_with_rate_layers_is_exact_at_the_end():
    a = smooth(64, 64, 3)
    data = j2k.encode(a, rates=[0.5, float("inf")])
    np.testing.assert_array_equal(j2k.decode(data), a)
    assert psnr(a, j2k.decode(data, layers=1), 255) < float("inf")


def test_reduce_and_area():
    a = RNG.integers(0, 256, size=(100, 150, 3), dtype=np.uint8)
    data = j2k.encode(a, levels=3, tiles=(64, 64))
    assert j2k.info(data)["tiles"] == 6
    assert j2k.decode(data, reduce=1).shape == (50, 75, 3)
    assert j2k.decode(data, reduce=3).shape == (13, 19, 3)
    part = j2k.decode(data, area=(30, 20, 110, 70))
    np.testing.assert_array_equal(part, a[20:70, 30:110])
    small = j2k.decode(data, area=(30, 20, 110, 70), reduce=1)
    assert small.shape == (25, 40, 3)


def test_components_selection():
    a = RNG.integers(0, 256, size=(20, 30, 3), dtype=np.uint8)
    data = j2k.encode(a, mct=False)
    np.testing.assert_array_equal(j2k.decode(data, components=[2]), a[:, :, 2])
    np.testing.assert_array_equal(j2k.decode(data, components=[2, 0]), a[:, :, [2, 0]])


@pytest.mark.parametrize("order", ["LRCP", "RLCP", "RPCL", "PCRL", "CPRL"])
def test_progressions_and_options(order):
    a = smooth(70, 90, 3)
    data = j2k.encode(
        a, progression=order, codeblock=(32, 16), sop=True, eph=True, tlm=True, plt=True,
        comment="hello", levels=4, tiles=(48, 48), threads=2,
    )
    assert b"\xff\x58" in data
    i = j2k.info(data)
    assert i["progression"] == order
    assert i["codeblock"] == (32, 16)
    assert i["levels"] == 4 and i["sop"] and i["eph"]
    assert "hello" in i["comments"]
    np.testing.assert_array_equal(j2k.decode(data), a)


def test_info_fields():
    a = smooth(48, 64, 4)
    i = j2k.info(j2k.encode(a, format="jp2"))
    assert i["format"] == "jp2" and i["codestreams"] == 1
    assert (i["width"], i["height"]) == (64, 48)
    assert len(i["components"]) == 4
    assert i["components"][0] == {
        "precision": 8, "signed": False, "subsampling": (1, 1), "width": 64, "height": 48
    }
    assert i["reversible"] and i["mct"] and not i["ht"]
    assert i["jp2"]["color_space_name"] == "sRGB"
    assert "cdef" in i["jp2"]["header_boxes"]
    h = j2k.info(j2k.encode(a[:, :, 0], format="jph"))
    assert h["format"] == "jph" and h["ht"] and h["jp2"]["color_space_name"] == "greyscale"
    assert j2k.info(j2k.encode(a[:, :, 0]))["jp2"] is None


@pytest.mark.parametrize("fmt", ["jp2", "jph", "jpx"])
def test_alpha_definitions(fmt):
    a = smooth(16, 12, 4)

    def defs(**kw):
        return j2k.info(j2k.encode(a, format=fmt, **kw))["jp2"]

    straight = [(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)]
    premultiplied = straight[:3] + [(3, 2, 0)]
    for alpha, want in [(None, straight), (True, straight), ("straight", straight),
                        ("premultiplied", premultiplied)]:
        got = defs(alpha=alpha)
        assert [tuple(d) for d in got["channel_definitions"]] == want, alpha
    for alpha in (False, "none"):
        assert "cdef" not in defs(alpha=alpha)["header_boxes"]
    with pytest.raises(ValueError):
        j2k.encode(a, format=fmt, alpha="sideways")
    with pytest.raises(Exception):
        j2k.encode(a[:, :, :3], format=fmt, alpha=True)
    with pytest.raises(ValueError):
        j2k.encode(a, alpha=True)


def test_input_kinds(tmp_path):
    a = smooth(20, 24)
    data = j2k.encode(a)
    for form in (data, bytearray(data), memoryview(data), np.frombuffer(data, np.uint8)):
        np.testing.assert_array_equal(j2k.decode(form), a)
    path = tmp_path / "a.j2k"
    path.write_bytes(data)
    np.testing.assert_array_equal(j2k.decode(path), a)
    np.testing.assert_array_equal(j2k.decode(str(path)), a)
    with pytest.raises(TypeError):
        j2k.decode(12345)


def test_subsampled_components_decode_to_a_list():
    y = smooth(41, 63)
    cb = smooth(21, 32)
    cr = smooth(21, 32) // 2
    data = j2k.encode([y, cb, cr], subsampling=[(1, 1), (2, 2), (2, 2)])
    i = j2k.info(data)
    assert (i["width"], i["height"]) == (63, 41)
    assert [c["subsampling"] for c in i["components"]] == [(1, 1), (2, 2), (2, 2)]
    assert not i["mct"]
    out = j2k.decode(data)
    assert isinstance(out, list) and len(out) == 3
    for got, want in zip(out, (y, cb, cr)):
        np.testing.assert_array_equal(got, want)
    lossy = j2k.decode(j2k.encode([y, cb, cr], subsampling=[(1, 1), (2, 2), (2, 2)],
                                  lossless=False, step=1 / 128))
    assert psnr(lossy[1], cb, 255) > 35
    with pytest.raises(ValueError):
        j2k.encode([y, cb], subsampling=[(1, 1), (3, 3)])
    with pytest.raises(ValueError):
        j2k.encode([y, cb])


def test_component_list_with_mixed_precisions():
    a = RNG.integers(0, 256, size=(10, 12), dtype=np.uint8)
    b = RNG.integers(-1000, 1000, size=(10, 12), dtype=np.int16)
    out = j2k.decode(j2k.encode((a, b)))
    assert out.dtype == np.int16
    np.testing.assert_array_equal(out[:, :, 0], a)
    np.testing.assert_array_equal(out[:, :, 1], b)


def test_mj2_round_trip():
    frames = [smooth(32, 40, 3) // (k + 1) for k in range(4)]
    cs = [j2k.encode(f) for f in frames]
    movie = j2k.mj2_write(cs, timescale=30, frame_duration=2)
    m = j2k.mj2_frames(movie)
    assert (m["width"], m["height"], m["timescale"]) == (40, 32, 30)
    assert [f["time"] for f in m["frames"]] == [0, 2, 4, 6]
    assert all(f["duration"] == 2 and f["second_field"] is None for f in m["frames"])
    assert [f["codestream"] for f in m["frames"]] == cs
    i = j2k.info(movie, frame=2)
    assert i["format"] == "mj2" and i["frames"] == 4 and i["timescale"] == 30
    for k, f in enumerate(frames):
        np.testing.assert_array_equal(j2k.decode(movie, frame=k), f)
    with pytest.raises(j2k.RequestError):
        j2k.decode(movie, frame=4)


@pytest.mark.parametrize("top_first", [True, False])
def test_mj2_fields_and_audio(top_first):
    frames = [smooth(32, 40, 3) // (k + 1) for k in range(3)]
    top = [j2k.encode(np.ascontiguousarray(f[0::2])) for f in frames]
    bottom = [j2k.encode(np.ascontiguousarray(f[1::2])) for f in frames]
    first, second = (top, bottom) if top_first else (bottom, top)
    audio_source = j2k.mj2_write(first, second_fields=second, top_first=top_first)
    movie = j2k.mj2_write(
        first, second_fields=second, top_first=top_first, timescale=30, audio=[]
    )
    m = j2k.mj2_frames(movie)
    assert m["fields"] == (2, 1 if top_first else 6) and m["top_first"] == top_first
    assert (m["width"], m["height"]) == (40, 32)
    for k, f in enumerate(frames):
        np.testing.assert_array_equal(j2k.decode(movie, frame=k), f)
        np.testing.assert_array_equal(
            j2k.decode(movie, frame=k, field=1), f[0::2] if top_first else f[1::2]
        )
        np.testing.assert_array_equal(
            j2k.decode(movie, frame=k, field=2), f[1::2] if top_first else f[0::2]
        )
    with pytest.raises(j2k.RequestError):
        j2k.decode(movie, area=(0, 0, 8, 8))
    t = j2k.mj2_tracks(movie)
    assert [x["kind"] for x in t["tracks"]] == ["video"]
    assert t["tracks"][0]["fields"] == m["fields"]
    # A file of no audio track is refused as a source of audio.
    with pytest.raises(j2k.RequestError):
        j2k.mj2_write(first, audio=[audio_source])
    s = j2k.mj2_track_samples(movie, 0)
    assert len(s["sample_list"]) == 3 and s["codec"] == "mjp2"


@pytest.mark.parametrize("fragment_size", [None, 100])
def test_jpx_round_trip(fragment_size):
    images = [smooth(30, 40, 3), smooth(20, 25), smooth(16, 16, 3, np.uint16, 0, 4095)]
    cs = [j2k.encode(im) for im in images]
    data = j2k.jpx_write(cs, color_spaces=[16, 17, 16], fragment_size=fragment_size)
    assert j2k.jpx_codestreams(data) == cs
    i = j2k.info(data, codestream=1)
    assert i["format"] == "jpx" and i["codestreams"] == 3
    assert i["jp2"]["color_space_name"] == "greyscale"
    for k, im in enumerate(images):
        np.testing.assert_array_equal(j2k.decode(data, codestream=k), im)
    with pytest.raises(j2k.RequestError):
        j2k.decode(data, codestream=3)


def test_jpx_layers_composition_and_extensions():
    grey = [j2k.encode(np.full((8, 8), v, np.uint8)) for v in (1, 10, 11, 12, 13)]
    life = lambda ticks, persist: {"life": (ticks, persist)}
    data = j2k.jpx_write(
        grey,
        layers=[
            {
                "codestreams": [(0, 1, 1, 0, 0)],
                "pixel_formats": ["fixed:4"],
                "colour_params": (9, 16, 9, False),
            }
        ],
        composition={
            "width": 8,
            "height": 8,
            "sets": [{"tick": 10, "instructions": [{"life": (1, True), "rotation": (1, True)}]}],
        },
        extensions=[
            {
                "repeat": 2,
                "codestreams": 2,
                "groups": [
                    {"layers": [{"codestreams": [1]}], "sets": [
                        {"repeat": 65535, "tick": 10, "instructions": [life(2, False)]}
                    ]},
                    {"layers": [{"codestreams": [2]}]},
                ],
                "life_start_ms": 10,
            }
        ],
        multiple_codestreams=True,
    )
    assert j2k.jpx_codestreams(data) == grey
    for box in (b"comp", b"jclx", b"jlxi", b"j2cx", b"j2ci", b"pxfm", b"creg"):
        assert box in data, box
    for k, v in enumerate((1, 10, 11, 12, 13)):
        assert (j2k.decode(data, codestream=k) == v).all()
    # Misspelt keys, wrong types and what the writer refuses.
    with pytest.raises(ValueError):
        j2k.jpx_write(grey[:1], layers=[{"codestream": [0]}])
    with pytest.raises(TypeError):
        j2k.jpx_write(grey[:1], composition={"width": 8, "height": 8, "sets": [{"tick": "x"}]})
    with pytest.raises(ValueError):
        j2k.jpx_write(grey[:1], layers=[{"pixel_formats": ["octal"]}])
    with pytest.raises(j2k.RequestError):
        j2k.jpx_write(grey, extensions=[{"repeat": 2, "codestreams": 2, "groups": [{"layers": [{}]}]}])


@pytest.mark.parametrize(
    "kw",
    [
        dict(codeblock_style="reset,causal,segmark"),
        dict(decomposition=[1, 2, 3, 1]),
        dict(sub_levels=[2]),
        dict(sub_levels=([3, 1], [3, 2, 0, 3, 0, 0, 2, 0, 3])),
        dict(kernel="rev53", decomposition=[1, 1, 2]),
        dict(nlt="binary-complement"),
        dict(codeblock_style="bypass", bypass_extension=2),
        dict(dc_offsets=[-300]),
    ],
)
def test_part2_options_lossless(kw):
    a = RNG.integers(-2048, 2048, size=(29, 35), dtype=np.int16)
    out = j2k.decode(j2k.encode(a, precision=12, **kw))
    np.testing.assert_array_equal(out, a)


def test_part2_array_mct_and_kernel():
    a = smooth(32, 32, 3)
    # A decoding matrix that undoes nothing much: the identity with a little mixing.
    m = [1.0, 0.0, 0.0, 0.25, 1.0, 0.0, 0.0, 0.0, 1.0]
    out = j2k.decode(j2k.encode(a, lossless=False, step=1 / 1024, array_mct=m, mct=False))
    assert out.shape == a.shape
    out = j2k.decode(j2k.encode(a, lossless=False, step=1 / 1024, kernel="irv97"))
    assert np.abs(out.astype(int) - a.astype(int)).max() <= 3
    with pytest.raises(ValueError):
        j2k.encode(a, array_mct=m)
    with pytest.raises(ValueError):
        j2k.encode(a, kernel="haar")
    with pytest.raises(ValueError):
        j2k.encode(a, nlt="gamma")
    with pytest.raises(ValueError):
        j2k.encode(a, codeblock_style="fast")
    with pytest.raises(TypeError):
        j2k.encode(a, sub_levels="two")
    with pytest.raises(j2k.J2kError):
        j2k.encode(a, bypass_extension=1)
    out = j2k.decode(j2k.encode(a, lossless=False, step=1 / 1024, dead_zone=-0.25))
    assert np.abs(out.astype(int) - a.astype(int)).max() <= 4
    with pytest.raises(j2k.J2kError):
        j2k.encode(a, dead_zone=0.25)
    with pytest.raises(j2k.J2kError):
        j2k.encode(a, dc_offsets=[1, 2])
    out = j2k.decode(j2k.encode(a, lossless=False, step=1 / 1024, tcq=True))
    assert np.abs(out.astype(int) - a.astype(int)).max() <= 4
    with pytest.raises(j2k.J2kError):
        j2k.encode(a, tcq=True)
    ramp = np.arange(256, dtype=np.uint8).reshape(16, 16)
    gamma = ("gamma", 0.45, 4.5, 0.081, 1.099, 0.099)
    out = j2k.decode(j2k.encode(ramp, nlt=gamma))
    assert np.abs(out.astype(int) - ramp.astype(int)).max() <= 2
    out = j2k.decode(j2k.encode(ramp, nlt=("table", 0.0, 1.0, [0.0, 0.5, 0.75, 1.0])))
    assert np.abs(out.astype(int) - ramp.astype(int)).max() <= 1
    with pytest.raises(TypeError):
        j2k.encode(ramp, nlt=("gamma", 1.0))


def test_errors():
    data = j2k.encode(smooth(40, 40, 3))
    assert issubclass(j2k.TruncatedError, j2k.CorruptError)
    for cls in (j2k.CorruptError, j2k.UnsupportedError, j2k.LimitError, j2k.RequestError):
        assert issubclass(cls, j2k.J2kError)
    with pytest.raises(j2k.J2kError):
        j2k.decode(b"not a jpeg 2000 file")
    with pytest.raises(j2k.CorruptError):
        j2k.decode(data[:60])
    with pytest.raises(j2k.LimitError):
        j2k.decode(data, max_samples=100)
    with pytest.raises(j2k.RequestError):
        j2k.decode(data, area=(100, 100, 200, 200))
    with pytest.raises(j2k.RequestError):
        j2k.decode(data, codestream=1)
    with pytest.raises(j2k.RequestError):
        j2k.decode(data, components=[7])
    with pytest.raises(ValueError):
        j2k.encode(smooth(8, 8), lossless=True, step=0.01)
    with pytest.raises(ValueError):
        j2k.encode(smooth(8, 8), format="jp2", ht=True)
    with pytest.raises(ValueError):
        j2k.encode(smooth(8, 8), progression="XYZ")
    with pytest.raises(ValueError):
        j2k.encode(smooth(8, 8), codeblock=(48, 64))
    with pytest.raises(TypeError):
        j2k.encode(np.zeros((8, 8), np.float32))
    with pytest.raises(TypeError):
        j2k.encode([[1, 2], [3, 4]])
    with pytest.raises(ValueError):
        j2k.encode(np.zeros((2, 2, 2, 2), np.uint8))


def test_truncated_tail_is_an_error_or_partial():
    data = j2k.encode(smooth(64, 64, 3))
    try:
        out = j2k.decode(data[: len(data) // 2])
    except j2k.J2kError:
        return
    assert out.shape == (64, 64, 3)


def test_threads_agree_and_release_the_gil():
    a = smooth(256, 256, 3)
    data = j2k.encode(a, lossless=False, step=1 / 64, threads=1)
    assert j2k.encode(a, lossless=False, step=1 / 64, threads=2) == data
    ref = j2k.decode(data, threads=1)
    np.testing.assert_array_equal(j2k.decode(data, threads=2), ref)
    np.testing.assert_array_equal(j2k.decode(data), ref)
    results = [None] * 4

    def work(k):
        results[k] = j2k.decode(data, threads=1)

    pool = [threading.Thread(target=work, args=(k,)) for k in range(4)]
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    for r in results:
        np.testing.assert_array_equal(r, ref)


def test_version():
    assert isinstance(j2k.__version__, str)


# Pillow parity: origin, tile origin and precincts; JP2 metadata; sRGB rendering.
XMP = b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF/></x:xmpmeta>'


@pytest.mark.parametrize(
    "kw",
    [
        {"origin": (16, 16)},
        {"origin": (5, 3), "tiles": (16, 16), "tile_origin": (2, 1)},
        {"precincts": (32, 32)},
        {"precincts": [(8, 8), (16, 16), (32, 32)], "levels": 3},
        {"origin": (7, 3), "subsampling": [(1, 1), (2, 2), (2, 2)]},
    ],
)
def test_origin_tile_origin_precincts_round_trip(kw):
    a = smooth(37, 53, 3)
    if "subsampling" in kw:
        # The chroma's grid from an origin of (7, 3): ceil(x1 / 2) - ceil(x0 / 2) columns.
        x0, y0 = kw["origin"]
        h = -(-(y0 + 37) // 2) - (-(-y0 // 2))
        w = -(-(x0 + 53) // 2) - (-(-x0 // 2))
        a = [a[..., 0], a[:h, :w, 1], a[:h, :w, 2]]
    data = j2k.encode(a, **kw)
    info = j2k.info(data)
    assert info["origin"] == kw.get("origin", (0, 0))
    assert info["tile_origin"] == kw.get("tile_origin", (0, 0))
    assert (info["width"], info["height"]) == (53, 37)
    out = j2k.decode(data)
    if isinstance(a, list):
        for got, want in zip(out, a):
            np.testing.assert_array_equal(got, want)
    else:
        np.testing.assert_array_equal(out, a)


@pytest.mark.parametrize(
    "kw",
    [
        {"precincts": (3, 4)},
        {"precincts": []},
        {"precincts": "big"},
        {"origin": (8, 8), "tiles": (16, 16), "tile_origin": (9, 0)},
    ],
)
def test_bad_origin_or_precincts(kw):
    with pytest.raises((ValueError, TypeError, j2k.J2kError)):
        j2k.encode(smooth(20, 20), **kw)


def test_jp2_metadata_round_trip():
    profile = bytes(range(256)) * 2  # Stored as given; only a decode with to_srgb parses it.
    data = j2k.encode(
        smooth(20, 30, 3), format="jp2", icc_profile=profile, xml=["<a/>", "<b/>"],
        xmp=XMP, capture_resolution=(11811.0, 3937.0), display_resolution=(2834.5, 2834.5),
    )
    info = j2k.info(data)
    assert info["xml"] == ["<a/>", "<b/>"]
    assert info["xmp"] == XMP
    jp2 = info["jp2"]
    assert jp2["icc"] and jp2["icc_profile"] == profile
    assert jp2["capture_resolution"] == pytest.approx((11811.0, 3937.0), rel=1e-4)
    assert jp2["display_resolution"] == pytest.approx((2834.5, 2834.5), rel=1e-4)


def test_jp2_metadata_absent():
    info = j2k.info(j2k.encode(smooth(8, 8), format="jp2"))
    assert info["xml"] == [] and info["xmp"] is None
    assert info["jp2"]["icc_profile"] is None
    assert info["jp2"]["capture_resolution"] is None
    bare = j2k.info(j2k.encode(smooth(8, 8)))
    assert bare["jp2"] is None and bare["xml"] == [] and bare["xmp"] is None


@pytest.mark.parametrize("fmt", ["j2k", "jpx"])
def test_metadata_needs_jp2(fmt):
    with pytest.raises(ValueError, match="jp2"):
        j2k.encode(smooth(8, 8), format=fmt, xml="<a/>")


def test_to_srgb_leaves_srgb_and_grey_alone():
    for c in (None, 3, 4):
        a = smooth(16, 16, c)
        np.testing.assert_array_equal(j2k.decode(j2k.encode(a, format="jp2"), to_srgb=True), a)


def test_to_srgb_refuses_a_component_selection():
    with pytest.raises(ValueError, match="to_srgb"):
        j2k.decode(j2k.encode(smooth(8, 8, 3), format="jp2"), components=[0], to_srgb=True)


def test_to_srgb_of_sycc():
    # sYCC by hand: our JP2 writer says sRGB, so the colour space goes in through JPX.
    rgb = smooth(24, 24, 3).astype(np.float64)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    y = 0.299 * r + 0.587 * g + 0.114 * b
    ycc = np.stack([y, (b - y) / 1.772 + 128, (r - y) / 1.402 + 128], axis=2)
    ycc = np.clip(np.round(ycc), 0, 255).astype(np.uint8)
    data = j2k.jpx_write([j2k.encode(ycc, mct=False)], color_spaces=[18])
    assert j2k.info(data)["jp2"]["color_space_name"] == "sYCC"
    out = j2k.decode(data, to_srgb=True).astype(int)
    assert np.abs(out - rgb).max() <= 2


# Black-box comparison with Pillow's JPEG 2000 plugin (OpenJPEG), where it has one.
PIL = pytest.importorskip("PIL")
from PIL import Image, features  # noqa: E402

needs_openjpeg = pytest.mark.skipif(
    not features.check("jpg_2000"), reason="Pillow lacks OpenJPEG"
)


@needs_openjpeg
@pytest.mark.parametrize("fmt", ["j2k", "jp2"])
@pytest.mark.parametrize("c", [None, 3, 4])
def test_pillow_reads_ours(fmt, c):
    a = smooth(50, 70, c)
    with Image.open(io.BytesIO(j2k.encode(a, format=fmt))) as im:
        np.testing.assert_array_equal(np.asarray(im), a)


@needs_openjpeg
@pytest.mark.parametrize("fmt", ["jp2", "jpx"])
@pytest.mark.parametrize("c", [2, 4])
def test_pillow_takes_our_alpha_as_alpha(fmt, c):
    a = smooth(30, 20, c)
    with Image.open(io.BytesIO(j2k.encode(a, format=fmt))) as im:
        assert im.mode == ("LA" if c == 2 else "RGBA")
        np.testing.assert_array_equal(np.asarray(im), a)


@needs_openjpeg
def test_pillow_reads_our_lossy_alike():
    a = smooth(96, 96, 3)
    data = j2k.encode(a, lossless=False, step=1 / 64)
    with Image.open(io.BytesIO(data)) as im:
        theirs = np.asarray(im)
    np.testing.assert_array_equal(j2k.decode(data), theirs)


@needs_openjpeg
@pytest.mark.parametrize("irreversible", [False, True])
@pytest.mark.parametrize("mode", ["L", "RGB", "RGBA"])
def test_we_read_pillows(mode, irreversible):
    channels = {"L": None, "RGB": 3, "RGBA": 4}[mode]
    a = smooth(60, 44, channels)
    buf = io.BytesIO()
    Image.fromarray(a).save(
        buf, "JPEG2000", irreversible=irreversible, quality_mode="rates",
        quality_layers=[20, 5] if irreversible else None,
        no_jp2=False,
    )
    ours = j2k.decode(buf.getvalue())
    buf.seek(0)
    with Image.open(buf) as im:
        np.testing.assert_array_equal(ours, np.asarray(im))
    if not irreversible:
        np.testing.assert_array_equal(ours, a)


@needs_openjpeg
@pytest.mark.parametrize(
    "kw",
    [
        {"origin": (16, 16)},
        {"origin": (5, 3), "tiles": (16, 16), "tile_origin": (2, 1)},
        {"precincts": (32, 32)},
        {"precincts": [(8, 8), (16, 16), (32, 32)], "levels": 3},
    ],
)
def test_pillow_reads_our_origin_and_precincts(kw):
    a = smooth(37, 53, 3)
    with Image.open(io.BytesIO(j2k.encode(a, format="jp2", **kw))) as im:
        np.testing.assert_array_equal(np.asarray(im), a)


@needs_openjpeg
@pytest.mark.parametrize(
    "kw",
    [
        # OpenJPEG takes an offset only with tiles.
        {"offset": (16, 16), "tile_size": (64, 64)},
        {"offset": (5, 3), "tile_size": (16, 16), "tile_offset": (2, 1)},
        {"precinct_size": (32, 32), "codeblock_size": (16, 16)},
    ],
)
def test_we_read_pillows_offset_and_precincts(kw):
    a = smooth(37, 53, 3)
    buf = io.BytesIO()
    Image.fromarray(a).save(buf, "JPEG2000", no_jp2=False, **kw)
    info = j2k.info(buf.getvalue())
    assert info["origin"] == kw.get("offset", (0, 0))
    assert info["tile_origin"] == kw.get("tile_offset", (0, 0))
    np.testing.assert_array_equal(j2k.decode(buf.getvalue()), a)


@needs_openjpeg
def test_pillow_reads_our_resolution_as_dpi():
    data = j2k.encode(smooth(8, 8, 3), format="jp2", capture_resolution=(300 / 0.0254, 72 / 0.0254))
    with Image.open(io.BytesIO(data)) as im:
        assert im.info["dpi"] == pytest.approx((300, 72), rel=1e-3)


def _pillow_has_jp2_xmp():
    buf = io.BytesIO()
    try:
        Image.new("L", (4, 4)).save(buf, "JPEG2000", no_jp2=False, xmp=XMP)
    except (TypeError, OSError):
        return False
    return XMP in buf.getvalue()


@needs_openjpeg
@pytest.mark.skipif(
    not features.check("jpg_2000") or not _pillow_has_jp2_xmp(),
    reason="this Pillow neither reads nor writes JPEG 2000 XML and XMP",
)
def test_xml_and_xmp_both_ways_with_pillow():
    data = j2k.encode(smooth(8, 8, 3), format="jp2", xml=["<a/>", "<b/>"], xmp=XMP)
    with Image.open(io.BytesIO(data)) as im:
        assert im.info["xmp"] == XMP
        assert im.info["xml"] == [b"<a/>", b"<b/>"]
    buf = io.BytesIO()
    Image.fromarray(smooth(8, 8, 3)).save(buf, "JPEG2000", no_jp2=False, xml=b"<c/>", xmp=XMP)
    info = j2k.info(buf.getvalue())
    assert info["xml"] == ["<c/>"] and info["xmp"] == XMP


@needs_openjpeg
@pytest.mark.parametrize("irreversible", [False, True])
def test_to_srgb_of_pillows_ycbcr_matches_pillow(irreversible):
    a = smooth(40, 48, 3)
    buf = io.BytesIO()
    Image.fromarray(a).convert("YCbCr").save(buf, "JPEG2000", irreversible=irreversible, no_jp2=False)
    data = buf.getvalue()
    assert j2k.info(data)["jp2"]["color_space_name"] == "sYCC"
    with Image.open(io.BytesIO(data)) as im:
        theirs = np.asarray(im.convert("RGB")).astype(int)
    # OpenJPEG converts in integers, we in floating point: within one code value.
    assert np.abs(j2k.decode(data, to_srgb=True).astype(int) - theirs).max() <= 1


@needs_openjpeg
def test_to_srgb_through_an_srgb_icc_profile_is_identity():
    ImageCms = pytest.importorskip("PIL.ImageCms")
    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes()
    a = smooth(20, 30, 3)
    data = j2k.encode(a, format="jp2", icc_profile=profile)
    assert j2k.info(data)["jp2"]["icc_profile"] == profile
    np.testing.assert_array_equal(j2k.decode(data, to_srgb=True), a)


def _openjpeg_at_least(*version):
    found = features.version("jpg_2000") or "0"
    return tuple(int(p) for p in found.split(".")[:3]) >= version


@needs_openjpeg
@pytest.mark.parametrize("mode,space", [("YCbCr", "sycc"), ("CMYK", "cmyk")])
def test_colour_spaces_as_pillow_labels_them(mode, space):
    if mode == "CMYK" and not _openjpeg_at_least(2, 5, 3):
        pytest.skip("OpenJPEG before 2.5.3 does not write CMYK")
    a = smooth(30, 40, 4 if mode == "CMYK" else 3)
    ours = j2k.encode(a, format="jp2", color_space=space)
    buf = io.BytesIO()
    Image.fromarray(a, mode).save(buf, "JPEG2000", no_jp2=False)
    theirs = buf.getvalue()
    mine, pillows = j2k.info(ours)["jp2"], j2k.info(theirs)["jp2"]
    for key in ("color_space", "channel_definitions", "header_boxes"):
        assert mine[key] == pillows[key], key
    np.testing.assert_array_equal(j2k.decode(ours), a)
    with Image.open(io.BytesIO(ours)) as im, Image.open(io.BytesIO(theirs)) as their_im:
        # Pillow keeps CMYK and shows sYCC as RGB, ours as its own.
        np.testing.assert_array_equal(np.asarray(im), np.asarray(their_im))
        if mode == "CMYK":
            assert im.mode == "CMYK"
            np.testing.assert_array_equal(np.asarray(im), a)


def test_colour_space_choices():
    a = smooth(12, 10, 4)
    cmyk = j2k.info(j2k.encode(a, format="jp2", color_space=12))["jp2"]
    assert cmyk["color_space_name"] == "CMYK"
    rgba = j2k.info(j2k.encode(a, format="jp2"))["jp2"]
    assert rgba["color_space_name"] == "sRGB" and len(rgba["channel_definitions"]) == 4
    # CMYK and alpha, and a JPX layer named CMYK.
    five = smooth(12, 10, 5)
    info = j2k.info(j2k.encode(five, format="jp2", color_space="cmyk"))["jp2"]
    assert len(info["channel_definitions"]) == 5
    jpx = j2k.encode(a, format="jpx", color_space="cmyk")
    np.testing.assert_array_equal(j2k.decode(jpx), a)
    for bad in [
        dict(format="j2k", color_space="cmyk"),
        dict(format="jp2", color_space="lab"),
        dict(format="jp2", color_space=14),
    ]:
        with pytest.raises((ValueError, j2k.RequestError)):
            j2k.encode(a, **bad)
    with pytest.raises(j2k.RequestError):
        j2k.encode(smooth(12, 10, 3), format="jp2", color_space="cmyk")


@needs_openjpeg
def test_cinema_mode_as_pillow_codes_it():
    # Pillow writes cinema from 8-bit images (OpenJPEG then drops the profile's Rsiz); ours
    # takes the profile's 12 bits. The coding style is the same.
    rgb = smooth(1080, 2048, 3)
    buf = io.BytesIO()
    Image.fromarray(rgb).save(buf, "JPEG2000", cinema_mode="cinema2k-24")
    theirs = j2k.info(buf.getvalue())
    a = rgb.astype(np.uint16) << 4
    data = j2k.encode(a, cinema_mode="cinema2k-24")
    ours = j2k.info(data)
    for key in ("progression", "codeblock", "levels", "layers", "tiles", "reversible"):
        assert ours[key] == theirs[key], key
    assert len(data) <= 1_302_083
    assert data[6:8] == b"\x00\x03"  # Rsiz: 2K digital cinema
    mse = ((j2k.decode(data).astype(float) - a) ** 2).mean()
    assert 10 * np.log10(4095**2 / mse) > 30  # a noisy image at the cap


def test_cinema_mode_choices():
    a = np.zeros((8, 4096, 3), np.uint16)
    assert j2k.encode(a, cinema_mode="cinema4k-24")[6:8] == b"\x00\x04"
    for bad in [
        dict(cinema_mode="cinema8k"),
        dict(cinema_mode="cinema2k-24"),  # 4096 wide
        dict(cinema_mode="cinema4k-24", rates=[1, 2]),
        dict(cinema_mode="cinema4k-24", progression="RPCL"),
    ]:
        with pytest.raises((ValueError, j2k.RequestError)):
            j2k.encode(a, **bad)
    with pytest.raises((ValueError, j2k.RequestError)):
        j2k.encode(np.zeros((8, 4096, 3), np.uint8), cinema_mode="cinema4k-24")
