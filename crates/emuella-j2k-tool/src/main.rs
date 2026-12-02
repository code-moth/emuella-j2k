// SPDX-License-Identifier: Apache-2.0
//! `emuella-j2k`: inspect, decode and encode JPEG 2000 and HTJ2K codestreams and files, and pack
//! and unpack Motion JPEG 2000 and JPX files, through the emuella-j2k engine.

mod args;
mod decode;
mod encode;
mod images;
mod info;
mod jpip;
mod pack;
mod source;

use std::path::Path;
use std::process::ExitCode;

use emuella_j2k_engine as engine;

/// Why a command failed: how it was asked, or what happened.
#[derive(Debug)]
pub enum Error {
    Usage(String),
    Failed(String),
}

pub type Res<T> = Result<T, Error>;

impl From<engine::Error> for Error {
    fn from(e: engine::Error) -> Self {
        Error::Failed(e.to_string())
    }
}

pub fn fail<T>(message: impl Into<String>) -> Res<T> {
    Err(Error::Failed(message.into()))
}

pub fn usage<T>(message: impl Into<String>) -> Res<T> {
    Err(Error::Usage(message.into()))
}

pub fn read_file(path: &Path) -> Res<Vec<u8>> {
    std::fs::read(path).map_err(|e| Error::Failed(format!("reading {}: {e}", path.display())))
}

pub fn write_file(path: &Path, bytes: &[u8]) -> Res<()> {
    std::fs::write(path, bytes)
        .map_err(|e| Error::Failed(format!("writing {}: {e}", path.display())))
}

pub fn create_dir(path: &Path) -> Res<()> {
    std::fs::create_dir_all(path)
        .map_err(|e| Error::Failed(format!("creating {}: {e}", path.display())))
}

const HELP: &str = "\
emuella-j2k: JPEG 2000 and HTJ2K from the command line

Usage: emuella-j2k <command> [options]

Commands:
  info     Describe a codestream or a JP2, JPH, JPX or MJ2 file
  decode   Decode to PNM (PGM, PPM, PAM), PNG, PGX or raw samples
  encode   Encode PNM, PNG or PGX images as J2K, JP2, JPH or JPX
  mj2      Pack frames into a Motion JPEG 2000 file, or unpack one
  jpx      Pack codestreams into a JPX file, or list, describe or extract them
  serve    Serve files over JPIP (ITU-T T.808)
  fetch    Ask a JPIP server for a window and write the file it rebuilds
  help     Show this text, or a command's: emuella-j2k help <command>

Each command takes --help. Decoding and encoding use every core unless --threads says
otherwise.
";

fn main() -> ExitCode {
    let mut items: Vec<String> = std::env::args().skip(1).collect();
    if items.is_empty() {
        eprint!("{HELP}");
        return ExitCode::from(2);
    }
    let command = items.remove(0);
    let result = match command.as_str() {
        "info" => info::run(items),
        "decode" => decode::run(items),
        "encode" => encode::run(items),
        "mj2" => pack::run_mj2(items),
        "jpx" => pack::run_jpx(items),
        "serve" => jpip::serve(items),
        "fetch" => jpip::fetch(items),
        "help" | "--help" | "-h" => help(items.first().map(String::as_str)),
        "--version" | "-V" | "version" => {
            println!("emuella-j2k {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(Error::Usage(format!("no command `{other}`"))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Usage(m)) => {
            eprintln!("emuella-j2k {command}: {m}");
            eprintln!("Try `emuella-j2k {command} --help`.");
            ExitCode::from(2)
        }
        Err(Error::Failed(m)) => {
            eprintln!("emuella-j2k {command}: {m}");
            ExitCode::from(1)
        }
    }
}

fn help(command: Option<&str>) -> Res<()> {
    print!(
        "{}",
        match command {
            None => HELP,
            Some("info") => info::HELP,
            Some("decode") => decode::HELP,
            Some("encode") => encode::HELP,
            Some("mj2") => pack::MJ2_HELP,
            Some("jpx") => pack::JPX_HELP,
            Some("serve") => jpip::SERVE_HELP,
            Some("fetch") => jpip::FETCH_HELP,
            Some(other) => return usage(format!("no command `{other}`")),
        }
    );
    Ok(())
}
