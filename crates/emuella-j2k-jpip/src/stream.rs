// SPDX-License-Identifier: Apache-2.0
//! JPP-stream and JPT-stream messages (T.808 Annex A): the variable-length byte-aligned
//! segments (VBAS), each message's header, and the end-of-response message.

use crate::{Error, Result};

/// Precinct data-bins.
pub const PRECINCT: u8 = 0;
/// Precinct data-bins in messages with an auxiliary field.
pub const EXT_PRECINCT: u8 = 1;
/// Tile header data-bins.
pub const TILE_HEADER: u8 = 2;
/// Tile data-bins (JPT-stream).
pub const TILE: u8 = 4;
/// Tile data-bins in messages with an auxiliary field.
pub const EXT_TILE: u8 = 5;
/// The main header data-bin.
pub const MAIN_HEADER: u8 = 6;
/// Metadata-bins.
pub const METADATA: u8 = 8;

/// End-of-response reason codes (T.808 D.3).
pub mod eor {
    /// Everything of the image is at the client.
    pub const IMAGE_DONE: u8 = 1;
    /// Everything of the window of interest is at the client.
    pub const WINDOW_DONE: u8 = 2;
    /// A new request on the channel stopped this response.
    pub const WINDOW_CHANGE: u8 = 3;
    /// The byte limit (`len`) was reached.
    pub const BYTE_LIMIT: u8 = 4;
    /// The quality limit (`layers`) was reached.
    pub const QUALITY_LIMIT: u8 = 5;
    /// A limit of the session was reached.
    pub const SESSION_LIMIT: u8 = 6;
    /// A limit of the response was reached.
    pub const RESPONSE_LIMIT: u8 = 7;
    /// No reason given.
    pub const NON_SPECIFIED: u8 = 0xff;
}

/// A data-bin: its class (the base class, extended classes folded onto it), the codestream it
/// belongs to, and its in-class identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BinKey {
    pub class: u8,
    pub codestream: u64,
    pub id: u64,
}

impl BinKey {
    pub fn new(class: u8, id: u64) -> Self {
        Self {
            class: base_class(class),
            codestream: 0,
            id,
        }
    }
}

/// The class a message's class stands for: extended classes (with Aux) are their base's.
pub fn base_class(class: u8) -> u8 {
    match class {
        EXT_PRECINCT => PRECINCT,
        EXT_TILE => TILE,
        c => c,
    }
}

/// One item of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item<'a> {
    /// Bytes of a data-bin from `offset`; `complete` when they reach its end.
    Message {
        bin: BinKey,
        offset: u64,
        data: &'a [u8],
        complete: bool,
        aux: Option<u64>,
    },
    /// The end of a response, with its reason code.
    Eor { reason: u8, body: &'a [u8] },
}

/// The longest VBAS read: nine bytes, 63 bits.
const MAX_VBAS: usize = 9;

fn put_vbas(out: &mut Vec<u8>, v: u64) {
    let mut groups = 1;
    while groups < 10 && v >> (7 * groups) != 0 {
        groups += 1;
    }
    for g in (0..groups).rev() {
        let more = if g > 0 { 0x80 } else { 0 };
        out.push(more | ((v >> (7 * g)) & 0x7f) as u8);
    }
}

fn get_vbas(bytes: &[u8], at: &mut usize) -> Result<u64> {
    let mut v = 0_u64;
    for n in 0..MAX_VBAS {
        let b = *bytes
            .get(*at)
            .ok_or_else(|| Error::Protocol("a VBAS runs past the stream".into()))?;
        *at += 1;
        v = (v << 7) | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            return Ok(v);
        }
        if n + 1 == MAX_VBAS {
            break;
        }
    }
    Err(Error::Protocol("a VBAS longer than nine bytes".into()))
}

/// Writes messages, leaving out the class and codestream fields where they repeat.
#[derive(Debug, Default)]
pub struct Writer {
    pub out: Vec<u8>,
    last: Option<(u8, u64)>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    fn header(&self, bin: BinKey, offset: u64, len: u64, complete: bool) -> Vec<u8> {
        let mut h = Vec::with_capacity(16);
        let b = match self.last {
            Some((c, s)) if c == bin.class && s == bin.codestream => 1,
            Some((_, s)) if s == bin.codestream => 2,
            // The first message of a stream states both, whatever a reader assumes before it.
            _ => 3,
        };
        // Bin-ID: the in-class identifier's top four bits in the first byte, seven a byte after.
        let mut extra = 0;
        while extra < 9 && bin.id >> (4 + 7 * extra) != 0 {
            extra += 1;
        }
        let first = (if extra > 0 { 0x80 } else { 0 })
            | (b << 5)
            | (if complete { 0x10 } else { 0 })
            | ((bin.id >> (7 * extra)) & 0x0f) as u8;
        h.push(first);
        for g in (0..extra).rev() {
            let more = if g > 0 { 0x80 } else { 0 };
            h.push(more | ((bin.id >> (7 * g)) & 0x7f) as u8);
        }
        if b >= 2 {
            put_vbas(&mut h, u64::from(bin.class));
        }
        if b == 3 {
            put_vbas(&mut h, bin.codestream);
        }
        put_vbas(&mut h, offset);
        put_vbas(&mut h, len);
        h
    }

    /// The bytes a message's header would take.
    pub fn header_len(&self, bin: BinKey, offset: u64, len: u64, complete: bool) -> usize {
        self.header(bin, offset, len, complete).len()
    }

