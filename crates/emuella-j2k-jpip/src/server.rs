// SPDX-License-Identifier: Apache-2.0
//! The server: targets, sessions with their cache models, responses (T.808 Annex D), and an
//! HTTP server on `std::net`, a thread a connection.
//!
//! How requests are answered (clauses of T.808):
//!
//! - A view-window with no `fsiz` (C.4.2), an empty region (C.4.3, C.4.4) or a `comps`
//!   naming no component of the image (C.4.8) gets the main header and metadata-bin 0, which
//!   C.4.3 and C.4.4 leave to the server, and no tile, tile header or precinct message; EOR
//!   "window done". `roff` or `rsiz` without `fsiz` is a bad request (C.4.3, C.4.4).
//! - Metadata-bin 0 is always sent, empty for a raw codestream (A.3.6.1); `metareq` ending in
//!   `!!` (metadata-only, C.5.1) leaves out the main header too.
//! - `cid` naming no channel: 503 (D.1.3.8). `cnew` without `http`: served as if absent
//!   (C.3.3). `cclose` (C.3.4): the response is completed, EOR included, before the channel
//!   closes; `*` needs `cid`. A session has one channel here.
//! - `qid` (C.3.5): echoed as `JPIP-qid`, errors included (D.2.4); in a channel a request
//!   waits for its predecessors' `qid`s, up to the connection timeout.
//! - `tid` other than the target's, `0` included: its `model` and `need` are disregarded
//!   (D.2.2). Wildcards, ranges and multi-codestream qualifiers in a session's `model`: 400
//!   (C.8.1). `need` (C.8.4): stateless, without `model`.
//! - `len=0`: headers only, no body (C.6.1); a limit too small for any message gets
//!   `JPIP-len` (D.2.18). `JPIP-layers` (D.2.15) and `JPIP-comps` (D.2.11) where fewer layers
//!   or more components are served than asked; `JPIP-fsiz`, `-roff`, `-rsiz` where the
//!   window changes (D.2.5–D.2.7).
//! - `type` (C.7.3): `jpp-stream` and `jpt-stream` (also as media types), kept in a session;
//!   none of those (or only with `ptype`/`ttype` parameters): 415 (D.1.3.6).
//! - Fields of C.1.2 not acted on: `quality` answered `JPIP-quality: -1` (D.2.19), `align=yes`
//!   `JPIP-align: no` (D.2.24), `handled` with `JPIP-handled` (D.2.26); `subtarget`,
//!   `fvsiz`, `rvoff`, `rvsiz`, `stream` other than 0, `context`, `roi`, `upload`, `sendto`,
//!   `abandon`, `barrier`, `tpneed` and a required `pref`: 501; the others (`wait`, `srate`,
//!   `mctres`, `drate`, `twait`, `tpmodel`, `mset`, `cap`, `csf`, `metareq`'s selection)
//!   ignored. A field T.808 does not define, or one given twice: 400 (D.1.3.4, C.1.3).
//! - Responses in or opening a session carry `Cache-Control: no-cache` (F.4.3.3).

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::BufReader;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::http;
use crate::model::{CacheModel, ModelItem};
use crate::request::{Request, StreamType};
use crate::stream::{self, BinKey, Writer, eor};
use crate::target::{Target, precinct_id};
use crate::view::{self, View};
use crate::{Error, Result};

/// The server's bounds.
#[derive(Debug, Clone)]
pub struct Config {
    /// Sessions kept at once; the least recently used goes first.
    pub max_sessions: usize,
    /// A session unused this long is closed.
    pub session_idle: Duration,
    /// Connections served at once; more are turned away with 503.
    pub max_connections: usize,
    /// Targets kept indexed at once.
    pub max_targets: usize,
    /// The largest file served.
    pub max_file: u64,
    /// The most bytes a response's body holds, whatever `len` asks.
    pub max_response: u64,
    /// The most bytes of a request's form body.
    pub max_request: usize,
    /// Reads and writes on a connection time out after this.
    pub io_timeout: Duration,
    /// The path sessions are told to use.
    pub path: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_sessions: 256,
            session_idle: Duration::from_secs(600),
            max_connections: 64,
            max_targets: 16,
            max_file: 1 << 32,
            max_response: 256 << 20,
            max_request: crate::request::MAX_QUERY,
            io_timeout: Duration::from_secs(30),
            path: "jpip".into(),
        }
    }
}

