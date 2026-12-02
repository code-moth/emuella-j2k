// SPDX-License-Identifier: Apache-2.0
//! The cache model (T.808 Annex B) and the `model` and `need` fields (C.8.1, C.8.4).
//!
//! A `model` value is a comma-separated list of model-items (C.8.1.1). A codestream qualifier
//! is an item of its own, `[` one or more ranges separated by `;` `]`, each `a`, `a-b` or `a-`
//! (open-ended); it applies to every model-element after it until the next qualifier, and
//! elements before any qualifier refer to codestream 0 (this crate reads no `stream` field).
//! The older glued form `[n]Hm` is read too, and `[n]` there qualifies that element and those
//! after it.
//!
//! Model-elements, each with an optional leading `-` (subtractive):
//!
//! - explicit bin descriptors (C.8.1.2): `Hm`, `H<n>`, `P<n>`, `T<n>`, `M<n>`, each but `Hm`
//!   with `*` for every bin of the class, and an optional `:<bytes>` or, for precincts,
//!   `:L<layers>`; a wildcard keeps its amount (`-P*:L3`: at most three layers of any precinct);
//! - implicit bin descriptors (C.8.1.3): one or more of `t`, `c`, `r`, `p` (tile, component,
//!   resolution, position), each with an index, `*`, or an inclusive range `a-b`, and an
//!   optional `:L<layers>`. A prefix left out stands for every index. A tile range is the
//!   rectangle of tiles between its two corner tiles, a position range the rectangle of
//!   precincts between its two corner precincts.
//!
//! Wildcards, index ranges and qualifiers naming more than one codestream are for stateless
//! requests only (C.8.1.1–C.8.1.3); [`ModelItem::stateless_only`] tells them, and the server
//! refuses them in a session.

use std::collections::HashMap;

use crate::stream::{self, BinKey};
use crate::{Error, Result};

/// How much of a bin a model item speaks of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Amount {
    /// All of it.
    All,
    /// Its first bytes.
    Bytes(u64),
    /// A precinct's first quality layers.
    Layers(u16),
}

/// One index of an implicit bin descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Index {
    /// The prefix was left out: every index.
    Omitted,
    /// `*`: every index (stateless requests only).
    Any,
    One(u64),
    /// `a-b`, inclusive (stateless requests only).
    Range(u64, u64),
}

impl Index {
    /// Whether `i` is in this index set, for a one-dimensional index.
    pub fn contains(self, i: u64) -> bool {
        match self {
            Self::Omitted | Self::Any => true,
            Self::One(a) => a == i,
            Self::Range(a, b) => (a..=b).contains(&i),
        }
    }

    /// Whether `(x, y)` is in this index set over a raster of `across` columns: a range is
    /// the rectangle between its corners.
    pub fn contains_2d(self, i: u64, across: u64) -> bool {
        match self {
            Self::Range(a, b) if across > 0 => {
                let (x, y) = (i % across, i / across);
                let (x0, y0, x1, y1) = (a % across, a / across, b % across, b / across);
                (x0.min(x1)..=x0.max(x1)).contains(&x) && (y0..=y1).contains(&y)
            }
            other => other.contains(i),
        }
    }

    fn stateless_only(self) -> bool {
        matches!(self, Self::Any | Self::Range(..))
    }
}

/// An implicit bin descriptor (C.8.1.3): precincts by tile, component, resolution and
/// position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Implicit {
    pub tile: Index,
    pub component: Index,
    pub resolution: Index,
    pub position: Index,
}

/// The bins a model-element names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bins {
    /// An explicit descriptor: a class, and an in-class identifier or `None` for `*`.
    Explicit { class: u8, id: Option<u64> },
    /// An implicit descriptor of precincts.
    Implicit(Implicit),
}

/// A codestream qualifier's range: first, and last (inclusive; `None` open-ended).
pub type CodestreamRange = (u64, Option<u64>);

/// One model-element of a `model` or `need` field, with the codestream qualifier in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelItem {
    /// `-`: the client does not hold this (beyond `amount`, where one is given).
    pub subtract: bool,
    /// The codestreams the element applies to.
    pub codestreams: Vec<CodestreamRange>,
    pub bins: Bins,
    pub amount: Amount,
}