    /// Append a message of `data` at `offset` of `bin`.
    pub fn message(&mut self, bin: BinKey, offset: u64, data: &[u8], complete: bool) {
        let h = self.header(bin, offset, data.len() as u64, complete);
        self.out.extend_from_slice(&h);
        self.out.extend_from_slice(data);
        self.last = Some((bin.class, bin.codestream));
    }

    /// Append the end-of-response message.
    pub fn eor(&mut self, reason: u8) {
        self.out.extend_from_slice(&[0, reason, 0]);
    }
}

/// Reads a stream's items one by one; the class and codestream carry over between messages.
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    class: u8,
    codestream: u64,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            at: 0,
            class: PRECINCT,
            codestream: 0,
        }
    }

    /// Where the next item begins.
    pub fn position(&self) -> usize {
        self.at
    }

    fn item(&mut self) -> Result<Item<'a>> {
        let mut at = self.at;
        let first = self.bytes[at];
        at += 1;
        if first == 0 {
            let reason = *self
                .bytes
                .get(at)
                .ok_or_else(|| Error::Protocol("an EOR message cut short".into()))?;
            at += 1;
            let len = get_vbas(self.bytes, &mut at)?;
            let body = take(self.bytes, at, len)?;
            self.at = at + body.len();
            return Ok(Item::Eor { reason, body });
        }
        let b = (first >> 5) & 3;
        if b == 0 {
            return Err(Error::Protocol("a Bin-ID with no class indicator".into()));
        }
        let complete = first & 0x10 != 0;
        let mut id = u64::from(first & 0x0f);
        let mut more = first & 0x80 != 0;
        let mut n = 1;
        while more {
            let b = *self
                .bytes
                .get(at)
                .ok_or_else(|| Error::Protocol("a Bin-ID runs past the stream".into()))?;
            at += 1;
            n += 1;
            if n > MAX_VBAS {
                return Err(Error::Protocol("a Bin-ID longer than nine bytes".into()));
            }
            id = (id << 7) | u64::from(b & 0x7f);
            more = b & 0x80 != 0;
        }
        let mut class = self.class;
        let mut codestream = self.codestream;
        if b >= 2 {
            let c = get_vbas(self.bytes, &mut at)?;
            class =
                u8::try_from(c).map_err(|_| Error::Protocol(format!("a data-bin class of {c}")))?;
        }
        if b == 3 {
            codestream = get_vbas(self.bytes, &mut at)?;
        }
        let offset = get_vbas(self.bytes, &mut at)?;
        let len = get_vbas(self.bytes, &mut at)?;
        let aux = if class & 1 == 1 {
            Some(get_vbas(self.bytes, &mut at)?)
        } else {
            None
        };
        if offset.checked_add(len).is_none() {
            return Err(Error::Protocol("a message past 2^64 bytes".into()));
        }
        let data = take(self.bytes, at, len)?;
        self.at = at + data.len();
        self.class = class;
        self.codestream = codestream;
        Ok(Item::Message {
            bin: BinKey {
                class: base_class(class),
                codestream,
                id,
            },
            offset,
            data,
            complete,
            aux,
        })
    }
}

fn take(bytes: &[u8], at: usize, len: u64) -> Result<&[u8]> {
    usize::try_from(len)
        .ok()
        .and_then(|len| bytes.get(at..at.checked_add(len)?))
        .ok_or_else(|| Error::Protocol("a message's body runs past the stream".into()))
}

impl<'a> Iterator for Reader<'a> {
    type Item = Result<Item<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.bytes.len() {
            return None;
        }
        let item = self.item();
        if item.is_err() {
            // Nothing past an error is read.
            self.at = self.bytes.len();
        }
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let mut w = Writer::new();
        let bins = [
            BinKey::new(MAIN_HEADER, 0),
            BinKey::new(TILE_HEADER, 3),
            BinKey::new(PRECINCT, 0x1234_5678),
            BinKey::new(PRECINCT, 15),
            BinKey {
                class: METADATA,
                codestream: 7,
                id: 16,
            },
        ];
        for (k, bin) in bins.iter().enumerate() {
            w.message(*bin, k as u64 * 300, &[k as u8; 5], k % 2 == 0);
        }
        w.eor(eor::WINDOW_DONE);
        let items: Vec<_> = Reader::new(&w.out).collect::<Result<_>>().unwrap();
        assert_eq!(items.len(), bins.len() + 1);
        for (k, bin) in bins.iter().enumerate() {
            let Item::Message {
                bin: got,
                offset,
                data,
                complete,
                aux,
            } = &items[k]
            else {
                panic!("not a message");
            };
            assert_eq!(got, bin);
            assert_eq!(*offset, k as u64 * 300);
            assert_eq!(*data, &[k as u8; 5]);
            assert_eq!(*complete, k % 2 == 0);
            assert_eq!(*aux, None);
        }
        assert_eq!(
            items[bins.len()],
            Item::Eor {
                reason: eor::WINDOW_DONE,
                body: &[]
            }
        );
    }

    #[test]
    fn vbas_bounds() {
        let mut v = Vec::new();
        put_vbas(&mut v, u64::MAX >> 1);
        let mut at = 0;
        assert_eq!(get_vbas(&v, &mut at).unwrap(), u64::MAX >> 1);
        let long = [0xff_u8; 12];
        assert!(get_vbas(&long, &mut 0).is_err());
        // A message whose length runs past the stream.
        assert!(
            Reader::new(&[0x40 | 0x10, 6, 0, 50, 1])
                .next()
                .unwrap()
                .is_err()
        );
    }
}