/// A response: status, JPIP headers, media type and body.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    fn error(e: &Error) -> Self {
        let status = match e {
            Error::Request(_) | Error::Protocol(_) | Error::Limit(_) => 400,
            Error::NotFound(_) => 404,
            Error::Unsupported(_) => 501,
            Error::MediaType(_) => 415,
            Error::Channel(_) => 503,
            Error::Engine(emuella_j2k_engine::Error::Unsupported(_)) => 501,
            _ => 500,
        };
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: format!("{e}\n").into_bytes(),
        }
    }

    pub fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            415 => "Unsupported Media Type",
            501 => "Not Implemented",
            503 => "Service Unavailable",
            _ => "Internal Server Error",
        }
    }

    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct Indexed {
    target: Arc<Target>,
    /// The file's length and modification time when indexed.
    stamp: (u64, Option<std::time::SystemTime>),
}

struct Session {
    target: String,
    tid: String,
    model: CacheModel,
    used: Instant,
    /// The return type served so far, kept for requests that do not name one (C.7.3).
    kind: Option<StreamType>,
    /// The highest `qid` processed in the channel (C.3.5).
    done_qid: u64,
}

/// The most bins wildcards and implicit descriptors of one request may stand for.
const MAX_EXPANDED: usize = 1 << 22;

/// The fields `JPIP-handled` names (D.2.26).
const HANDLED: &str = "target,tid,cid,cnew,cclose,qid,fsiz,roff,rsiz,comps,layers,len,type,\
                       model,need,handled";

/// `1#UINT-RANGE` for a sorted list of indices.
fn ranges(v: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j + 1 < v.len() && v[j + 1] == v[j] + 1 {
            j += 1;
        }
        out.push(if i == j {
            v[i].to_string()
        } else {
            format!("{}-{}", v[i], v[j])
        });
        i = j + 1;
    }
    out.join(",")
}

/// A JPIP server over a file or a directory of files.
pub struct Server {
    root: PathBuf,
    single: bool,
    config: Config,
    targets: Mutex<Vec<(PathBuf, Indexed)>>,
    sessions: Mutex<HashMap<String, Session>>,
    counter: AtomicU64,
    active: AtomicUsize,
    /// Woken when a channel's request is done, for requests waiting their `qid` turn.
    turn: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Server {
    /// Serve `root`: one file, whatever the target asked, or the files under a directory.
    pub fn new(root: impl Into<PathBuf>, config: Config) -> Result<Self> {
        let root = root.into().canonicalize()?;
        let single = root.is_file();
        Ok(Self {
            root,
            single,
            config,
            targets: Mutex::new(Vec::new()),
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            turn: Condvar::new(),
        })
    }

    /// Serve one image held in memory, whatever the target asked.
    pub fn from_bytes(file: &[u8], config: Config) -> Result<Self> {
        let target = Arc::new(Target::new(file)?);
        Ok(Self {
            root: PathBuf::new(),
            single: true,
            config,
            targets: Mutex::new(vec![(
                PathBuf::new(),
                Indexed {
                    target,
                    stamp: (0, None),
                },
            )]),
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            turn: Condvar::new(),
        })
    }

    fn path_of(&self, name: &str) -> Result<PathBuf> {
        if self.single {
            return Ok(self.root.clone());
        }
        let rel = Path::new(name);
        if name.is_empty()
            || name.contains('\\')
            || !rel.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(Error::NotFound(format!("target {name:?}")));
        }
        let path = self
            .root
            .join(rel)
            .canonicalize()
            .map_err(|_| Error::NotFound(format!("target {name:?}")))?;
        if !path.starts_with(&self.root) || !path.is_file() {
            return Err(Error::NotFound(format!("target {name:?}")));
        }
        Ok(path)
    }

