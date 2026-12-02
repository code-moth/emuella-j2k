// SPDX-License-Identifier: Apache-2.0
//! JPIP requests (T.808 Annex C): the fields this crate reads and writes, from and to a query
//! string. A field T.808 does not define is refused (D.1.3.4), as is a field given twice
//! (C.1.3); fields T.808 defines that this crate does not act on are kept in
//! [`Request::other`] for the server to answer as `server` documents.

use crate::model::{self, ModelItem};
use crate::{Error, Result};

/// How `fsiz` picks a resolution when none matches it exactly (C.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Round {
    /// The largest resolution no larger than asked, either way.
    #[default]
    Down,
    /// The smallest resolution no smaller than asked, either way.
    Up,
    /// The resolution whose area is nearest the area asked.
    Closest,
}

/// The stream type asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamType {
    #[default]
    Jpp,
    Jpt,
}

impl StreamType {
    /// Its media type.
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Jpp => "image/jpp-stream",
            Self::Jpt => "image/jpt-stream",
        }
    }
}

/// A request's fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    /// `target`: the image's name on the server.
    pub target: Option<String>,
    /// `tid`: the target identifier the client knows, `0` to ask for it.
    pub tid: Option<String>,
    /// `cid`: the channel of a session.
    pub cid: Option<String>,
    /// `cnew`: a new channel asked for, with its transports.
    pub cnew: Option<Vec<String>>,
    /// `cclose`: channels to close, or `*`.
    pub cclose: Option<Vec<String>>,
    /// `fsiz`: the frame size and how to round it.
    pub fsiz: Option<(u32, u32, Round)>,
    /// `roff`: the region's offset in the frame.
    pub roff: Option<(u32, u32)>,
    /// `rsiz`: the region's size in the frame.
    pub rsiz: Option<(u32, u32)>,
    /// `comps`: ranges of components, the second bound inclusive (`None` open).
    pub comps: Option<Vec<(u32, Option<u32>)>>,
    /// `layers`: the quality layers wanted.
    pub layers: Option<u16>,
    /// `len`: the most bytes the response's body may hold.
    pub len: Option<u64>,
    /// `type`: the stream types accepted, in preference order.
    pub stream_types: Vec<StreamType>,
    /// `model`: what the client holds.
    pub model: Vec<ModelItem>,
    /// `need` (C.8.4): what a stateless request's client lacks.
    pub need: Vec<ModelItem>,
    /// `qid` (C.3.5): the request's identifier in its channel.
    pub qid: Option<u64>,
    /// `handled` (C.10.4): the client asks which fields the server handles.
    pub handled: bool,
    /// `metareq`: the metadata asked for, as sent.
    pub metareq: Option<String>,
    /// Other fields of C.1.2, which this crate does not act on, as sent.
    pub other: Vec<(String, String)>,
}

/// The request fields of T.808 C.1.2.
pub const FIELDS: [&str; 41] = [
    "target",
    "subtarget",
    "tid",
    "cid",
    "cnew",
    "cclose",
    "qid",
    "fsiz",
    "roff",
    "rsiz",
    "fvsiz",
    "rvoff",
    "rvsiz",
    "comps",
    "stream",
    "context",
    "srate",
    "roi",
    "layers",
    "mctres",
    "metareq",
    "len",
    "quality",
    "align",
    "wait",
    "type",
    "drate",
    "sendto",
    "abandon",
    "barrier",
    "twait",
    "model",
    "tpmodel",
    "need",
    "tpneed",
    "mset",
    "upload",
    "cap",
    "pref",
    "csf",
    "handled",
];

/// The most bytes a request's query may hold.
pub const MAX_QUERY: usize = 1 << 20;

fn percent_decode(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| Error::Request("a bad percent escape".into()))?;
                out.push(hex);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| Error::Request("a field that is not UTF-8".into()))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~,:*[]/".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

fn number<T: std::str::FromStr>(s: &str, field: &str) -> Result<T> {
    s.trim()
        .parse()
        .map_err(|_| Error::Request(format!("{field}: {s:?} is not a number")))
}

fn pair(v: &str, field: &str) -> Result<(u32, u32)> {
    let mut it = v.split(',');
    let (Some(a), Some(b), None) = (it.next(), it.next(), it.next()) else {
        return Err(Error::Request(format!("{field} needs two numbers")));
    };
    Ok((number(a, field)?, number(b, field)?))
}

