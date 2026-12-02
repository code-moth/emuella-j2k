// SPDX-License-Identifier: Apache-2.0
//! `serve` and `fetch`: a JPIP server over files, and a JPIP client that writes what it rebuilds.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use emuella_j2k_jpip::stream::eor;
use emuella_j2k_jpip::{Client, Config, Limits, Request, Round, Server, StreamType};

use crate::args::{self, Arg, Args};
use crate::{Error, Res, fail, usage, write_file};

pub const SERVE_HELP: &str = "\
emuella-j2k serve: serve JPEG 2000 files over JPIP (ITU-T T.808)

Usage: emuella-j2k serve <file-or-directory> [options]

Answers JPIP requests over HTTP with JPP-streams (or JPT-streams): the main header, tile
headers, precincts and metadata-bin 0 a window needs, honouring sessions (cnew, cid, cclose)
and cache models (model). With a directory, `target` names a file under it; with a file,
every request is for that file.

Options:
  --listen <addr>        The address to listen on [default: 127.0.0.1:8080]
  --max-sessions <n>     Sessions kept at once [default: 256]
  --max-connections <n>  Connections served at once [default: 64]
  --max-response <bytes> The most bytes a response holds [default: 268435456]
";

pub const FETCH_HELP: &str = "\
emuella-j2k fetch: ask a JPIP server for a window and write what it rebuilds

Usage: emuella-j2k fetch <url> <target> -o <output> [options]

Asks <url> (http://host:port/path) for a window of <target>, keeps the data-bins that come
back, and writes the codestream (or, where the server sends metadata-bin 0, the JP2 family
file) they rebuild. Packets the window does not need are left empty. Decode the output with
`emuella-j2k decode`, at the reduction and area printed.

Options:
  -o, --output <file>    Where to write the rebuilt file
  --fsiz <w,h>           The frame size: picks the resolution [default: full]
  --round <how>          down, up or closest [default: down]
  --roff <x,y>           The region's offset on the frame
  --rsiz <w,h>           The region's size on the frame
  --comps <list>         Components, as ranges: 0-2,4
  --layers <n>           Quality layers
  --len <bytes>          Bytes a response may hold: asks again in a session until done
  --jpt                  Ask for a JPT-stream (whole tiles)
  --session              Open a session (always with --len)
";

pub fn serve(items: Vec<String>) -> Res<()> {
    let mut a = Args::new(items);
    let mut root: Option<PathBuf> = None;
    let mut listen = "127.0.0.1:8080".to_string();
    let mut config = Config::default();
    while let Some(arg) = a.next_arg()? {
        match arg {
            Arg::Positional(p) if root.is_none() => root = Some(p.into()),
            Arg::Positional(p) => return usage(format!("unexpected `{p}`")),
            Arg::Flag(f) => match f.as_str() {
                "--help" | "-h" => {
                    print!("{SERVE_HELP}");
                    return Ok(());
                }
                "--listen" => listen = a.value(&f)?,
                "--max-sessions" => config.max_sessions = a.parse(&f)?,
                "--max-connections" => config.max_connections = a.parse(&f)?,
                "--max-response" => config.max_response = a.parse(&f)?,
                _ => return usage(format!("unknown option `{f}`")),
            },
        }
    }
    let root = root.ok_or_else(|| Error::Usage("no file or directory to serve".into()))?;
    let server = Server::new(&root, config).map_err(|e| Error::Failed(e.to_string()))?;
    let listener = TcpListener::bind(&listen)
        .map_err(|e| Error::Failed(format!("listening on {listen}: {e}")))?;
    let handle = Arc::new(server)
        .spawn(listener)
        .map_err(|e| Error::Failed(e.to_string()))?;
    eprintln!(
        "serving {} over JPIP at http://{}/jpip",
        root.display(),
        handle.addr
    );
    handle.join();
    Ok(())
}

pub fn fetch(items: Vec<String>) -> Res<()> {
    let mut a = Args::new(items);
    let mut positional = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut req = Request::default();
    let mut round = Round::Down;
    let mut session = false;
    while let Some(arg) = a.next_arg()? {
        match arg {
            Arg::Positional(p) => positional.push(p),
            Arg::Flag(f) => match f.as_str() {
                "--help" | "-h" => {
                    print!("{FETCH_HELP}");
                    return Ok(());
                }
                "-o" | "--output" => output = Some(a.path(&f)?),
                "--fsiz" => {
                    let (x, y) = args::pair(&f, &a.value(&f)?)?;
                    req.fsiz = Some((x, y, Round::Down));
                }
                "--round" => {
                    round = match a.value(&f)?.as_str() {
                        "down" => Round::Down,
                        "up" => Round::Up,
                        "closest" => Round::Closest,
                        o => return usage(format!("--round {o}: down, up or closest")),
                    }
                }
                "--roff" => req.roff = Some(args::pair(&f, &a.value(&f)?)?),
                "--rsiz" => req.rsiz = Some(args::pair(&f, &a.value(&f)?)?),
                "--comps" => {
                    let v = a.value(&f)?;
                    let parsed = Request::parse(&format!("comps={v}"))
                        .map_err(|e| Error::Usage(format!("--comps: {e}")))?;
                    req.comps = parsed.comps;
                }
                "--layers" => req.layers = Some(a.parse(&f)?),
                "--len" => {
                    req.len = Some(a.parse(&f)?);
                    session = true;
                }
                "--jpt" => req.stream_types = vec![StreamType::Jpt],
                "--session" => session = true,
                _ => return usage(format!("unknown option `{f}`")),
            },
        }
    }
    if let Some(f) = &mut req.fsiz {
        f.2 = round;
    }
    let [url, target] = positional.as_slice() else {
        return usage("a URL and a target, and only those");
    };
    let output = output.ok_or_else(|| Error::Usage("no output (-o)".into()))?;
    let failed = |e: emuella_j2k_jpip::Error| Error::Failed(e.to_string());
    let mut client = Client::new(url, target, Limits::default()).map_err(failed)?;
    client.want_session = session;
    if req.fsiz.is_none() {
        // Without fsiz a request asks for headers only (T.808 C.4.2): the full frame instead.
        let (w, h) = client.full_frame().map_err(failed)?;
        req.fsiz = Some((w, h, round));
    }
    let mut total = 0;
    let mut rounds = 0;
    loop {
        let r = client.request(req.clone()).map_err(failed)?;
        total += r.bytes;
        rounds += 1;
        match r.eor {
            Some(eor::BYTE_LIMIT) if req.len.is_some() && rounds < 100_000 => continue,
            Some(eor::WINDOW_DONE | eor::IMAGE_DONE) => break,
            other => {
                if other.is_none() {
                    return fail("the response ended with no EOR message");
                }
                break;
            }
        }
    }
    let _ = client.close();
    let view = client.cache.resolve(&req).map_err(failed)?;
    let file = client.cache.file().map_err(failed)?;
    write_file(&output, &file)?;
    let (x0, y0, x1, y1) = view.area;
    eprintln!(
        "{total} bytes in {rounds} response(s); wrote {} ({} bytes). Decode with \
         --reduce {} --area {x0},{y0},{x1},{y1}",
        output.display(),
        file.len(),
        view.reduce
    );
    Ok(())
}