    /// The target `name`, indexed once and kept.
    pub fn target(&self, name: &str) -> Result<Arc<Target>> {
        let path = self.path_of(name)?;
        if self.root.as_os_str().is_empty() {
            // Served from memory.
            if let Some((_, t)) = lock(&self.targets).first() {
                return Ok(t.target.clone());
            }
        }
        let meta = std::fs::metadata(&path)?;
        let stamp = (meta.len(), meta.modified().ok());
        {
            let mut targets = lock(&self.targets);
            if let Some(i) = targets.iter().position(|(p, _)| *p == path) {
                // A file changed since it was indexed is indexed again, under a new tid.
                if targets[i].1.stamp == stamp {
                    return Ok(targets[i].1.target.clone());
                }
                targets.remove(i);
            }
        }
        let len = meta.len();
        if len > self.config.max_file {
            return Err(Error::Limit(format!("a target of {len} bytes")));
        }
        let target = Arc::new(Target::new(&std::fs::read(&path)?)?);
        let mut targets = lock(&self.targets);
        if targets.len() >= self.config.max_targets.max(1) {
            targets.remove(0);
        }
        targets.push((
            path,
            Indexed {
                target: target.clone(),
                stamp,
            },
        ));
        Ok(target)
    }

    fn new_cid(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        format!("emj{n:x}x{:016x}", h.finish())
    }

    /// Answer a request.
    pub fn respond(&self, req: &Request) -> Reply {
        let mut headers = Vec::new();
        if let Some(q) = req.qid {
            // D.2.4: echoed whenever given, errors included.
            headers.push(("JPIP-qid".into(), q.to_string()));
        }
        match self.answer(req, &mut headers) {
            Ok(r) => r,
            Err(e) => {
                // D.1.4: an error changes nothing but the channel's qid.
                if let (Some(cid), Some(q)) = (&req.cid, req.qid.filter(|&q| q > 0)) {
                    if let Some(s) = lock(&self.sessions).get_mut(cid) {
                        s.done_qid = s.done_qid.max(q);
                    }
                    self.turn.notify_all();
                }
                let mut r = Reply::error(&e);
                r.headers.extend(headers);
                r
            }
        }
    }

    /// Answer a query string.
    pub fn respond_query(&self, query: &str) -> Reply {
        match Request::parse(query) {
            Ok(r) => self.respond(&r),
            Err(e) => Reply::error(&e),
        }
    }

    /// Refuse what this crate does not do before anything changes (D.1.4).
    fn check_fields(req: &Request, headers: &mut Vec<(String, String)>) -> Result<()> {
        for (name, value) in &req.other {
            match name.as_str() {
                "stream" if value.trim() == "0" => {}
                "subtarget" | "fvsiz" | "rvoff" | "rvsiz" | "stream" | "context" | "roi"
                | "upload" | "sendto" | "abandon" | "barrier" | "tpneed" => {
                    return Err(Error::Unsupported(format!("the {name} field")));
                }
                "pref" if value.contains("/r") => {
                    // A required preference this server does not honour (D.2.23).
                    headers.push(("JPIP-pref".into(), value.clone()));
                    return Err(Error::Unsupported(format!("the preference {value:?}")));
                }
                _ => {}
            }
        }
        if !req.need.is_empty() && (!req.model.is_empty() || req.cid.is_some()) {
            return Err(Error::Request(
                "need is for stateless requests without model (C.8.4)".into(),
            ));
        }
        Ok(())
    }