impl Request {
    /// Parse a query string (`a=b&c=d`, percent-encoded).
    pub fn parse(query: &str) -> Result<Self> {
        if query.len() > MAX_QUERY {
            return Err(Error::Limit(format!(
                "a query of {} bytes, past {MAX_QUERY}",
                query.len()
            )));
        }
        let mut r = Request::default();
        let mut seen: Vec<String> = Vec::new();
        for field in query.split('&').filter(|f| !f.is_empty()) {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let name = percent_decode(name)?;
            let v = percent_decode(value)?;
            if !FIELDS.contains(&name.as_str()) {
                return Err(Error::Request(format!("an unknown field {name:?}")));
            }
            if seen.contains(&name) {
                return Err(Error::Request(format!("{name} given twice")));
            }
            seen.push(name.clone());
            match name.as_str() {
                "target" => r.target = Some(v),
                "tid" => r.tid = Some(v),
                "cid" => r.cid = Some(v),
                "cnew" => r.cnew = Some(v.split(',').map(str::to_owned).collect()),
                "cclose" => r.cclose = Some(v.split(',').map(str::to_owned).collect()),
                "fsiz" => {
                    let parts: Vec<&str> = v.split(',').collect();
                    if !(2..=3).contains(&parts.len()) {
                        return Err(Error::Request("fsiz needs two numbers".into()));
                    }
                    let round = match parts.get(2).copied() {
                        None | Some("round-down") => Round::Down,
                        Some("round-up") => Round::Up,
                        Some("closest") => Round::Closest,
                        Some(o) => return Err(Error::Request(format!("fsiz rounding {o:?}"))),
                    };
                    r.fsiz = Some((number(parts[0], "fsiz")?, number(parts[1], "fsiz")?, round));
                }
                "roff" => r.roff = Some(pair(&v, "roff")?),
                "rsiz" => r.rsiz = Some(pair(&v, "rsiz")?),
                "comps" => {
                    let mut ranges = Vec::new();
                    for part in v.split(',') {
                        if ranges.len() >= 1 << 14 {
                            return Err(Error::Limit("comps lists too many ranges".into()));
                        }
                        let range = match part.split_once('-') {
                            Some((a, "")) => (number(a, "comps")?, None),
                            Some((a, b)) => (number(a, "comps")?, Some(number(b, "comps")?)),
                            None => {
                                let a = number(part, "comps")?;
                                (a, Some(a))
                            }
                        };
                        if range.1.is_some_and(|b| b < range.0) {
                            return Err(Error::Request("comps: a range that ends first".into()));
                        }
                        ranges.push(range);
                    }
                    r.comps = Some(ranges);
                }
                "layers" => r.layers = Some(number(&v, "layers")?),
                "len" => r.len = Some(number(&v, "len")?),
                "type" => {
                    for t in v.split(',') {
                        // The extended message forms (`;ptype=ext`, `;ttype=ext`, C.7.3) are
                        // not served: a type with parameters is passed over.
                        match t.trim() {
                            "jpp-stream" | "image/jpp-stream" => {
                                r.stream_types.push(StreamType::Jpp)
                            }
                            "jpt-stream" | "image/jpt-stream" => {
                                r.stream_types.push(StreamType::Jpt)
                            }
                            _ => {}
                        }
                    }
                    if r.stream_types.is_empty() {
                        return Err(Error::MediaType(format!("type {v:?}")));
                    }
                }
                "model" => r.model = model::parse(&v)?,
                "need" => {
                    r.need = model::parse(&v)?;
                    if r.need.iter().any(|i| i.subtract) {
                        return Err(Error::Request("need with a subtractive item".into()));
                    }
                }
                "qid" => r.qid = Some(number(&v, "qid")?),
                "handled" => r.handled = true,
                "metareq" => r.metareq = Some(v),
                _ => {
                    if r.other.len() >= 64 {
                        return Err(Error::Limit("too many request fields".into()));
                    }
                    r.other.push((name, v));
                }
            }
        }
        Ok(r)
    }

