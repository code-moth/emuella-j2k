// SPDX-License-Identifier: Apache-2.0
//! Code-blocks: each decoded by `emuella-j2k-tier1` or `emuella-j2k-ht` into its coefficients,
//! as twice their magnitude with the half step of the last bit-plane decoded (OpenJPEG's
//! representation), with a region of interest's scaling undone.

use emuella_j2k_tier1 as tier1;

use crate::tile::{Band, BandQuant, Block};
use crate::{Error, Result, Stop, unsupported};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(crate) struct BlockInput<'a> {
    pub block: &'a Block,
    pub band: &'a Band,
    /// The quantization of its band, or of its precinct where QPD or QPC gives one.
    pub q: BandQuant,
    pub cb_style: u16,
    pub ht: bool,
    pub roi: u8,
}

struct Scratch {
    t1: crate::t1::Scratch,
}

impl Scratch {
    fn new() -> Self {
        Self {
            t1: crate::t1::Scratch::new(),
        }
    }
}

/// Every job's coefficients, in order, on up to `threads` threads, each taking the next job
/// left as it finishes one. A job that fails stops the taking of more; the error given is the
/// first job's to fail in order, as on one thread.
pub(crate) fn decode_all(
    jobs: &[(BlockInput<'_>, usize, usize)],
    threads: usize,
    stop: &Stop<'_>,
) -> Result<Vec<Vec<i32>>> {
    if threads <= 1 || jobs.len() < 2 * threads {
        let mut scratch = Scratch::new();
        return jobs
            .iter()
            .map(|(job, _, _)| {
                stop.check()?;
                decode_one(job, &mut scratch)
            })
            .collect();
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let run = || {
        let mut scratch = Scratch::new();
        let mut done = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let k = next.fetch_add(1, Ordering::Relaxed);
            let Some((job, _, _)) = jobs.get(k) else {
                break;
            };
            let got = stop.check().and_then(|()| decode_one(job, &mut scratch));
            if got.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            done.push((k, got));
        }
        done
    };
    let mut slots: Vec<Option<Result<Vec<i32>>>> = Vec::new();
    slots.resize_with(jobs.len(), || None);
    std::thread::scope(|s| -> Result<()> {
        let handles: Vec<_> = (0..threads).map(|_| s.spawn(run)).collect();
        for h in handles {
            let done = h
                .join()
                .map_err(|_| Error::Corrupt("a decoding thread panicked".into()))?;
            for (k, got) in done {
                slots[k] = Some(got);
            }
        }
        Ok(())
    })?;
    // Jobs are taken in order, so every job before one that failed was decoded.
    slots
        .into_iter()
        .map_while(|slot| slot)
        .collect::<Result<Vec<_>>>()
}

fn decode_one(job: &BlockInput<'_>, scratch: &mut Scratch) -> Result<Vec<i32>> {
    let block = job.block;
    let (w, h) = (block.x1 - block.x0, block.y1 - block.y0);
    let n = (w * h) as usize;
    let mut out = Vec::new();
    let available = u32::from(job.q.mb) + u32::from(job.roi);
    if available > 30 {
        return unsupported(format!(
            "{available} bit-planes in a code-block, more than 30"
        ));
    }
    if job.ht {
        // The HT decoder delivers every sample of a block it decodes, the rest are zeros.
        out.reserve_exact(n);
        decode_ht(job, available as u8, &mut out)?;
        out.resize(n, 0);
    } else {
        // The Part 1 decoder delivers every sample, so the block is not zeroed first.
        out.reserve_exact(n);
        decode_part1(job, available as u8, scratch, &mut out)?;
        out.resize(n, 0);
    }
    // Max-shift region of interest (Annex H): coefficients past the shift are the region's.
    if job.roi > 0 {
        if job.roi >= 31 {
            out.fill(0);
        } else {
            let threshold = 1_u32 << job.roi;
            for v in &mut out {
                let mag = v.unsigned_abs();
                if mag >= threshold {
                    let m = (mag >> job.roi) as i32;
                    *v = if *v < 0 { -m } else { m };
                }
            }
        }
    }
    Ok(out)
}

fn decode_part1(
    job: &BlockInput<'_>,
    available: u8,
    scratch: &mut Scratch,
    out: &mut Vec<i32>,
) -> Result<()> {
    let block = job.block;
    let passes: u32 = block.kept.iter().map(|g| u32::from(g.passes)).sum();
    if passes == 0 || block.zero_planes >= available {
        return Ok(());
    }
    let most = 3 * u32::from(available - block.zero_planes) - 2;
    let segments: Vec<tier1::CodeBlockSegment> = block
        .kept
        .iter()
        .filter(|g| g.passes > 0)
        .map(|g| tier1::CodeBlockSegment {
            byte_len: g.len,
            coding_passes: g.passes,
        })
        .collect();
    let (segments, passes) = if passes > most {
        // More passes than bit-planes: decode those the bit-planes hold.
        let mut kept = Vec::new();
        let mut left = most;
        for g in segments {
            if left == 0 {
                break;
            }
            let take = u32::from(g.coding_passes).min(left);
            kept.push(tier1::CodeBlockSegment {
                byte_len: g.byte_len,
                coding_passes: take as u16,
            });
            left -= take;
        }
        (kept, most)
    } else {
        (segments, passes)
    };
    let segments: Vec<(usize, u16)> = segments
        .iter()
        .map(|g| (g.byte_len, g.coding_passes))
        .collect();
    let _ = passes;
    crate::t1::decode(
        &block.data,
        &segments,
        u32::from(available - block.zero_planes) - 1,
        (block.x1 - block.x0) as usize,
        (block.y1 - block.y0) as usize,
        job.cb_style,
        job.band.kind,
        out,
        &mut scratch.t1,
    )
}

fn decode_ht(job: &BlockInput<'_>, available: u8, out: &mut Vec<i32>) -> Result<()> {
    let block = job.block;
    let Some(set) = &block.ht else { return Ok(()) };
    let missing = u32::from(block.zero_planes) + u32::from(set.index);
    if missing >= u32::from(available) {
        return Ok(());
    }
    let passes = if set.refinement == 0 {
        1
    } else {
        set.passes.clamp(1, 3)
    };
    let len = set.cleanup + if passes > 1 { set.refinement } else { 0 };
    crate::ht::decode(
        &block.data[..len],
        set.cleanup,
        passes,
        u32::from(available) - 1 - missing,
        (block.x1 - block.x0) as usize,
        (block.y1 - block.y0) as usize,
        job.cb_style & 0x08 != 0,
        out,
    )
}