    fn answer(&self, req: &Request, headers: &mut Vec<(String, String)>) -> Result<Reply> {
        Self::check_fields(req, headers)?;
        // The channels cclose names: all of one session, which with one channel a session
        // here is a single channel; `*` needs `cid` (C.3.4).
        let closing: Option<String> = match req.cclose.as_deref() {
            None => None,
            Some([all]) if all == "*" => Some(
                req.cid
                    .clone()
                    .ok_or_else(|| Error::Request("cclose=* without cid".into()))?,
            ),
            Some(list) => {
                let first = &list[0];
                if list.iter().any(|c| c != first || c == "*")
                    || req.cid.as_ref().is_some_and(|c| c != first)
                {
                    return Err(Error::Request(
                        "cclose names channels of more than one session".into(),
                    ));
                }
                Some(first.clone())
            }
        };
        let session = match &req.cid {
            Some(cid) => {
                let mut sessions = lock(&self.sessions);
                let now = Instant::now();
                let idle = self.config.session_idle;
                sessions.retain(|_, s| now.duration_since(s.used) < idle);
                let s = sessions
                    .get(cid)
                    .ok_or_else(|| Error::Channel(cid.clone()))?;
                if req.target.as_ref().is_some_and(|t| *t != s.target) {
                    return Err(Error::Request("a target other than the channel's".into()));
                }
                if let Some(i) = req.model.iter().find(|i| i.stateless_only()) {
                    return Err(Error::Request(format!(
                        "model item {:?} is for stateless requests only (C.8.1)",
                        crate::model::format(std::slice::from_ref(i))
                    )));
                }
                Some((cid.clone(), s.target.clone(), s.kind))
            }
            None => None,
        };
        let name = match (&session, &req.target) {
            (Some((_, t, _)), _) => t.clone(),
            (None, Some(t)) => t.clone(),
            (None, None) if self.single => String::new(),
            (None, None) => return Err(Error::Request("no target".into())),
        };
        let target = self.target(&name)?;
        // The stream type: the first asked that this target can be served as; in a session,
        // the session's unless the request asks again (C.7.3).
        let kind = if req.stream_types.is_empty() {
            session
                .as_ref()
                .and_then(|s| s.2)
                .unwrap_or(StreamType::Jpp)
        } else {
            *req.stream_types
                .iter()
                .find(|&&t| t == StreamType::Jpp || !target.packed_main)
                .ok_or_else(|| Error::MediaType("a JPT-stream of a codestream with PPM".into()))?
        };
        let view = view::resolve(&target.header, target.max_reduce, req)?;
        // Requests of a channel are taken in their qid order (C.3.5).
        if let Some((cid, ..)) = &session {
            self.wait_turn(cid, req.qid);
        }
        // D.2.2: a client whose tid is not the target's (or is "0") has its model, need and
        // tpmodel fields disregarded; a session's model of an older image is dropped.
        let other_tid = req.tid.as_ref().is_some_and(|t| *t != target.tid);
        let renamed = req
            .tid
            .as_ref()
            .is_some_and(|t| t != "0" && *t != target.tid);
        let mut model = match &session {
            Some((cid, ..)) => {
                let sessions = lock(&self.sessions);
                match sessions.get(cid) {
                    Some(s) if s.tid == target.tid && !renamed => s.model.clone(),
                    _ => CacheModel::new(),
                }
            }
            None => CacheModel::new(),
        };
        if !other_tid {
            // Items naming bins the target lacks are passed over: a session's model stays the
            // size of its target.
            let items: Vec<ModelItem> = req
                .model
                .iter()
                .filter(|i| match i.bins {
                    crate::model::Bins::Explicit {
                        class,
                        id: Some(id),
                    } => target.bin(BinKey::new(class, id)).is_some(),
                    _ => true,
                })
                .cloned()
                .collect();
            model.apply(&items, &*target, MAX_EXPANDED)?;
            if !req.need.is_empty() {
                // C.8.4: everything held, then what is needed taken away.
                let mut all: Vec<ModelItem> = [
                    stream::MAIN_HEADER,
                    stream::METADATA,
                    stream::TILE_HEADER,
                    stream::TILE,
                    stream::PRECINCT,
                ]
                .iter()
                .map(|&c| ModelItem::explicit(false, c, None, crate::model::Amount::All))
                .collect();
                all.extend(req.need.iter().map(|i| ModelItem {
                    subtract: true,
                    ..i.clone()
                }));
                model.apply(&all, &*target, MAX_EXPANDED)?;
            }
        }
        // Past here nothing fails, so the state may change (D.1.4).
        let session = match session {
            Some(s) => Some((s.0, s.1)),
            // C.3.3: a new channel only over http; otherwise served as if cnew were absent.
            None if req
                .cnew
                .as_ref()
                .is_some_and(|t| t.iter().any(|t| t == "http")) =>
            {
                let cid = self.new_cid();
                let mut sessions = lock(&self.sessions);
                if sessions.len() >= self.config.max_sessions.max(1) {
                    // The least recently used makes room.
                    if let Some(old) = sessions
                        .iter()
                        .min_by_key(|(_, s)| s.used)
                        .map(|(k, _)| k.clone())
                    {
                        sessions.remove(&old);
                    }
                }
                sessions.insert(
                    cid.clone(),
                    Session {
                        target: name.clone(),
                        tid: target.tid.clone(),
                        model: CacheModel::new(),
                        used: Instant::now(),
                        kind: None,
                        // C.3.5: the creating request is the channel's first.
                        done_qid: req.qid.unwrap_or(0),
                    },
                );
                headers.push((
                    "JPIP-cnew".into(),
                    format!("cid={cid},path={},transport=http", self.config.path),
                ));
                Some((cid, name.clone()))
            }
            None => None,
        };
        if req.tid.is_some() || session.is_some() {
            headers.push(("JPIP-tid".into(), target.tid.clone()));
        }
        if req.other.iter().any(|(n, _)| n == "quality") {
            // C.6.2, D.2.19: quality limits are not applied.
            headers.push(("JPIP-quality".into(), "-1".into()));
        }
        if req.other.iter().any(|(n, v)| n == "align" && v == "yes") {
            headers.push(("JPIP-align".into(), "no".into()));
        }
        if req.handled {
            headers.push(("JPIP-handled".into(), HANDLED.into()));
        }
        if view.modified {
            // D.2.5–D.2.7: the frame and region served.
            headers.push((
                "JPIP-fsiz".into(),
                format!("{},{}", view.frame.0, view.frame.1),
            ));
            headers.push((
                "JPIP-roff".into(),
                format!("{},{}", view.offset.0, view.offset.1),
            ));
            headers.push((
                "JPIP-rsiz".into(),
                format!("{},{}", view.size.0, view.size.1),
            ));
        }
        let metadata_only = req.metareq.as_deref().is_some_and(|m| m.ends_with("!!"));
        let plan = plan_view(&target, &view, kind, metadata_only);
        if let Some(asked) = view.layers
            && !plan.tiles.is_empty()
            && asked > plan.max_layers
        {
            // D.2.15: fewer layers than asked.
            headers.push(("JPIP-layers".into(), plan.max_layers.to_string()));
        }
        if let Some(served) = &plan.components
            && view.components.as_ref().is_some_and(|w| {
                let mut w = w.clone();
                w.sort_unstable();
                w != *served
            })
        {
            // D.2.11: the components served, where the decode needs more than asked.
            headers.push(("JPIP-comps".into(), ranges(served)));
        }
        let budget = req.len.unwrap_or(u64::MAX).min(self.config.max_response);
        let mut out = Out {
            writer: Writer::new(),
            budget,
            model: &mut model,
            stopped: None,
            refused: None,
        };
        let reason = if req.len == Some(0) {
            // C.6.1, D.2.18: headers only, no body.
            None
        } else {
            Some(serve_plan(&target, &plan, &mut out, req.len.is_some()))
        };
        if let Some(need) = out.refused
            && out.writer.out.is_empty()
        {
            // D.2.18: the limit let no message through; a length that would.
            headers.push(("JPIP-len".into(), need.to_string()));
        }
        let mut writer = out.writer;
        if let Some(reason) = reason {
            writer.eor(reason);
        }
        {
            let mut sessions = lock(&self.sessions);
            if let Some((cid, _)) = &session
                && let Some(s) = sessions.get_mut(cid)
            {
                s.model = model;
                s.tid = target.tid.clone();
                s.used = Instant::now();
                s.kind = Some(kind);
                if let Some(q) = req.qid.filter(|&q| q > 0) {
                    s.done_qid = s.done_qid.max(q);
                }
            }
            // C.3.4: the response is complete; now the channel closes.
            if let Some(c) = &closing {
                sessions.remove(c);
            }
        }
        self.turn.notify_all();
        if session.is_some() || req.cnew.is_some() {
            // F.4.3.3.
            headers.push(("Cache-Control".into(), "no-cache".into()));
        }
        headers.push(("Content-Type".into(), kind.media_type().into()));
        Ok(Reply {
            status: 200,
            headers: std::mem::take(headers),
            body: writer.out,
        })
    }

