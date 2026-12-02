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
        a, progression=order, codeblock=(32, 16), sop=True, eph=True, tlm=True,
        comment="hello", levels=4, tiles=(48, 48), threads=2,
    )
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