    /// The query string that asks for this request.
    pub fn to_query(&self) -> String {
        let mut f: Vec<(String, String)> = Vec::new();
        let mut add = |n: &str, v: String| f.push((n.to_owned(), v));
        if let Some(t) = &self.target {
            add("target", t.clone());
        }
        if let Some(t) = &self.tid {
            add("tid", t.clone());
        }
        if let Some(c) = &self.cid {
            add("cid", c.clone());
        }
        if let Some(c) = &self.cnew {
            add("cnew", c.join(","));
        }
        if let Some(c) = &self.cclose {
            add("cclose", c.join(","));
        }
        if let Some((x, y, round)) = self.fsiz {
            let r = match round {
                Round::Down => String::new(),
                Round::Up => ",round-up".into(),
                Round::Closest => ",closest".into(),
            };
            add("fsiz", format!("{x},{y}{r}"));
        }
        if let Some((x, y)) = self.roff {
            add("roff", format!("{x},{y}"));
        }
        if let Some((x, y)) = self.rsiz {
            add("rsiz", format!("{x},{y}"));
        }
        if let Some(c) = &self.comps {
            let parts: Vec<String> = c
                .iter()
                .map(|&(a, b)| match b {
                    Some(b) if b == a => a.to_string(),
                    Some(b) => format!("{a}-{b}"),
                    None => format!("{a}-"),
                })
                .collect();
            add("comps", parts.join(","));
        }
        if let Some(l) = self.layers {
            add("layers", l.to_string());
        }
        if let Some(l) = self.len {
            add("len", l.to_string());
        }
        if !self.stream_types.is_empty() {
            let t: Vec<&str> = self
                .stream_types
                .iter()
                .map(|t| match t {
                    StreamType::Jpp => "jpp-stream",
                    StreamType::Jpt => "jpt-stream",
                })
                .collect();
            add("type", t.join(","));
        }
        if !self.model.is_empty() {
            add("model", model::format(&self.model));
        }
        if !self.need.is_empty() {
            add("need", model::format(&self.need));
        }
        if let Some(q) = self.qid {
            add("qid", q.to_string());
        }
        if self.handled {
            add("handled", String::new());
        }
        if let Some(m) = &self.metareq {
            add("metareq", m.clone());
        }
        for (n, v) in &self.other {
            add(n, v.clone());
        }
        f.iter()
            .map(|(n, v)| format!("{}={}", percent_encode(n), percent_encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    /// The components asked for, below `count`; `None` all.
    pub fn components(&self, count: usize) -> Option<Vec<usize>> {
        let ranges = self.comps.as_ref()?;
        let mut out = Vec::new();
        let mut seen = vec![false; count];
        for &(a, b) in ranges {
            let end = b.map_or(count, |b| (b as usize).saturating_add(1).min(count));
            for (c, seen) in seen.iter_mut().enumerate().take(end).skip(a as usize) {
                if !*seen {
                    *seen = true;
                    out.push(c);
                }
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trip() {
        let q = "target=a%20b.jp2&fsiz=640,480,round-up&roff=8,16&rsiz=100,50&comps=0-1,3&layers=2\
                 &len=4000&type=jpp-stream&model=Hm,H0,P3:L2,-P7,[1-3],t0c1:L2&cnew=http\
                 &metareq=[jp2h]&qid=7&handled&quality=50";
        let r = Request::parse(q).unwrap();
        assert_eq!(r.target.as_deref(), Some("a b.jp2"));
        assert_eq!(r.fsiz, Some((640, 480, Round::Up)));
        assert_eq!(r.comps, Some(vec![(0, Some(1)), (3, Some(3))]));
        assert_eq!(r.components(3), Some(vec![0, 1]));
        assert_eq!(r.model.len(), 5);
        assert_eq!(r.qid, Some(7));
        assert!(r.handled);
        assert_eq!(r.other, vec![("quality".to_owned(), "50".to_owned())]);
        let again = Request::parse(&r.to_query()).unwrap();
        assert_eq!(again, r);
    }

    #[test]
    fn bad_fields() {
        for q in [
            "fsiz=1",
            "roff=a,b",
            "comps=3-1",
            "len=-1",
            "type=jpx",
            "type=jpp-stream;ptype=ext",
            "target=%zz",
            "fsiz=1,1&fsiz=2,2",
            "nosuchfield=1",
            "need=-P1",
            "model=[1]",
        ] {
            assert!(Request::parse(q).is_err(), "{q}");
        }
    }
}