    /// C.3.5: in a channel, a request with `qid` n waits until those up to n - 1 are done,
    /// for at most the connection timeout.
    fn wait_turn(&self, cid: &str, qid: Option<u64>) {
        let Some(q) = qid.filter(|&q| q > 0) else {
            return;
        };
        let deadline = Instant::now() + self.config.io_timeout;
        let mut sessions = lock(&self.sessions);
        loop {
            match sessions.get(cid) {
                Some(s) if s.done_qid.saturating_add(1) < q => {}
                _ => return,
            }
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            sessions = match self.turn.wait_timeout(sessions, deadline - now) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// Serve connections from `listener` until the handle stops it.
    pub fn spawn(self: Arc<Self>, listener: TcpListener) -> Result<ServerHandle> {
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            for conn in listener.incoming() {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let server = self.clone();
                if server.active.fetch_add(1, Ordering::AcqRel) >= server.config.max_connections {
                    server.active.fetch_sub(1, Ordering::AcqRel);
                    let _ = conn.set_write_timeout(Some(server.config.io_timeout));
                    let mut c = conn;
                    let _ =
                        http::write_response(&mut c, 503, "Service Unavailable", &[], b"", true);
                    continue;
                }
                std::thread::spawn(move || {
                    let _ = server.connection(conn);
                    server.active.fetch_sub(1, Ordering::AcqRel);
                });
            }
        });
        Ok(ServerHandle {
            addr,
            stop,
            thread: Some(thread),
        })
    }

