// SPDX-License-Identifier: Apache-2.0
//! The client: a cache of the data-bins received, requests over HTTP, and the codestream (or
//! JP2 family file) rebuilt from the cache for the engine to decode.
//!
//! The rebuilt codestream is the main header data-bin, then for each tile whose header
//! data-bin is complete one tile-part: SOT, the tile header data-bin, SOD, and every packet of
//! the tile in the tile's order, each the precinct data-bin's own where the bin holds it
//! whole and an empty packet where not. Tiles held only as tile data-bins (JPT-stream) are
//! their whole tile-parts. Tiles held neither way are left out, and decode as zero.

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use emuella_j2k_engine as engine;

use crate::boxes;
use crate::http;
use crate::model::{Amount, ModelItem};
use crate::request::Request;
use crate::stream::{self, BinKey, Item, Reader};
use crate::target::precinct_id;
use crate::view::{self, View};
use crate::{Error, Result};

/// The client's bounds against a hostile server.
#[derive(Debug, Clone)]
pub struct Limits {
    /// The most bytes the cache holds, over every bin.
    pub max_total: u64,
    /// The most bins the cache holds.
    pub max_bins: usize,
    /// The highest byte offset a message may reach in a bin.
    pub max_bin: u64,
    /// The most out-of-order pieces kept for one bin.
    pub max_pieces: usize,
    /// The largest response body read.
    pub max_response: usize,
    /// Connections, reads and writes time out after this.
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_total: 1 << 30,
            max_bins: 1 << 22,
            max_bin: 1 << 32,
            max_pieces: 64,
            max_response: 512 << 20,
            timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Bin {
    /// The bytes from the start with no gap.
    data: Vec<u8>,
    /// The bin's length, once a message has reached its end.
    len: Option<u64>,
    /// Pieces past a gap, by offset.
    pieces: Vec<(u64, Vec<u8>)>,
}

/// The data-bins received.
#[derive(Debug, Clone, Default)]
pub struct Cache {
    bins: HashMap<BinKey, Bin>,
    total: u64,
    limits: Limits,
}

impl Cache {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Add a stream's messages; the end-of-response reason, where the stream has one.
    pub fn add_stream(&mut self, bytes: &[u8]) -> Result<Option<u8>> {
        let mut reason = None;
        for item in Reader::new(bytes) {
            match item? {
                Item::Message {
                    bin,
                    offset,
                    data,
                    complete,
                    ..
                } => self.insert(bin, offset, data, complete)?,
                Item::Eor { reason: r, .. } => {
                    reason = Some(r);
                    break;
                }
            }
        }
        Ok(reason)
    }

    /// Add `data` at `offset` of `bin`; `complete` when it reaches the bin's end.
    pub fn insert(&mut self, bin: BinKey, offset: u64, data: &[u8], complete: bool) -> Result<()> {
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&e| e <= self.limits.max_bin)
            .ok_or_else(|| Error::Limit(format!("a message to byte {offset} of a bin")))?;
        if !self.bins.contains_key(&bin) && self.bins.len() >= self.limits.max_bins {
            return Err(Error::Limit(format!(
                "more than {} bins",
                self.limits.max_bins
            )));
        }
        let limits = self.limits.clone();
        let b = self.bins.entry(bin).or_default();
        if complete {
            if b.len.is_some_and(|l| l != end) {
                return Err(Error::Protocol(
                    "a bin's end stated twice, differently".into(),
                ));
            }
            b.len = Some(end);
        }
        if b.len.is_some_and(|l| end > l) {
            return Err(Error::Protocol("a message past its bin's end".into()));
        }
        let held = b.data.len() as u64;
        let mut added = 0_u64;
        if offset <= held {
            let skip = (held - offset) as usize;
            if skip < data.len() {
                added += (data.len() - skip) as u64;
                if self.total + added > limits.max_total {
                    return Err(Error::Limit(format!(
                        "a cache past {} bytes",
                        limits.max_total
                    )));
                }
                b.data.extend_from_slice(&data[skip..]);
            }
            // Pieces the gap kept apart, now joined.
            while let Some(i) = b.pieces.iter().position(|p| p.0 <= b.data.len() as u64) {
                let (o, piece) = b.pieces.remove(i);
                let skip = (b.data.len() as u64 - o) as usize;
                if skip < piece.len() {
                    b.data.extend_from_slice(&piece[skip..]);
                }
            }
        } else if !data.is_empty() {
            if b.pieces.len() >= limits.max_pieces {
                return Err(Error::Limit("too many pieces of a bin past a gap".into()));
            }
            added += data.len() as u64;
            if self.total + added > limits.max_total {
                return Err(Error::Limit(format!(
                    "a cache past {} bytes",
                    limits.max_total
                )));
            }
            b.pieces.push((offset, data.to_vec()));
        }
        self.total += added;
        Ok(())
    }