impl ModelItem {
    /// An explicit element of codestream 0.
    pub fn explicit(subtract: bool, class: u8, id: Option<u64>, amount: Amount) -> Self {
        Self {
            subtract,
            codestreams: vec![(0, Some(0))],
            bins: Bins::Explicit { class, id },
            amount,
        }
    }

    /// Whether it applies to codestream `cs`.
    pub fn applies_to(&self, cs: u64) -> bool {
        self.codestreams
            .iter()
            .any(|&(a, b)| cs >= a && b.is_none_or(|b| cs <= b))
    }

    /// Whether T.808 allows it only in stateless requests: a wildcard, an index range, or a
    /// qualifier naming more than one codestream.
    pub fn stateless_only(&self) -> bool {
        let many =
            self.codestreams.len() > 1 || self.codestreams.iter().any(|&(a, b)| b != Some(a));
        many || match self.bins {
            Bins::Explicit { id, .. } => id.is_none(),
            Bins::Implicit(i) => [i.tile, i.component, i.resolution, i.position]
                .iter()
                .any(|x| x.stateless_only()),
        }
    }
}

/// The most items a `model` field may hold.
pub const MAX_ITEMS: usize = 1 << 17;

/// The most ranges a codestream qualifier may hold.
const MAX_RANGES: usize = 256;

fn qualifier(s: &str) -> Option<Vec<CodestreamRange>> {
    let mut out = Vec::new();
    for range in s.split(';') {
        if out.len() >= MAX_RANGES {
            return None;
        }
        out.push(match range.split_once('-') {
            None => {
                let a = range.parse().ok()?;
                (a, Some(a))
            }
            Some((a, "")) => (a.parse().ok()?, None),
            Some((a, b)) => {
                let (a, b): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
                if b < a {
                    return None;
                }
                (a, Some(b))
            }
        });
    }
    Some(out)
}

fn implicit(s: &str) -> Option<Implicit> {
    let mut idx = [None; 4];
    let mut rest = s;
    while let Some(prefix) = rest.chars().next() {
        let slot = "tcrp".find(prefix)?;
        rest = &rest[1..];
        let end = rest.find(['t', 'c', 'r', 'p']).unwrap_or(rest.len());
        let (v, after) = rest.split_at(end);
        rest = after;
        let index = if v == "*" {
            Index::Any
        } else if let Some((a, b)) = v.split_once('-') {
            let (a, b): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
            if b < a {
                return None;
            }
            Index::Range(a, b)
        } else {
            Index::One(v.parse().ok()?)
        };
        if idx[slot].replace(index).is_some() {
            return None;
        }
    }
    let get = |k: usize| idx[k].unwrap_or(Index::Omitted);
    Some(Implicit {
        tile: get(0),
        component: get(1),
        resolution: get(2),
        position: get(3),
    })
}

/// Parse a `model` (or `need`) field's value.
pub fn parse(value: &str) -> Result<Vec<ModelItem>> {
    let mut out = Vec::new();
    let mut codestreams = vec![(0, Some(0))];
    let mut dangling = false;
    for raw in value.split(',') {
        if out.len() >= MAX_ITEMS {
            return Err(Error::Limit(format!(
                "a model of more than {MAX_ITEMS} items"
            )));
        }
        let bad = || Error::Request(format!("model: {raw:?}"));
        let mut s = raw;
        let mut subtract = false;
        if let Some(rest) = s.strip_prefix('-') {
            s = rest;
            subtract = true;
        }
        if let Some(rest) = s.strip_prefix('[') {
            let (q, rest) = rest.split_once(']').ok_or_else(bad)?;
            codestreams = qualifier(q).ok_or_else(bad)?;
            s = rest;
            if s.is_empty() {
                // The standard form: a qualifier is an item of its own.
                if subtract {
                    return Err(bad());
                }
                dangling = true;
                continue;
            }
            // The older glued form, `[n]Hm` or `-[n]Hm`.
            if let Some(rest) = s.strip_prefix('-') {
                if subtract {
                    return Err(bad());
                }
                s = rest;
                subtract = true;
            }
        }
        let (bin, amount) = s.split_once(':').unwrap_or((s, ""));
        let bins = if bin == "Hm" {
            Bins::Explicit {
                class: stream::MAIN_HEADER,
                id: Some(0),
            }
        } else {
            let mut chars = bin.chars();
            let class = match chars.next() {
                Some('H') => Some(stream::TILE_HEADER),
                Some('P') => Some(stream::PRECINCT),
                Some('T') => Some(stream::TILE),
                Some('M') => Some(stream::METADATA),
                Some('t' | 'c' | 'r' | 'p') => None,
                _ => return Err(bad()),
            };
            match class {
                Some(class) => {
                    let rest = chars.as_str();
                    let id = if rest == "*" {
                        None
                    } else {
                        Some(rest.parse().map_err(|_| bad())?)
                    };
                    Bins::Explicit { class, id }
                }
                None => Bins::Implicit(implicit(bin).ok_or_else(bad)?),
            }
        };
        let precincts = matches!(
            bins,
            Bins::Implicit(_)
                | Bins::Explicit {
                    class: stream::PRECINCT,
                    ..
                }
        );
        let amount = if amount.is_empty() {
            if s.ends_with(':') {
                return Err(bad());
            }
            Amount::All
        } else if let Some(l) = amount.strip_prefix('L') {
            if !precincts {
                return Err(bad());
            }
            Amount::Layers(l.parse().map_err(|_| bad())?)
        } else if matches!(bins, Bins::Implicit(_)) {
            // Implicit descriptors take a number of layers only (C.8.1.3).
            return Err(bad());
        } else {
            Amount::Bytes(amount.parse().map_err(|_| bad())?)
        };
        dangling = false;
        out.push(ModelItem {
            subtract,
            codestreams: codestreams.clone(),
            bins,
            amount,
        });
    }
    if dangling {
        // A qualifier qualifies the element after it (C.8.1.1).
        return Err(Error::Request(
            "model: a codestream qualifier ends it".into(),
        ));
    }
    Ok(out)
}

