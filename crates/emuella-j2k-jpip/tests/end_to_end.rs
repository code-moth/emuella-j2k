// SPDX-License-Identifier: Apache-2.0
//! A server on a localhost socket, clients asking it for windows, and the codestreams they
//! rebuild decoded and compared with the engine's direct decodes of the same windows.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use emuella_j2k_engine::{
    self as engine, DecodeParams, EncodeComponent, EncodeParams, PackedHeaders, Plane, Progression,
    TileParts,
};
use emuella_j2k_jpip::stream::eor;
use emuella_j2k_jpip::{
    Client, Config, Limits, Request, Round, Server, ServerHandle, StreamType, View,
};

fn samples(w: u32, h: u32, comps: usize, seed: u32) -> Vec<Vec<i32>> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..comps)
        .map(|c| {
            (0..w * h)
                .map(|i| {
                    let (x, y) = ((i % w) as i32, (i / w) as i32);
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let noise = ((state >> 16) % 24) as i32;
                    ((x * 3 + y * 2 + c as i32 * 40 + ((x * y) >> 5)) % 230 + noise).clamp(0, 255)
                })
                .collect()
        })
        .collect()
}

fn encode(w: u32, h: u32, comps: usize, params: EncodeParams) -> Vec<u8> {
    let planes = samples(w, h, comps, w ^ h);
    let input: Vec<EncodeComponent<'_>> = planes
        .iter()
        .map(|p| EncodeComponent {
            samples: p,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    engine::encode(
        &input,
        &EncodeParams {
            width: w,
            height: h,
            ..params
        },
    )
    .unwrap()
}

struct Fixture {
    name: &'static str,
    components: usize,
    bytes: Vec<u8>,
}

fn fixtures() -> Vec<Fixture> {
    vec![
        // Part 1 lossless, tiled from an offset origin, small precincts, three layers, RPCL,
        // SOP and EPH.
        Fixture {
            name: "tiled.j2k",
            components: 3,
            bytes: encode(
                203,
                151,
                3,
                EncodeParams {
                    tile_size: Some((96, 80)),
                    levels: 3,
                    code_block: (4, 4),
                    precincts: vec![(4, 4), (4, 4), (5, 5), (5, 5)],
                    progression: Progression::Rpcl,
                    layers: vec![0.6, 2.0, f64::INFINITY],
                    sop: true,
                    eph: true,
                    ..EncodeParams::default()
                },
            ),
        },
        // HTJ2K lossless, one tile, precincts, PCRL, two layers.
        Fixture {
            name: "ht.j2c",
            components: 3,
            bytes: encode(
                190,
                130,
                3,
                EncodeParams {
                    ht: true,
                    levels: 4,
                    code_block: (5, 5),
                    precincts: vec![(5, 5), (5, 5), (6, 6), (6, 6), (6, 6)],
                    progression: Progression::Pcrl,
                    layers: vec![1.0, f64::INFINITY],
                    ..EncodeParams::default()
                },
            ),
        },
        // The 9-7, packed headers in PPM, CPRL, in a JP2 file.
        Fixture {
            name: "lossy.jp2",
            components: 3,
            bytes: encode(
                160,
                120,
                3,
                EncodeParams {
                    reversible: false,
                    levels: 3,
                    code_block: (4, 4),
                    precincts: vec![(4, 4), (5, 5), (5, 5), (6, 6)],
                    progression: Progression::Cprl,
                    packed_headers: PackedHeaders::Main,
                    layers: vec![0.5, 1.5, 4.0],
                    jp2: true,
                    ..EncodeParams::default()
                },
            ),
        },
        // One component, PPT, a tile-part a resolution, LRCP, tiles.
        Fixture {
            name: "gray.j2k",
            components: 1,
            bytes: encode(
                140,
                100,
                1,
                EncodeParams {
                    tile_size: Some((64, 64)),
                    levels: 2,
                    code_block: (4, 4),
                    precincts: vec![(4, 4), (5, 5), (5, 5)],
                    packed_headers: PackedHeaders::TileParts,
                    tile_parts: TileParts::ByResolution,
                    layers: vec![1.0, f64::INFINITY],
                    ..EncodeParams::default()
                },
            ),
        },
    ]
}

fn start(dir: &PathBuf) -> ServerHandle {
    let server = Arc::new(Server::new(dir, Config::default()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    server.spawn(listener).unwrap()
}

fn setup(tag: &str) -> (PathBuf, Vec<Fixture>, ServerHandle) {
    let dir = std::env::temp_dir().join(format!("emj-jpip-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fx = fixtures();
    for f in &fx {
        std::fs::write(dir.join(f.name), &f.bytes).unwrap();
    }
    let handle = start(&dir);
    (dir, fx, handle)
}

fn decode_window(file: &[u8], view: &View, layers: Option<u16>) -> Vec<Plane> {
    let (cs, _) = engine::codestream_of(file).unwrap();
    let cs = engine::parse(cs).unwrap();
    engine::decode(
        &cs,
        &DecodeParams {
            area: Some(view.area),
            reduce: view.reduce,
            components: view.components.clone(),
            layers,
            ..DecodeParams::default()
        },
    )
    .unwrap()
}

fn window(fsiz: Option<(u32, u32)>, roff: (u32, u32), rsiz: (u32, u32)) -> Request {
    Request {
        fsiz: fsiz.map(|(x, y)| (x, y, Round::Down)),
        roff: Some(roff),
        rsiz: Some(rsiz),
        ..Request::default()
    }
}

/// Ask for `req`, then check that the rebuilt codestream decodes the window, to the layers
/// asked, as the file does; and, where the cache held nothing before, that it holds no more
/// layers than asked.
fn check(client: &mut Client, original: &[u8], req: Request, what: &str) -> usize {
    let fresh = client.cache.total() == 0;
    let r = client.request(req.clone()).unwrap();
    assert_eq!(r.eor, Some(eor::WINDOW_DONE), "{what}");
    let view = client.cache.resolve(&req).unwrap();
    let rebuilt = client.cache.codestream().unwrap();
    let want = decode_window(original, &view, req.layers);
    let got = decode_window(&rebuilt, &view, req.layers);
    assert!(got == want, "{what}: the window differs");
    if fresh {
        let got = decode_window(&rebuilt, &view, None);
        assert!(
            got == want,
            "{what}: the window differs, decoded to every layer"
        );
    }
    r.bytes
}

/// The full frame of a file's codestream (Eq. C-1, r = 0).
fn full(bytes: &[u8]) -> (u32, u32) {
    let (cs, _) = engine::codestream_of(bytes).unwrap();
    emuella_j2k_jpip::view::frame_size(&engine::parse(cs).unwrap().header, 0)
}

/// A request for the whole image at full resolution: without `fsiz` a request asks for
/// headers only (T.808 C.4.2).
fn whole(bytes: &[u8]) -> Request {
    Request {
        fsiz: Some((full(bytes).0, full(bytes).1, Round::Down)),
        ..Request::default()
    }
}

fn views(f: &Fixture) -> Vec<(Request, &'static str)> {
    let (components, all) = (f.components, Some(full(&f.bytes)));
    let mut v = vec![
        (whole(&f.bytes), "the whole image"),
        (
            window(all, (37, 21), (50, 40)),
            "a region at full resolution",
        ),
        (
            window(Some((80, 60)), (10, 12), (30, 20)),
            "a region at a lower resolution",
        ),
        (
            Request {
                layers: Some(1),
                ..window(all, (90, 50), (45, 33))
            },
            "the first layer of a region",
        ),
        (
            Request {
                comps: Some(vec![(components as u32 - 1, None)]),
                ..window(Some((40, 30)), (3, 4), (20, 17))
            },
            "one component of a region",
        ),
    ];
    v.push((
        Request {
            fsiz: Some((33, 33, Round::Up)),
            ..Request::default()
        },
        "a thumbnail rounded up",
    ));
    v
}

#[test]
fn windows_rebuild_as_direct_decodes() {
    let (dir, fx, server) = setup("windows");
    let url = format!("http://{}/jpip", server.addr);
    for f in &fx {
        for (req, what) in views(f) {
            // Each view from an empty cache, statelessly.
            let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
            let what = format!("{}: {what}", f.name);
            check(&mut client, &f.bytes, req, &what);
        }
    }
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sessions_and_cache_models_send_increments() {
    let (dir, fx, server) = setup("sessions");
    let url = format!("http://{}/jpip", server.addr);
    for f in &fx {
        for session in [true, false] {
            let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
            client.want_session = session;
            let mut first = 0;
            for (k, (req, what)) in views(f).into_iter().enumerate() {
                let what = format!("{} (session {session}): {what}", f.name);
                let bytes = check(&mut client, &f.bytes, req, &what);
                if k == 0 {
                    first = bytes;
                } else {
                    // The whole image is held: nothing but the EOR is left to send.
                    assert!(bytes <= 3, "{what}: {bytes} bytes after the whole image");
                }
            }
            assert!(first > 3);
            assert_eq!(client.cid.is_some(), session);
            client.close().unwrap();
        }
        // A session asked for the windows smallest first sends each increment once: the bytes
        // received add up to no more than one whole-image response.
        let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
        client.want_session = true;
        let mut total = 0;
        for (req, what) in views(f).into_iter().rev() {
            total += check(&mut client, &f.bytes, req, &format!("{}: {what}", f.name));
        }
        let mut fresh = Client::new(&url, f.name, Limits::default()).unwrap();
        let whole = check(&mut fresh, &f.bytes, whole(&f.bytes), f.name);
        assert!(
            total <= whole + 64 * views(f).len(),
            "{}: {total} > {whole}",
            f.name
        );
    }
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn byte_limits_resume_to_the_same_samples() {
    let (dir, fx, server) = setup("len");
    let url = format!("http://{}/jpip", server.addr);
    for f in &fx {
        let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
        client.want_session = true;
        let req = window(Some((100, 75)), (5, 9), (70, 50));
        let mut rounds = 0;
        loop {
            let r = client
                .request(Request {
                    len: Some(700),
                    ..req.clone()
                })
                .unwrap();
            assert!(r.bytes <= 703, "{}: {} bytes", f.name, r.bytes);
            rounds += 1;
            if r.eor == Some(eor::WINDOW_DONE) {
                break;
            }
            assert_eq!(r.eor, Some(eor::BYTE_LIMIT));
            // Whatever has arrived rebuilds into a codestream that decodes.
            if let Ok(rebuilt) = client.cache.codestream() {
                let view = client.cache.resolve(&req).unwrap();
                decode_window(&rebuilt, &view, None);
            }
            assert!(rounds < 1000);
        }
        assert!(rounds > 1, "{}", f.name);
        let view = client.cache.resolve(&req).unwrap();
        let got = decode_window(&client.cache.codestream().unwrap(), &view, None);
        assert!(got == decode_window(&f.bytes, &view, None), "{}", f.name);
    }
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn jp2_metadata_and_jpt_streams() {
    let (dir, fx, server) = setup("jp2");
    let url = format!("http://{}/jpip", server.addr);
    // The JP2 file's boxes come back around the rebuilt codestream.
    let f = fx.iter().find(|f| f.name == "lossy.jp2").unwrap();
    let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
    let req = Request {
        metareq: Some("[jp2h]".into()),
        ..window(Some((80, 60)), (0, 0), (40, 30))
    };
    client.request(req.clone()).unwrap();
    let file = client.cache.file().unwrap();
    let (_, info) = engine::codestream_of(&file).unwrap();
    let (_, want) = engine::codestream_of(&f.bytes).unwrap();
    assert_eq!(format!("{info:?}"), format!("{want:?}"));
    let view = client.cache.resolve(&req).unwrap();
    assert!(decode_window(&file, &view, None) == decode_window(&f.bytes, &view, None));

    // Tile data-bins for the tiles a window meets.
    for f in fx.iter().filter(|f| f.name != "lossy.jp2") {
        let mut client = Client::new(&url, f.name, Limits::default()).unwrap();
        let req = Request {
            stream_types: vec![StreamType::Jpt],
            ..window(Some(full(&f.bytes)), (70, 40), (40, 30))
        };
        let r = client.request(req.clone()).unwrap();
        assert_eq!(r.eor, Some(eor::WINDOW_DONE));
        let view = client.cache.resolve(&req).unwrap();
        let got = decode_window(&client.cache.codestream().unwrap(), &view, None);
        assert!(got == decode_window(&f.bytes, &view, None), "{}", f.name);
    }
    // PPM's packet headers are not in its tile-parts: no JPT-stream of it.
    let mut client = Client::new(&url, "lossy.jp2", Limits::default()).unwrap();
    let r = client.request(Request {
        stream_types: vec![StreamType::Jpt],
        ..whole(&f.bytes)
    });
    assert!(matches!(r, Err(emuella_j2k_jpip::Error::Http(415, _))));
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bad_requests_are_refused() {
    let (dir, _fx, server) = setup("bad");
    let s = Server::new(&dir, Config::default()).unwrap();
    for (q, status) in [
        ("target=../etc/passwd", 404),
        ("target=%2Fetc%2Fpasswd", 404),
        ("target=missing.j2k", 404),
        ("target=gray.j2k&roff=5000,0", 400),
        ("target=gray.j2k&cid=nosuch", 503),
        ("target=gray.j2k&fsiz=x", 400),
        ("target=gray.j2k&model=Q", 400),
        ("target=gray.j2k&model=P1&model=P2", 400),
        ("target=gray.j2k&frobnicate=1", 400),
        ("target=gray.j2k&context=jpxl<0>", 501),
        ("target=gray.j2k&stream=1", 501),
        ("target=gray.j2k&pref=fullwindow/r", 501),
        ("target=gray.j2k&type=jpp-stream;ptype=ext", 415),
        ("target=gray.j2k&cclose=*", 400),
        ("", 400),
    ] {
        assert_eq!(s.respond_query(q).status, status, "{q}");
    }
    // Hostile model items name bins the target lacks: they are passed over.
    let r = s.respond_query("target=gray.j2k&model=P99999999999,H77777,M5:L2");
    assert_eq!(r.status, 400);
    let r = s.respond_query("target=gray.j2k&model=P99999999999,H77777,M5:9");
    assert_eq!(r.status, 200);
    // A raw HTTP request with a head past its limit is cut off.
    use std::io::{Read, Write};
    let mut c = std::net::TcpStream::connect(server.addr).unwrap();
    c.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let long = format!("GET /jpip?{} HTTP/1.1\r\n\r\n", "a".repeat(70 << 10));
    let _ = c.write_all(long.as_bytes());
    let mut answer = Vec::new();
    let _ = c.read_to_end(&mut answer);
    // A 400, or the connection reset as the server drops what it did not read.
    assert!(answer.is_empty() || answer.starts_with(b"HTTP/1.1 400"));
    // The server serves on.
    let url = format!("http://{}/jpip", server.addr);
    let mut client = Client::new(&url, "gray.j2k", Limits::default()).unwrap();
    assert_eq!(
        client.request(Request::default()).unwrap().eor,
        Some(eor::WINDOW_DONE)
    );
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn hostile_streams_are_errors() {
    let mut state = 7_u32;
    for round in 0..2000 {
        let len = (round % 97) + 1;
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let mut cache = emuella_j2k_jpip::Cache::new(Limits {
            max_total: 4096,
            max_bins: 16,
            ..Limits::default()
        });
        let _ = cache.add_stream(&bytes);
        let _ = cache.codestream();
        assert!(cache.total() <= 4096);
    }
}

#[test]
fn random_windows_in_process() {
    let dir = std::env::temp_dir().join(format!("emj-jpip-random-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fx = fixtures();
    for f in &fx {
        std::fs::write(dir.join(f.name), &f.bytes).unwrap();
    }
    let server = Server::new(&dir, Config::default()).unwrap();
    let mut state = 99_u32;
    let mut next = |n: u32| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) % n.max(1)
    };
    for f in &fx {
        let (w, h) = full(&f.bytes);
        let whole = server
            .respond_query(&format!("target={}&fsiz={w},{h}", f.name))
            .body
            .len();
        for _ in 0..60 {
            let (cs, _) = engine::codestream_of(&f.bytes).unwrap();
            let h = engine::parse(cs).unwrap().header;
            let reduce = next(3);
            let (fx_, fy_) = emuella_j2k_jpip::view::frame_size(&h, reduce);
            let (ox, oy) = (next(fx_), next(fy_));
            let (sx, sy) = (1 + next(fx_ - ox), 1 + next(fy_ - oy));
            let layers = if next(2) == 0 {
                Some(1 + next(3) as u16)
            } else {
                None
            };
            let req = Request {
                target: Some(f.name.into()),
                fsiz: Some((fx_, fy_, Round::Down)),
                roff: Some((ox, oy)),
                rsiz: Some((sx, sy)),
                layers,
                ..Request::default()
            };
            let reply = server.respond(&req);
            assert_eq!(reply.status, 200);
            let mut cache = emuella_j2k_jpip::Cache::new(Limits::default());
            assert_eq!(
                cache.add_stream(&reply.body).unwrap(),
                Some(eor::WINDOW_DONE)
            );
            let view = cache.resolve(&req).unwrap();
            assert_eq!(view.reduce, reduce);
            let got = decode_window(&cache.codestream().unwrap(), &view, None);
            let what = format!("{}: {req:?}", f.name);
            assert!(got == decode_window(&f.bytes, &view, layers), "{what}");
            if sx * sy * 4 < fx_ * fy_ && layers.is_none() && reduce == 0 {
                assert!(
                    reply.body.len() < whole,
                    "{what}: as much as the whole image"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_changed_file_is_a_new_target() {
    let (dir, fx, server) = setup("changed");
    let url = format!("http://{}/jpip", server.addr);
    for session in [false, true] {
        std::fs::write(dir.join("swap.j2k"), &fx[0].bytes).unwrap();
        let mut client = Client::new(&url, "swap.j2k", Limits::default()).unwrap();
        client.want_session = session;
        check(&mut client, &fx[0].bytes, whole(&fx[0].bytes), "before");
        let tid = client.tid.clone();
        std::fs::write(dir.join("swap.j2k"), &fx[1].bytes).unwrap();
        // Asked anew under its old tid, the server sends the new image whole.
        let req = window(Some(full(&fx[1].bytes)), (10, 10), (60, 40));
        client.request(req.clone()).unwrap();
        assert_ne!(client.tid, tid);
        let view = client.cache.resolve(&req).unwrap();
        let got = decode_window(&client.cache.codestream().unwrap(), &view, None);
        assert!(
            got == decode_window(&fx[1].bytes, &view, None),
            "session {session}"
        );
    }
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

/// The classes of a body's messages, and its EOR reason.
fn classes(body: &[u8]) -> (Vec<u8>, Option<u8>) {
    let mut out = Vec::new();
    let mut reason = None;
    for item in emuella_j2k_jpip::stream::Reader::new(body) {
        match item.unwrap() {
            emuella_j2k_jpip::stream::Item::Message { bin, .. } => out.push(bin.class),
            emuella_j2k_jpip::stream::Item::Eor { reason: r, .. } => reason = Some(r),
        }
    }
    (out, reason)
}

#[test]
fn t808_view_windows() {
    use emuella_j2k_jpip::stream::{MAIN_HEADER, METADATA};
    let (dir, fx, server) = setup("t808-views");
    let s = Server::new(&dir, Config::default()).unwrap();
    let f = fx.iter().find(|f| f.name == "tiled.j2k").unwrap();
    let (w, h) = full(&f.bytes);
    // No fsiz: headers and metadata only (C.4.2); metadata-bin 0 even for a raw codestream,
    // empty (A.3.6.1).
    // Empty regions (C.4.3, C.4.4) and a comps naming no component (C.4.8): the same.
    for q in [
        "target=tiled.j2k".to_owned(),
        format!("target=tiled.j2k&fsiz={w},{h}&roff={w},0"),
        format!("target=tiled.j2k&fsiz={w},{h}&roff=3,{h}&rsiz=5,5"),
        format!("target=tiled.j2k&fsiz={w},{h}&rsiz=0,9"),
        format!("target=tiled.j2k&fsiz={w},{h}&comps=7-9"),
        "target=tiled.j2k&fsiz=0,0&rsiz=0,0".to_owned(),
    ] {
        let r = s.respond_query(&q);
        assert_eq!(r.status, 200, "{q}");
        assert_eq!(
            classes(&r.body),
            (vec![MAIN_HEADER, METADATA], Some(eor::WINDOW_DONE)),
            "{q}"
        );
    }
    let r = s.respond_query(&format!(
        "target=tiled.j2k&fsiz={w},{h}&roff=3,{h}&rsiz=5,5"
    ));
    assert_eq!(r.header("JPIP-rsiz"), Some("5,0"));
    // metareq's metadata-only: no main header either (C.5.1).
    let r = s.respond_query(&format!("target=tiled.j2k&fsiz={w},{h}&metareq=[jp2h]!!"));
    assert_eq!(classes(&r.body).0, vec![METADATA]);
    // A frame smaller than the smallest resolution (C.4.1): the frame of Eq. C-1 told, the
    // smallest resolution's data served.
    let r = s.respond_query("target=tiled.j2k&fsiz=4,4");
    assert_eq!(r.header("JPIP-fsiz"), Some("4,3"));
    let mut cache = emuella_j2k_jpip::Cache::new(Limits::default());
    assert_eq!(cache.add_stream(&r.body).unwrap(), Some(eor::WINDOW_DONE));
    let req = Request {
        fsiz: Some((4, 4, Round::Down)),
        ..Request::default()
    };
    let view = cache.resolve(&req).unwrap();
    assert_eq!((view.level, view.reduce, view.frame), (6, 3, (4, 3)));
    let got = decode_window(&cache.codestream().unwrap(), &view, None);
    assert!(got == decode_window(&f.bytes, &view, None));
    // JPIP-layers past the layers there are (D.2.15); JPIP-comps where the colour transform
    // brings in components not asked for (D.2.11).
    let r = s.respond_query(&format!("target=tiled.j2k&fsiz={w},{h}&layers=9&comps=1"));
    assert_eq!(r.header("JPIP-layers"), Some("3"));
    assert_eq!(r.header("JPIP-comps"), Some("0-2"));
    let r = s.respond_query("target=gray.j2k&fsiz=8,8&comps=0-5&qid=4&handled");
    assert_eq!(r.header("JPIP-comps"), None);
    assert_eq!(r.header("JPIP-qid"), Some("4"));
    assert!(
        r.header("JPIP-handled")
            .is_some_and(|h| h.contains("model"))
    );
    // len=0: headers, no body (C.6.1, D.2.18); a len too small for one message: JPIP-len.
    let r = s.respond_query(&format!("target=tiled.j2k&fsiz={w},{h}&len=0"));
    assert!(r.body.is_empty() && r.status == 200);
    let r = s.respond_query(&format!("target=tiled.j2k&fsiz={w},{h}&len=4"));
    let need: u64 = r.header("JPIP-len").unwrap().parse().unwrap();
    let r = s.respond_query(&format!("target=tiled.j2k&fsiz={w},{h}&len={need}"));
    assert_eq!(classes(&r.body), (vec![MAIN_HEADER], Some(eor::BYTE_LIMIT)));
    assert_eq!(r.header("JPIP-len"), None);
    // tid=0 asks for the tid, and the model of such a request is disregarded (D.2.2).
    let r = s.respond_query("target=gray.j2k&tid=0&model=Hm,M0");
    assert_eq!(classes(&r.body).0, vec![MAIN_HEADER, METADATA]);
    let tid = r.header("JPIP-tid").unwrap().to_owned();
    let r = s.respond_query(&format!("target=gray.j2k&tid={tid}&model=Hm,M0"));
    assert_eq!(classes(&r.body).0, Vec::<u8>::new());
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn t808_models_and_channels() {
    use emuella_j2k_jpip::stream::{PRECINCT, TILE_HEADER};
    let (dir, fx, server) = setup("t808-channels");
    let s = Server::new(&dir, Config::default()).unwrap();
    let f = fx.iter().find(|f| f.name == "gray.j2k").unwrap();
    let (w, h) = full(&f.bytes);
    let all = format!("target=gray.j2k&fsiz={w},{h}");
    let precincts = |body: &[u8]| classes(body).0.iter().filter(|&&c| c == PRECINCT).count();
    let n = precincts(&s.respond_query(&all).body);
    assert!(n > 4);
    // The precincts of tile 0 alone.
    let tile0 = precincts(
        &s.respond_query(&format!("{all}&model=Hm,H*,M*,P*,-t0"))
            .body,
    );
    assert!(tile0 > 0 && tile0 < n);
    // need (C.8.4): the precincts of resolution 0 only, statelessly.
    let r = s.respond_query(&format!("{all}&need=r0"));
    let r0 = precincts(&r.body);
    assert!(r0 > 0 && classes(&r.body).0.iter().all(|&c| c == PRECINCT));
    // Stateless: wildcards, ranges and implicit descriptors (C.8.1.2, C.8.1.3).
    for (model, left) in [
        ("Hm,H*,M*,P*", 0),
        ("Hm,H*,M*,t*", 0),
        ("Hm,H*,M*,c0-0", 0),
        ("Hm,H*,M*,t0-0", n - tile0),
        ("Hm,H*,M*,t0", n - tile0),
        ("Hm,H*,M*,P*,-r0", r0),
        ("[0],Hm,H*,M*,P*,[1-],-P*", 0),
    ] {
        let r = s.respond_query(&format!("{all}&model={model}"));
        assert_eq!(precincts(&r.body), left, "{model}");
    }
    // A wildcard keeps its amount: the first layer held of every precinct.
    let one = s.respond_query(&format!("{all}&layers=1")).body.len();
    let rest = s
        .respond_query(&format!("{all}&model=Hm,M*,H*,P*:L1"))
        .body
        .len();
    let total = s.respond_query(&all).body.len();
    assert!(rest < total && rest > total - one, "{rest} {total} {one}");
    assert_eq!(
        s.respond_query(&format!("{all}&need=r0&model=Hm")).status,
        400
    );

    // A session: wildcards refused (C.8.1.2), qid echoed, the type kept (C.7.3).
    let r = s.respond_query(&format!("{all}&cnew=http&qid=3&type=jpt-stream&len=1"));
    assert_eq!(r.header("Cache-Control"), Some("no-cache"));
    let cnew = r.header("JPIP-cnew").unwrap();
    let cid = cnew
        .split(',')
        .next()
        .unwrap()
        .strip_prefix("cid=")
        .unwrap();
    let r = s.respond_query(&format!("cid={cid}&fsiz={w},{h}&model=P*"));
    assert_eq!(r.status, 400);
    let r = s.respond_query(&format!("cid={cid}&fsiz={w},{h}&model=[0-2],Hm"));
    assert_eq!(r.status, 400);
    let r = s.respond_query(&format!("cid={cid}&fsiz={w},{h}&qid=4"));
    assert_eq!(r.header("Content-Type"), Some("image/jpt-stream"));
    assert_eq!(r.header("JPIP-qid"), Some("4"));
    // cclose: the response is completed, EOR and all, then the channel closes (C.3.4).
    let r = s.respond_query(&format!("cid={cid}&cclose={cid}&fsiz={w},{h}&rsiz=8,8"));
    assert_eq!(r.status, 200);
    assert_eq!(classes(&r.body).1, Some(eor::WINDOW_DONE));
    assert_eq!(s.respond_query(&format!("cid={cid}")).status, 503);
    // cclose=* with cid closes the session's channels.
    let r = s.respond_query(&format!("{all}&cnew=http&len=1"));
    let cid = r.header("JPIP-cnew").unwrap()[4..]
        .split(',')
        .next()
        .unwrap()
        .to_owned();
    let r = s.respond_query(&format!("cid={cid}&cclose=*"));
    assert_eq!(r.status, 200);
    assert_eq!(classes(&r.body).1, Some(eor::WINDOW_DONE));
    assert_eq!(s.respond_query(&format!("cid={cid}")).status, 503);
    // A channel asked for over a transport not offered: served statelessly (C.3.3).
    let r = s.respond_query(&format!("{all}&cnew=http-udp"));
    assert_eq!((r.status, r.header("JPIP-cnew")), (200, None));
    assert!(classes(&r.body).0.contains(&TILE_HEADER));
    server.stop();
    let _ = std::fs::remove_dir_all(dir);
}
