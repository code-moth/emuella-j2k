// SPDX-License-Identifier: Apache-2.0
//! Part 2's arbitrary decompositions (ITU-T T.801 Annex F): which sub-bands a tile-component's
//! levels split into, from the levels and their splits (COD/COC and DFS) and the sub-levels
//! (ADS), in the order packets and QCD list them.
//!
//! A level splits a resolution across and down (1), across alone (2) or down alone (3) (dR,
//! Table F.4); the sub-bands that are not the next resolution may split again the same ways
//! (dS, Table F.3), up to the level's most sub-levels (dθ). [`plan`] follows F.2.5's INIT_θ,
//! INIT_S_R and LEV_S, with two readings of its figures noted where they are made.

use crate::markers::Ads;
use crate::{Result, corrupt};

/// One split on the way from a resolution to a sub-band: across and down (1), across alone
/// (2) or down alone (3), and which half the sub-band lies in each way split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Step {
    pub split: u8,
    pub high_x: bool,
    pub high_y: bool,
}

impl Step {
    pub fn across(self) -> bool {
        self.split != 3
    }

    pub fn down(self) -> bool {
        self.split != 2
    }
}

/// A sub-band in a resolution's packets: its splits from the resolution's region (the level's
/// own first), and its primary orientation's kind for Tier-1's contexts (Table F.1): 0 LL, 1
/// HL or HX, 2 LH or XH, 3 HH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BandPlan {
    pub kind: u8,
    pub steps: Vec<Step>,
}

/// A sub-band split again within its level, for the transform: its splits from the
/// resolution's region, and its own split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InnerPlan {
    pub steps: Vec<Step>,
    pub split: u8,
}

/// A tile-component's decomposition, resolution 0 first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Each resolution's sub-bands in codestream order (resolution 0: the lowest band alone).
    pub bands: Vec<Vec<BandPlan>>,
    /// Each resolution's sub-bands split again, each after those inside it (deepest first).
    pub inner: Vec<Vec<InnerPlan>>,
    /// The split that makes each resolution from the one below (0 for resolution 0).
    pub res_split: Vec<u8>,
}

/// The sub-bands a split makes, in the order of Tables F.3 and F.4 (j from 0): across and
/// down LL, HL, LH, HH; across LX, HX; down XL, XH.
fn children(split: u8) -> &'static [(bool, bool)] {
    match split {
        1 => &[(false, false), (true, false), (false, true), (true, true)],
        2 => &[(false, false), (true, false)],
        _ => &[(false, false), (false, true)],
    }
}

enum Tree {
    Leaf,
    Split(u8, Vec<Tree>),
}

/// dS as LEV_S reads it, element by element; with no ADS structure, every sub-band splits
/// both ways to its level's most sub-levels (F.2.5, INIT_S_R).
struct Structure<'a> {
    values: &'a [u8],
    at: usize,
    every: bool,
}

impl Structure<'_> {
    fn next(&mut self) -> Result<u8> {
        if self.every {
            return Ok(1);
        }
        let v = self.values.get(self.at).copied().ok_or_else(|| {
            crate::Error::Corrupt("an ADS whose structure ends before its sub-bands do".into())
        })?;
        self.at += 1;
        Ok(v)
    }
}

/// LEV_S (Figure F.13) for a sub-band other than the next resolution, `depth` sub-levels
/// into a level of `most`: whole where the level is as deep as it goes, else split as dS's
/// next element says, its sub-bands taken from the last (Figure F.13 counts j down).
fn lev_s(depth: u8, most: u8, ds: &mut Structure<'_>) -> Result<Tree> {
    if depth == most {
        return Ok(Tree::Leaf);
    }
    let split = ds.next()?;
    if split == 0 {
        return Ok(Tree::Leaf);
    }
    let n = children(split).len();
    let mut kids: Vec<Tree> = Vec::with_capacity(n);
    for _ in 0..n {
        kids.push(Tree::Leaf);
    }
    for j in (0..n).rev() {
        kids[j] = lev_s(depth + 1, most, ds)?;
    }
    Ok(Tree::Split(split, kids))
}

