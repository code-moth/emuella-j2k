// SPDX-License-Identifier: Apache-2.0
//! A small command-line parser: `--flag value`, `--flag=value`, `-o value`, boolean flags,
//! positional arguments, and `--` before arguments that start with a dash.

use std::path::PathBuf;
use std::str::FromStr;

use crate::{Error, Res};

/// One argument: a flag (with its dashes) or a positional value.
pub enum Arg {
    Flag(String),
    Positional(String),
}

pub struct Args {
    items: std::vec::IntoIter<String>,
    /// The value given with `=` to the flag last returned.
    inline: Option<String>,
    positional_only: bool,
}

impl Args {
    pub fn new(items: Vec<String>) -> Self {
        Self {
            items: items.into_iter(),
            inline: None,
            positional_only: false,
        }
    }

    pub fn next_arg(&mut self) -> Res<Option<Arg>> {
        if let Some(value) = self.inline.take() {
            return Err(Error::Usage(format!("unexpected value `{value}`")));
        }
        let Some(item) = self.items.next() else {
            return Ok(None);
        };
        if self.positional_only {
            return Ok(Some(Arg::Positional(item)));
        }
        if item == "--" {
            self.positional_only = true;
            return self.next_arg();
        }
        if let Some(body) = item.strip_prefix("--") {
            if let Some((name, value)) = body.split_once('=') {
                self.inline = Some(value.to_string());
                return Ok(Some(Arg::Flag(format!("--{name}"))));
            }
            return Ok(Some(Arg::Flag(item)));
        }
        if item.len() > 1 && item.starts_with('-') {
            return Ok(Some(Arg::Flag(item)));
        }
        Ok(Some(Arg::Positional(item)))
    }

    /// The value of `flag`: what followed `=`, or the next argument.
    pub fn value(&mut self, flag: &str) -> Res<String> {
        if let Some(value) = self.inline.take() {
            return Ok(value);
        }
        self.items
            .next()
            .ok_or_else(|| Error::Usage(format!("{flag} needs a value")))
    }

    pub fn path(&mut self, flag: &str) -> Res<PathBuf> {
        self.value(flag).map(PathBuf::from)
    }

    pub fn parse<T: FromStr>(&mut self, flag: &str) -> Res<T> {
        let value = self.value(flag)?;
        parse(flag, &value)
    }
}

pub fn parse<T: FromStr>(flag: &str, value: &str) -> Res<T> {
    value
        .trim()
        .parse()
        .map_err(|_| Error::Usage(format!("{flag}: cannot read `{value}`")))
}

/// Comma-separated values.
pub fn list<T: FromStr>(flag: &str, value: &str) -> Res<Vec<T>> {
    value.split(',').map(|v| parse(flag, v)).collect()
}

/// `W`x`H` (or `W,H`).
pub fn pair(flag: &str, value: &str) -> Res<(u32, u32)> {
    let (a, b) = value
        .split_once(['x', 'X', ','])
        .ok_or_else(|| Error::Usage(format!("{flag}: expected WxH, not `{value}`")))?;
    Ok((parse(flag, a)?, parse(flag, b)?))
}

/// `x0,y0,x1,y1`.
pub fn rect(flag: &str, value: &str) -> Res<(u32, u32, u32, u32)> {
    let v: Vec<u32> = list(flag, value)?;
    match v[..] {
        [x0, y0, x1, y1] if x0 < x1 && y0 < y1 => Ok((x0, y0, x1, y1)),
        _ => Err(Error::Usage(format!(
            "{flag}: expected x0,y0,x1,y1 with x0 < x1 and y0 < y1, not `{value}`"
        ))),
    }
}

/// A positive rate or PSNR, or `inf`/`lossless` for every pass.
pub fn target(flag: &str, value: &str) -> Res<f64> {
    match value.trim() {
        "inf" | "lossless" => Ok(f64::INFINITY),
        v => {
            let x: f64 = parse(flag, v)?;
            if x > 0.0 && x.is_finite() {
                Ok(x)
            } else {
                Err(Error::Usage(format!("{flag}: `{value}` is not positive")))
            }
        }
    }
}

/// The threads to use: the number given, or every core.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}