    /// The bytes of `bin` held from its start.
    pub fn bin(&self, bin: BinKey) -> Option<&[u8]> {
        self.bins.get(&bin).map(|b| b.data.as_slice())
    }

    /// Whether all of `bin` is held.
    pub fn is_complete(&self, bin: BinKey) -> bool {
        self.bins
            .get(&bin)
            .is_some_and(|b| b.len == Some(b.data.len() as u64))
    }

    /// The bytes held, over every bin.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// A `model` field's items telling a server what this cache holds.
    pub fn model_items(&self) -> Vec<ModelItem> {
        let mut keys: Vec<_> = self.bins.keys().copied().collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|k| {
                let b = &self.bins[&k];
                let complete = b.len == Some(b.data.len() as u64);
                if b.data.is_empty() && !complete {
                    return None;
                }
                let amount = if complete {
                    Amount::All
                } else {
                    Amount::Bytes(b.data.len() as u64)
                };
                let mut item = ModelItem::explicit(false, k.class, Some(k.id), amount);
                item.codestreams = vec![(k.codestream, Some(k.codestream))];
                Some(item)
            })
            .collect()
    }

    fn main_header(&self) -> Result<&[u8]> {
        let key = BinKey::new(stream::MAIN_HEADER, 0);
        if !self.is_complete(key) {
            return Err(Error::Incomplete("the main header".into()));
        }
        Ok(self.bin(key).unwrap_or_default())
    }

    /// The main header and the complete tile headers, as a codestream of empty tiles.
    fn skeleton(&self) -> Result<(Vec<u8>, Vec<bool>)> {
        let main = self.main_header()?;
        // The engine reads a codestream with at least one tile-part: an empty one for tile 0.
        let mut out = main.to_vec();
        tile_part(&mut out, 0, &[], &[])?;
        out.extend_from_slice(&[0xff, 0xd9]);
        let tiles = engine::parse(&out)?.header.tile_count();
        out.truncate(main.len());
        let mut present = vec![false; tiles as usize];
        for t in 0..tiles {
            let key = BinKey::new(stream::TILE_HEADER, u64::from(t));
            if self.is_complete(key) {
                let header = self.bin(key).unwrap_or_default();
                tile_part(&mut out, t, header, &[])?;
                present[t as usize] = true;
            }
        }
        if !present.contains(&true) {
            tile_part(&mut out, 0, &[], &[])?;
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        Ok((out, present))
    }

    /// The image's header, from the main header data-bin.
    pub fn header(&self) -> Result<engine::Header> {
        let (skeleton, _) = self.skeleton()?;
        Ok(engine::parse(&skeleton)?.header)
    }

    /// Resolve a request's window against the image as the cache knows it.
    pub fn resolve(&self, req: &Request) -> Result<View> {
        let (skeleton, present) = self.skeleton()?;
        let cs = engine::parse(&skeleton)?;
        let mut max_reduce = u32::MAX;
        for (t, &p) in present.iter().enumerate() {
            if p {
                for c in engine::tile_layout(&cs, t as u32)?.components {
                    max_reduce = max_reduce.min(c.resolutions.len() as u32 - 1);
                }
            }
        }
        if max_reduce == u32::MAX {
            max_reduce = 0;
        }
        view::resolve(&cs.header, max_reduce, req)
    }

    /// The codestream rebuilt from the cache.
    pub fn codestream(&self) -> Result<Vec<u8>> {
        let (skeleton, present) = self.skeleton()?;
        let cs = engine::parse(&skeleton)?;
        let main = self.main_header()?;
        let tiles = cs.header.tile_count();
        let comps = cs.codestream_components().len() as u64;
        let mut out = main.to_vec();
        for t in 0..tiles {
            if !present[t as usize] {
                // Tile-parts whole in a tile data-bin, where there is one.
                if let Some(bin) = self.bin(BinKey::new(stream::TILE, u64::from(t))) {
                    whole_tile_parts(&mut out, bin)?;
                }
                continue;
            }
            let mut layout = engine::tile_layout(&cs, t)?;
            let empty: &[u8] = if layout.eph { &[0, 0xff, 0x92] } else { &[0] };
            // Each precinct's whole packets.
            let mut packets: HashMap<PrecinctKey, (Vec<usize>, &[u8])> = HashMap::new();
            for c in 0..layout.components.len() {
                let mut s = 0_u64;
                for r in 0..layout.components[c].resolutions.len() {
                    let g = &layout.components[c].resolutions[r];
                    let n = g.precincts_across * g.precincts_down;
                    for p in 0..n {
                        let id = precinct_id(
                            u64::from(t),
                            c as u64,
                            s + u64::from(p),
                            comps,
                            u64::from(tiles),
                        );
                        if let Some(bytes) = self.bin(BinKey::new(stream::PRECINCT, id))
                            && !bytes.is_empty()
                        {
                            let layers = layout.layers;
                            let lengths = layout.packet_lengths(c, r, p, bytes, layers)?;
                            packets.insert((c as u16, r as u8, p), (lengths, bytes));
                        }
                    }
                    s += u64::from(n);
                }
            }
            let mut body = Vec::new();
            let mut at: HashMap<PrecinctKey, usize> = HashMap::new();
            for key in &layout.order {
                let k = (key.component, key.resolution, key.precinct);
                match packets.get(&k) {
                    Some((lengths, bytes)) if usize::from(key.layer) < lengths.len() => {
                        let start = at.entry(k).or_insert(0);
                        let len = lengths[usize::from(key.layer)];
                        let mut packet = &bytes[*start..*start + len];
                        *start += len;
                        // SOP's sequence number would be wrong here: it is left out.
                        if packet.starts_with(&[0xff, 0x91]) {
                            packet = &packet[6..];
                        }
                        body.extend_from_slice(packet);
                    }
                    _ => body.extend_from_slice(empty),
                }
            }
            let key = BinKey::new(stream::TILE_HEADER, u64::from(t));
            tile_part(&mut out, t, self.bin(key).unwrap_or_default(), &body)?;
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        Ok(out)
    }

    /// Metadata-bin 0, where it is complete.
    pub fn metadata(&self) -> Option<&[u8]> {
        let key = BinKey::new(stream::METADATA, 0);
        if self.is_complete(key) {
            self.bin(key)
        } else {
            None
        }
    }

    /// A JP2 family file from metadata-bin 0 and the rebuilt codestream, or the codestream
    /// alone where the target is one (metadata-bin 0 empty, A.3.6.1, or not held).
    pub fn file(&self) -> Result<Vec<u8>> {
        let codestream = self.codestream()?;
        match self.metadata() {
            Some(m) if !m.is_empty() => boxes::rebuild_file(m, &codestream),
            _ => Ok(codestream),
        }
    }
}

/// A precinct of a tile: component, resolution and precinct.
type PrecinctKey = (u16, u8, u32);

fn tile_part(out: &mut Vec<u8>, tile: u32, header: &[u8], body: &[u8]) -> Result<()> {
    let psot = 14 + header.len() as u64 + body.len() as u64;
    let psot = u32::try_from(psot).map_err(|_| Error::Limit("a tile past 4 GiB".into()))?;
    let tile =
        u16::try_from(tile).map_err(|_| Error::Protocol("a tile index past 65535".into()))?;
    out.extend_from_slice(&[0xff, 0x90, 0, 10]);
    out.extend_from_slice(&tile.to_be_bytes());
    out.extend_from_slice(&psot.to_be_bytes());
    out.extend_from_slice(&[0, 1]);
    out.extend_from_slice(header);
    out.extend_from_slice(&[0xff, 0x93]);
    out.extend_from_slice(body);
    Ok(())
}

/// The whole tile-parts at the start of a tile data-bin, each with its length set.
fn whole_tile_parts(out: &mut Vec<u8>, bin: &[u8]) -> Result<()> {
    let mut at = 0;
    while let Some(sot) = bin.get(at..at + 12) {
        if sot[..4] != [0xff, 0x90, 0, 10] {
            return Err(Error::Protocol("a tile data-bin without SOT".into()));
        }
        let psot = u32::from_be_bytes([sot[6], sot[7], sot[8], sot[9]]) as usize;
        let len = if psot == 0 { bin.len() - at } else { psot };
        if len < 14 || at + len > bin.len() {
            break;
        }
        let start = out.len();
        out.extend_from_slice(&bin[at..at + len]);
        out[start + 6..start + 10].copy_from_slice(&(len as u32).to_be_bytes());
        at += len;
    }
    Ok(())
}

/// What a request brought.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// The JPIP headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// The end-of-response reason.
    pub eor: Option<u8>,
    /// The body's bytes.
    pub bytes: usize,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A JPIP client of one target on one server.
pub struct Client {
    host: String,
    path: String,
    pub target: String,
    pub cache: Cache,
    /// The session's channel, once one is open.
    pub cid: Option<String>,
    /// The target's identifier, once the server has told it.
    pub tid: Option<String>,
    /// Ask for a session with the next request.
    pub want_session: bool,
    limits: Limits,
}

impl Client {
    /// A client of `target` at `url` (`http://host:port/path`).
    pub fn new(url: &str, target: &str, limits: Limits) -> Result<Self> {
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| Error::Unsupported(format!("{url}: only http")))?;
        let (host, path) = match rest.split_once('/') {
            Some((h, p)) => (h.to_owned(), format!("/{p}")),
            None => (rest.to_owned(), "/".to_owned()),
        };
        Ok(Self {
            host,
            path,
            target: target.to_owned(),
            cache: Cache::new(limits.clone()),
            cid: None,
            tid: None,
            want_session: false,
            limits,
        })
    }

    /// Send `req` (its target, channel, tid and, without a session, cache model filled in) and
    /// take the response into the cache.
    pub fn request(&mut self, mut req: Request) -> Result<Response> {
        match &self.cid {
            Some(cid) => req.cid = Some(cid.clone()),
            None => {
                req.target = Some(self.target.clone());
                if self.want_session {
                    req.cnew = Some(vec!["http".into()]);
                }
                // Stateless: the cache model goes with the request.
                req.model.extend(self.cache.model_items());
            }
        }
        req.tid = Some(self.tid.clone().unwrap_or_else(|| "0".into()));
        let r = self.exchange(&req.to_query())?;
        if r.status != 200 {
            return Err(Error::Http(
                r.status,
                String::from_utf8_lossy(&r.body).trim().to_owned(),
            ));
        }
        if let Some(tid) = r.header("jpip-tid") {
            if self.tid.as_deref().is_some_and(|t| t != tid) {
                // Another image under the same name: what the cache holds is of the old.
                self.cache = Cache::new(self.limits.clone());
            }
            self.tid = Some(tid.to_owned());
        }
        if let Some(cnew) = r.header("jpip-cnew") {
            let cid = cnew
                .split(',')
                .find_map(|p| p.trim().strip_prefix("cid="))
                .ok_or_else(|| Error::Protocol("JPIP-cnew without cid".into()))?;
            self.cid = Some(cid.to_owned());
            if let Some(path) = cnew.split(',').find_map(|p| p.trim().strip_prefix("path=")) {
                self.path = format!("/{}", path.trim_start_matches('/'));
            }
        }
        let eor = self.cache.add_stream(&r.body)?;
        Ok(Response {
            status: r.status,
            headers: r
                .headers
                .into_iter()
                .filter(|(n, _)| n.starts_with("jpip-"))
                .collect(),
            eor,
            bytes: r.body.len(),
        })
    }

    /// The image's full frame size (Eq. C-1 with `r` = 0), asking for the main header first
    /// where the cache lacks it: a request with no `fsiz` brings the headers and no image
    /// data (C.4.2). A request with this `fsiz` asks for the full resolution.
    pub fn full_frame(&mut self) -> Result<(u32, u32)> {
        if self.cache.header().is_err() {
            self.request(Request::default())?;
        }
        Ok(view::frame_size(&self.cache.header()?, 0))
    }

    /// Close the session, where one is open.
    pub fn close(&mut self) -> Result<()> {
        if let Some(cid) = self.cid.take() {
            let req = Request {
                cid: Some(cid.clone()),
                cclose: Some(vec![cid]),
                ..Request::default()
            };
            let r = self.exchange(&req.to_query())?;
            if r.status != 200 {
                return Err(Error::Http(r.status, "cclose".into()));
            }
        }
        Ok(())
    }

    fn exchange(&self, query: &str) -> Result<http::HttpResponse> {
        let addr = self
            .host
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| Error::Request(format!("no address for {}", self.host)))?;
        let mut s = TcpStream::connect_timeout(&addr, self.limits.timeout)?;
        s.set_read_timeout(Some(self.limits.timeout))?;
        s.set_write_timeout(Some(self.limits.timeout))?;
        http::exchange(
            &mut s,
            &self.host,
            &self.path,
            query,
            self.limits.max_response,
        )
    }
}