    fn connection(&self, conn: TcpStream) -> std::io::Result<()> {
        conn.set_read_timeout(Some(self.config.io_timeout))?;
        conn.set_write_timeout(Some(self.config.io_timeout))?;
        let mut writer = conn.try_clone()?;
        let mut reader = BufReader::new(conn);
        loop {
            let request = match http::read_request(&mut reader, self.config.max_request) {
                Ok(Some(r)) => r,
                Ok(None) => return Ok(()),
                Err(e) => {
                    let _ = http::write_response(&mut writer, 400, "Bad Request", &[], b"", true);
                    return Err(e);
                }
            };
            let reply = if request.method == "GET" || request.method == "POST" {
                self.respond_query(&request.query)
            } else {
                Reply::error(&Error::Unsupported(format!("method {}", request.method)))
            };
            http::write_response(
                &mut writer,
                reply.status,
                reply.reason(),
                &reply.headers,
                &reply.body,
                request.close,
            )?;
            if request.close {
                return Ok(());
            }
        }
    }
}

/// A running server.
pub struct ServerHandle {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Stop accepting and wait for the accepting thread.
    pub fn stop(mut self) {
        self.halt();
    }

    /// Wait for the server, which runs until stopped from elsewhere.
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // A connection wakes the accepting thread to see the flag.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(2));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.halt();
        }
    }
}

struct Out<'a> {
    writer: Writer,
    budget: u64,
    model: &'a mut CacheModel,
    stopped: Option<u8>,
    /// The length a byte limit would have needed to let the first message through.
    refused: Option<u64>,
}

impl Out<'_> {
    /// Send `data[held..upto]` of `bin`, as much as the budget allows.
    fn send(&mut self, bin: BinKey, data: &[u8], upto: usize, limited: bool) {
        if self.stopped.is_some() {
            return;
        }
        let held = self.model.held(bin);
        let have = held.min(data.len() as u64) as usize;
        let complete = upto == data.len();
        // Held this far, and known whole where this would make it whole: nothing to send. An
        // empty bin is sent once, empty, to tell it whole.
        if have >= upto && (!complete || held == u64::MAX) {
            return;
        }
        let chunk = &data[have..upto];
        let used = self.writer.out.len() as u64;
        let head = self
            .writer
            .header_len(bin, have as u64, chunk.len() as u64, complete) as u64;
        if used + head + chunk.len() as u64 <= self.budget {
            self.writer.message(bin, have as u64, chunk, complete);
            self.model
                .add(bin, if complete { u64::MAX } else { upto as u64 });
            return;
        }
        let room = self.budget.saturating_sub(used + head) as usize;
        if room > 0 {
            self.writer.message(bin, have as u64, &chunk[..room], false);
            self.model.add(bin, (have + room) as u64);
        } else if used == 0 {
            self.refused = Some(head + chunk.len().max(1) as u64);
        }
        self.stopped = Some(if limited {
            eor::BYTE_LIMIT
        } else {
            eor::RESPONSE_LIMIT
        });
    }
}