fn format_index(prefix: char, i: Index, s: &mut String) {
    match i {
        Index::Omitted => {}
        Index::Any => s.push_str(&format!("{prefix}*")),
        Index::One(a) => s.push_str(&format!("{prefix}{a}")),
        Index::Range(a, b) => s.push_str(&format!("{prefix}{a}-{b}")),
    }
}

/// A `model` field's value for `items`, codestream qualifiers as items of their own.
pub fn format(items: &[ModelItem]) -> String {
    let mut out = Vec::with_capacity(items.len());
    let mut codestreams = vec![(0, Some(0))];
    for item in items {
        if item.codestreams != codestreams {
            codestreams.clone_from(&item.codestreams);
            let ranges: Vec<String> = codestreams
                .iter()
                .map(|&(a, b)| match b {
                    Some(b) if b == a => a.to_string(),
                    Some(b) => format!("{a}-{b}"),
                    None => format!("{a}-"),
                })
                .collect();
            out.push(format!("[{}]", ranges.join(";")));
        }
        let mut s = String::new();
        if item.subtract {
            s.push('-');
        }
        match item.bins {
            Bins::Explicit { class, id } => {
                let id = id.map_or("*".to_owned(), |i| i.to_string());
                match class {
                    stream::MAIN_HEADER => s.push_str("Hm"),
                    stream::TILE_HEADER => s.push_str(&format!("H{id}")),
                    stream::PRECINCT => s.push_str(&format!("P{id}")),
                    stream::TILE => s.push_str(&format!("T{id}")),
                    _ => s.push_str(&format!("M{id}")),
                }
            }
            Bins::Implicit(i) => {
                format_index('t', i.tile, &mut s);
                format_index('c', i.component, &mut s);
                format_index('r', i.resolution, &mut s);
                format_index('p', i.position, &mut s);
                if s.is_empty() || s == "-" {
                    // Every precinct: written with an explicit wildcard index.
                    s.push_str("t*");
                }
            }
        }
        match item.amount {
            Amount::All => {}
            Amount::Bytes(n) => s.push_str(&format!(":{n}")),
            Amount::Layers(n) => s.push_str(&format!(":L{n}")),
        }
        out.push(s);
    }
    out.join(",")
}

/// The image a cache model is applied against: the bins a wildcard or an implicit
/// descriptor stands for, and the bytes a precinct's first layers take.
pub trait Resolver {
    /// The in-class identifiers of every bin of `class` in codestream 0.
    fn bins_of(&self, class: u8) -> Vec<u64>;
    /// The in-class identifiers of the precincts an implicit descriptor names.
    fn precincts(&self, implicit: &Implicit) -> Vec<u64>;
    /// The bytes of the first `layers` layers of a precinct.
    fn layer_bytes(&self, id: u64, layers: u16) -> u64;
}