/// The leaves under `tree` in codestream order (each split's sub-bands from j = 0, depth
/// first: O() of F.2.4 after its reversal), and the sub-bands split again, deepest first.
fn walk(
    tree: &Tree,
    steps: &mut Vec<Step>,
    kind: u8,
    bands: &mut Vec<BandPlan>,
    inner: &mut Vec<InnerPlan>,
) {
    match tree {
        Tree::Leaf => bands.push(BandPlan {
            kind,
            steps: steps.clone(),
        }),
        Tree::Split(split, kids) => {
            for (kid, &(hx, hy)) in kids.iter().zip(children(*split)) {
                steps.push(Step {
                    split: *split,
                    high_x: hx,
                    high_y: hy,
                });
                walk(kid, steps, kind, bands, inner);
                steps.pop();
            }
            inner.push(InnerPlan {
                steps: steps.clone(),
                split: *split,
            });
        }
    }
}

/// The decomposition of `levels` levels: `splits` each level's dR (the finest first; empty
/// for both ways at every level, the last standing for any past it) and `ads` the sub-levels.
///
/// Two readings of F.2.5's figures: Figure F.11 moves to the last dR or dS entries again
/// when its index reaches the array's last element (`i ≥ I − 1`), which would make the
/// worked example of Figure F.14 (dR = 1, 2, 3) split its third level as its second; the
/// engine moves back once the array is used up, as the example needs. And Figure F.11's
/// closing check that dS was read to its end cannot hold once its indices move back; the
/// engine refuses a dS with elements no level reads instead.
pub(crate) fn plan(levels: u8, splits: &[u8], ads: Option<&Ads>) -> Result<Plan> {
    let levels = usize::from(levels);
    let theta: Vec<u8> = match ads {
        Some(a) => (0..levels)
            .map(|l| a.theta.get(l).or(a.theta.last()).copied().unwrap_or(1))
            .collect(),
        None => vec![1; levels],
    };
    let mut ds = Structure {
        values: ads.map_or(&[][..], |a| &a.structure),
        at: 0,
        every: ads.is_none_or(|a| a.structure.is_empty()),
    };
    let mut wrapped = false;
    let mut ir = 0_usize;
    // Levels from the finest; each makes resolution `levels - lev`'s sub-bands.
    let mut per_level: Vec<(u8, Vec<BandPlan>, Vec<InnerPlan>)> = Vec::with_capacity(levels);
    for &most in &theta {
        let (last_r, last_s) = (ir, ds.at);
        let split = splits.get(ir).or(splits.last()).copied().unwrap_or(1);
        if !(1..=3).contains(&split) {
            return corrupt(format!("a level split of type {split}"));
        }
        ir += 1;
        let n = children(split).len();
        let mut kids: Vec<Tree> = Vec::with_capacity(n);
        for _ in 0..n {
            kids.push(Tree::Leaf);
        }
        for j in (1..n).rev() {
            kids[j] = lev_s(1, most, &mut ds)?;
        }
        let mut bands = Vec::new();
        let mut inner = Vec::new();
        let mut steps = Vec::new();
        for (kid, &(hx, hy)) in kids.iter().zip(children(split)).skip(1) {
            steps.push(Step {
                split,
                high_x: hx,
                high_y: hy,
            });
            walk(
                kid,
                &mut steps,
                u8::from(hx) | u8::from(hy) << 1,
                &mut bands,
                &mut inner,
            );
            steps.pop();
        }
        per_level.push((split, bands, inner));
        if ir >= splits.len() {
            ir = last_r;
        }
        if !ds.every && ds.at >= ds.values.len() {
            if ds.at > last_s {
                wrapped = true;
            }
            ds.at = last_s;
        }
    }
    if !ds.every && !wrapped && ds.at < ds.values.len() {
        return corrupt(format!(
            "an ADS with {} structure elements no sub-band reads",
            ds.values.len() - ds.at
        ));
    }
    let mut out = Plan {
        bands: vec![vec![BandPlan {
            kind: 0,
            steps: Vec::new(),
        }]],
        inner: vec![Vec::new()],
        res_split: vec![0],
    };
    for (split, bands, inner) in per_level.into_iter().rev() {
        out.bands.push(bands);
        out.inner.push(inner);
        out.res_split.push(split);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(b: &BandPlan) -> String {
        b.steps
            .iter()
            .map(|s| match (s.split, s.high_x, s.high_y) {
                (1, false, false) => "LL",
                (1, true, false) => "HL",
                (1, false, true) => "LH",
                (1, true, true) => "HH",
                (2, false, _) => "LX",
                (2, true, _) => "HX",
                (_, _, false) => "XL",
                _ => "XH",
            })
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Figure F.14 and Table F.5: NL = 3, dθ = 3, 1; dR = 1, 2, 3; dS = 3, 2, 0, 3, 0, 0, 2,
    /// 0, 3 (Table F.5's sub-bands, its HL:LX split down and its XH:LX and XH:HX).
    #[test]
    fn the_worked_example() {
        let ads = Ads {
            index: 1,
            theta: vec![3, 1],
            structure: vec![3, 2, 0, 3, 0, 0, 2, 0, 3],
        };
        let p = plan(3, &[1, 2, 3], Some(&ads)).unwrap();
        let names: Vec<Vec<String>> = p
            .bands
            .iter()
            .map(|r| r.iter().map(name).collect())
            .collect();
        assert_eq!(names[0], vec![""]);
        // Resolution 1: level 3, down alone.
        assert_eq!(names[1], vec!["XH"]);
        // Resolution 2: level 2, across alone.
        assert_eq!(names[2], vec!["HX"]);
        // Resolution 3: level 1, three sub-levels.
        assert_eq!(
            names[3],
            vec![
                "HL:LX:XL", "HL:LX:XH", "HL:HX", "LH:XL", "LH:XH", "HH:XL", "HH:XH:LX", "HH:XH:HX",
            ]
        );
        assert_eq!(p.res_split, vec![0, 3, 2, 1]);
        // Kinds by primary orientation.
        let kinds: Vec<u8> = p.bands[3].iter().map(|b| b.kind).collect();
        assert_eq!(kinds, vec![1, 1, 1, 2, 2, 3, 3, 3]);
        // The sub-bands split again, each after those inside it.
        let inner: Vec<String> = p.inner[3]
            .iter()
            .map(|n| {
                name(&BandPlan {
                    kind: 0,
                    steps: n.steps.clone(),
                })
            })
            .collect();
        assert_eq!(inner, vec!["HL:LX", "HL", "LH", "HH:XH", "HH"]);
    }

    /// Figure O.15 and Table O.1 of T.801 (06/2021), the FBI fingerprint decomposition:
    /// NL = 5, dR empty (both ways at every level), dθ = 2, 3, 2, 1 (the fifth level reusing
    /// the last), dS = 1, 1, 1, 0, 1 × 13. Its a2HH stays whole while a2HL and a2LH split to
    /// depth 3, which only reading dS from HH first gives. Every dS element is read, yet
    /// Figure F.11's closing check (iS = IS after the last level) would fail here, since iS
    /// moves back after the third level: the engine's replacement check accepts it.
    #[test]
    fn the_fbi_decomposition() {
        let ads = Ads {
            index: 1,
            theta: vec![2, 3, 2, 1],
            structure: vec![1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        };
        let p = plan(5, &[], Some(&ads)).unwrap();
        let names: Vec<Vec<String>> = p
            .bands
            .iter()
            .map(|r| r.iter().map(name).collect())
            .collect();
        let two = |a: &str| -> Vec<String> {
            ["LL", "HL", "LH", "HH"]
                .iter()
                .map(|b| format!("{a}:{b}"))
                .collect()
        };
        let three = |a: &str| -> Vec<String> {
            ["LL", "HL", "LH", "HH"]
                .iter()
                .flat_map(|b| two(&format!("{a}:{b}")))
                .collect()
        };
        // Resolutions 1 and 2 (levels 5 and 4): a5HL..a5HH and a4HL..a4HH, whole.
        assert_eq!(names[1], vec!["HL", "LH", "HH"]);
        assert_eq!(names[2], vec!["HL", "LH", "HH"]);
        // Resolution 3 (level 3): a3HL:LL .. a3HH:HH (Table O.1's a8 to a19).
        let level3: Vec<String> = ["HL", "LH", "HH"].iter().flat_map(|b| two(b)).collect();
        assert_eq!(names[3], level3);
        // Resolution 4 (level 2): a2HL:LL:LL .. a2LH:HH:HH (a20 to a51), then a2HH whole.
        let mut level2 = three("HL");
        level2.extend(three("LH"));
        level2.push("HH".into());
        assert_eq!(names[4], level2);
        // Resolution 5 (level 1): a1HL:LL .. a1HH:HH.
        assert_eq!(names[5], level3);
    }

    /// Figure O.31, the SPACL decomposition: NL = 4, dθ = 2, 1 (levels 2 to 4 reusing the
    /// last), no dR and no dS (IR = IS = 0: every sub-band split both ways to the most
    /// sub-levels).
    #[test]
    fn the_spacl_decomposition() {
        let ads = Ads {
            index: 1,
            theta: vec![2, 1],
            structure: Vec::new(),
        };
        let p = plan(4, &[], Some(&ads)).unwrap();
        for r in 1..=3 {
            let names: Vec<String> = p.bands[r].iter().map(name).collect();
            assert_eq!(names, vec!["HL", "LH", "HH"]);
        }
        assert_eq!(p.bands[4].len(), 12);
        assert_eq!(name(&p.bands[4][0]), "HL:LL");
        assert_eq!(name(&p.bands[4][11]), "HH:HH");
    }

    /// No ADS: Part 1's three sub-bands a level, or DFS's one.
    #[test]
    fn without_sub_levels() {
        let p = plan(2, &[], None).unwrap();
        assert_eq!(p.bands[1].len(), 3);
        assert_eq!(p.bands[2].len(), 3);
        assert!(p.inner.iter().all(Vec::is_empty));
        let p = plan(2, &[2, 3], None).unwrap();
        assert_eq!(p.bands[1].len(), 1);
        assert_eq!(name(&p.bands[1][0]), "XH");
        assert_eq!(name(&p.bands[2][0]), "HX");
    }

    /// dθ of 2 with no structure: every sub-band of the level split both ways once more.
    #[test]
    fn full_sub_levels_by_default() {
        let ads = Ads {
            index: 1,
            theta: vec![2],
            structure: Vec::new(),
        };
        let p = plan(1, &[1], Some(&ads)).unwrap();
        assert_eq!(p.bands[1].len(), 12);
        assert_eq!(p.inner[1].len(), 3);
    }

    /// dS read again for later levels once used up; a dS too short, or longer than any level
    /// reads, refused.
    #[test]
    fn structure_repeats_and_must_fit() {
        let ads = Ads {
            index: 1,
            theta: vec![2],
            structure: vec![0, 0, 1],
        };
        let p = plan(2, &[1, 1], Some(&ads)).unwrap();
        // Each level: HH and LH whole, HL split (read from HH down).
        for r in 1..=2 {
            let names: Vec<String> = p.bands[r].iter().map(name).collect();
            assert_eq!(names, vec!["HL:LL", "HL:HL", "HL:LH", "HL:HH", "LH", "HH"]);
        }
        let short = Ads {
            structure: vec![0, 1],
            ..ads.clone()
        };
        assert!(plan(1, &[1], Some(&short)).is_err());
        let long = Ads {
            structure: vec![0, 0, 0, 0],
            ..ads
        };
        assert!(plan(1, &[1], Some(&long)).is_err());
    }
}