/// What a response holds, in its order.
struct Plan<'a> {
    kind: StreamType,
    /// Whether the main header goes (not for `metareq`'s metadata-only, C.5.1).
    main: bool,
    /// The tiles whose header (JPP) or tile data-bin (JPT) goes.
    tiles: Vec<u32>,
    /// The precincts, with their identifiers.
    wanted: Vec<(u64, &'a crate::target::PrecinctBin)>,
    /// The layers sent, and the most any tile of the window has.
    layers: u16,
    max_layers: u16,
    /// The components whose data goes; `None` where no image data goes.
    components: Option<Vec<usize>>,
}

fn plan_view<'a>(
    target: &'a Target,
    view: &View,
    kind: StreamType,
    metadata_only: bool,
) -> Plan<'a> {
    let mut plan = Plan {
        kind,
        main: !metadata_only,
        tiles: Vec::new(),
        wanted: Vec::new(),
        layers: 0,
        max_layers: 0,
        components: None,
    };
    if view.empty || metadata_only {
        // C.4.2–C.4.4: no tile, tile header or precinct messages.
        return plan;
    }
    plan.tiles = view::tiles(&target.header, view.area)
        .into_iter()
        .filter(|&t| target.tiles[t as usize].is_some())
        .collect();
    let tiles_n = target.tile_count();
    let comps_n = target.header.components.len() as u64;
    let mut served = vec![false; target.header.components.len()];
    for &t in &plan.tiles {
        let Some(tb) = &target.tiles[t as usize] else {
            continue;
        };
        plan.max_layers = plan.max_layers.max(tb.layers);
        let comps = view::needed_components_of(
            tb.components.len(),
            tb.mct,
            tb.array_mct,
            view.components.as_deref(),
        );
        let rect = target.header.tile_rect(t);
        let area = (
            view.area.0.max(rect.0),
            view.area.1.max(rect.1),
            view.area.2.min(rect.2),
            view.area.3.min(rect.3),
        );
        for c in comps {
            served[c] = true;
            if kind == StreamType::Jpt {
                continue;
            }
            let comp = &target.header.components[c];
            for (r, p) in
                view::needed_precincts(&tb.components[c], (comp.dx, comp.dy), area, view.reduce)
            {
                let s = tb.sequence(c, r, p);
                let id = precinct_id(u64::from(t), c as u64, s, comps_n, tiles_n);
                plan.wanted.push((id, &tb.precincts[c][s as usize]));
            }
        }
    }
    plan.components = Some((0..served.len()).filter(|&c| served[c]).collect());
    plan.layers = view.layers.unwrap_or(u16::MAX).min(plan.max_layers);
    plan
}

fn serve_plan(target: &Target, plan: &Plan<'_>, out: &mut Out<'_>, limited: bool) -> u8 {
    if plan.main {
        out.send(
            BinKey::new(stream::MAIN_HEADER, 0),
            &target.main_header,
            target.main_header.len(),
            limited,
        );
    }
    // A.3.6.1: metadata-bin 0 always, empty for a raw codestream.
    let m = &target.metadata;
    out.send(BinKey::new(stream::METADATA, 0), m, m.len(), limited);
    for &t in &plan.tiles {
        let Some(tb) = &target.tiles[t as usize] else {
            continue;
        };
        let (bin, data) = match plan.kind {
            StreamType::Jpt => (BinKey::new(stream::TILE, u64::from(t)), &tb.tile_parts),
            StreamType::Jpp => (BinKey::new(stream::TILE_HEADER, u64::from(t)), &tb.header),
        };
        out.send(bin, data, data.len(), limited);
    }
    // The precincts' packets, layer by layer.
    for l in 0..usize::from(plan.layers) {
        for &(id, bin) in &plan.wanted {
            if let Some(&end) = bin.layer_ends.get(l) {
                out.send(BinKey::new(stream::PRECINCT, id), &bin.data, end, limited);
            }
        }
        if out.stopped.is_some() {
            break;
        }
    }
    out.stopped.unwrap_or(eor::WINDOW_DONE)
}