/// What a client holds: for each bin, the bytes from its start (`u64::MAX`: all of it).
#[derive(Debug, Clone, Default)]
pub struct CacheModel {
    held: HashMap<BinKey, u64>,
    /// Classes held whole by a wildcard, and those taken away by one.
    whole: Vec<(u64, u8, bool)>,
}

impl CacheModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The bytes of `bin` held.
    pub fn held(&self, bin: BinKey) -> u64 {
        if let Some(&n) = self.held.get(&bin) {
            return n;
        }
        match self
            .whole
            .iter()
            .rev()
            .find(|(cs, class, _)| *cs == bin.codestream && *class == bin.class)
        {
            Some((_, _, true)) => u64::MAX,
            _ => 0,
        }
    }

    /// Record that the first `n` bytes of `bin` are held, at least.
    pub fn add(&mut self, bin: BinKey, n: u64) {
        let now = self.held(bin);
        if n > now {
            self.held.insert(bin, n);
        }
    }

    /// Record that exactly the first `n` bytes of `bin` are held.
    pub fn set(&mut self, bin: BinKey, n: u64) {
        self.held.insert(bin, n);
    }

    /// The number of bins with an entry of their own.
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty() && self.whole.is_empty()
    }

    fn apply_one(&mut self, bin: BinKey, subtract: bool, amount: Amount, image: &dyn Resolver) {
        let n = match amount {
            Amount::All => u64::MAX,
            Amount::Bytes(n) => n,
            Amount::Layers(l) => image.layer_bytes(bin.id, l),
        };
        if subtract {
            // Held no further than `n` (nothing, for a bare `-`).
            let n = if amount == Amount::All { 0 } else { n };
            let now = self.held(bin);
            self.set(bin, now.min(n));
        } else {
            self.add(bin, n);
        }
    }

    /// Apply a `model` field's items to the model of codestream 0 of `image`. Items of other
    /// codestreams are passed over (this crate serves codestream 0 only). Wildcards and
    /// implicit descriptors expand to at most `budget` bins in all; past that, an error.
    pub fn apply(
        &mut self,
        items: &[ModelItem],
        image: &dyn Resolver,
        budget: usize,
    ) -> Result<()> {
        let mut left = budget;
        let mut take = |n: usize| -> Result<()> {
            left = left.checked_sub(n).ok_or_else(|| {
                Error::Limit(format!("model items standing for more than {budget} bins"))
            })?;
            Ok(())
        };
        for item in items.iter().filter(|i| i.applies_to(0)) {
            match item.bins {
                Bins::Explicit {
                    class,
                    id: Some(id),
                } => {
                    self.apply_one(BinKey::new(class, id), item.subtract, item.amount, image);
                }
                Bins::Explicit { class, id: None } if item.amount == Amount::All => {
                    // Every bin of the class, held whole or not at all.
                    self.held
                        .retain(|k, _| !(k.codestream == 0 && k.class == class));
                    if self.whole.len() >= 64 {
                        self.whole.remove(0);
                    }
                    self.whole.push((0, class, !item.subtract));
                }
                Bins::Explicit { class, id: None } => {
                    // A wildcard with an amount: that amount of every bin of the class.
                    let ids = image.bins_of(class);
                    take(ids.len())?;
                    for id in ids {
                        self.apply_one(BinKey::new(class, id), item.subtract, item.amount, image);
                    }
                }
                Bins::Implicit(ref i) => {
                    let ids = image.precincts(i);
                    take(ids.len())?;
                    for id in ids {
                        let bin = BinKey::new(stream::PRECINCT, id);
                        self.apply_one(bin, item.subtract, item.amount, image);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten precincts of 100 bytes a layer; tiles and headers 0 to 3.
    struct Fake;
    impl Resolver for Fake {
        fn bins_of(&self, class: u8) -> Vec<u64> {
            if class == stream::PRECINCT {
                (0..10).collect()
            } else {
                (0..4).collect()
            }
        }
        fn precincts(&self, i: &Implicit) -> Vec<u64> {
            (0..10).filter(|&p| i.position.contains(p)).collect()
        }
        fn layer_bytes(&self, _: u64, l: u16) -> u64 {
            u64::from(l) * 100
        }
    }

    #[test]
    fn model_fields() {
        let items = parse("Hm,H*,P12:L3,-P12:40,T4,[1],M0:99").unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(items[5].codestreams, vec![(1, Some(1))]);
        assert_eq!(format(&items), "Hm,H*,P12:L3,-P12:40,T4,[1],M0:99");
        assert_eq!(parse(&format(&items)).unwrap(), items);
        let mut m = CacheModel::new();
        m.apply(&items, &Fake, 1000).unwrap();
        assert_eq!(m.held(BinKey::new(stream::MAIN_HEADER, 0)), u64::MAX);
        assert_eq!(m.held(BinKey::new(stream::TILE_HEADER, 9)), u64::MAX);
        assert_eq!(m.held(BinKey::new(stream::PRECINCT, 12)), 40);
        assert_eq!(m.held(BinKey::new(stream::TILE, 4)), u64::MAX);
        // Codestream 1's item is not of codestream 0.
        assert_eq!(m.held(BinKey::new(stream::METADATA, 0)), 0);
        for bad in [
            "Q1", "P", "Px", "H1:Lx", "M1:L2", "[x]Hm", "[2-1]", "-[1]", "t1:20", "t1t2", "tx",
            "P1:", "[1;]",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn qualifiers_and_the_glued_form() {
        // C.8.1.2's example 5.
        let items = parse("[30-200],Hm,H*,M*,P0,[0-29],-Hm,-H*,-M*,-P*").unwrap();
        assert_eq!(items.len(), 8);
        assert_eq!(items[0].codestreams, vec![(30, Some(200))]);
        assert_eq!(items[4].codestreams, vec![(0, Some(29))]);
        assert!(items.iter().all(ModelItem::stateless_only));
        let open = parse("[0;5-],P1").unwrap();
        assert_eq!(open[0].codestreams, vec![(0, Some(0)), (5, None)]);
        assert!(open[0].applies_to(9) && !open[0].applies_to(3));
        assert_eq!(format(&open), "[0;5-],P1");
        // The older form: the qualifier glued to its element, a `-` before or after it.
        let glued = parse("[1]M0,-[2]P3,[0]-P4").unwrap();
        assert_eq!(glued[0].codestreams, vec![(1, Some(1))]);
        assert!(glued[1].subtract && glued[1].codestreams == vec![(2, Some(2))]);
        assert!(glued[2].subtract && glued[2].codestreams == vec![(0, Some(0))]);
        assert_eq!(format(&glued), "[1],M0,[2],-P3,[0],-P4");
        assert!(
            !parse("P3,H2:9,t0c1r2p3:L2")
                .unwrap()
                .iter()
                .any(ModelItem::stateless_only)
        );
    }

    #[test]
    fn wildcards_keep_their_amounts() {
        // C.8.1.2's example 4.
        let mut m = CacheModel::new();
        m.apply(&parse("P*,-P*:L3,M*:20").unwrap(), &Fake, 1000)
            .unwrap();
        assert_eq!(m.held(BinKey::new(stream::PRECINCT, 7)), 300);
        assert_eq!(m.held(BinKey::new(stream::METADATA, 2)), 20);
        assert!(m.apply(&parse("P*:5").unwrap(), &Fake, 9).is_err());
    }

    #[test]
    fn implicit_descriptors() {
        let items = parse("t0c2r3p4:L5,t10r0,t*r1:L4,t0-10:L2,p2-7").unwrap();
        let Bins::Implicit(i) = items[0].bins else {
            panic!()
        };
        assert_eq!(i.position, Index::One(4));
        assert_eq!(items[0].amount, Amount::Layers(5));
        let Bins::Implicit(i) = items[1].bins else {
            panic!()
        };
        assert_eq!(i.component, Index::Omitted);
        assert!(!items[1].stateless_only() && items[2].stateless_only());
        assert_eq!(parse(&format(&items)).unwrap(), items);
        let mut m = CacheModel::new();
        m.apply(&items[4..], &Fake, 1000).unwrap();
        assert_eq!(m.held(BinKey::new(stream::PRECINCT, 2)), u64::MAX);
        assert_eq!(m.held(BinKey::new(stream::PRECINCT, 8)), 0);
        // A range of positions is the rectangle between its corners.
        assert!(Index::Range(1, 6).contains_2d(5, 4));
        assert!(!Index::Range(1, 6).contains_2d(4, 4));
    }
}
