// SPDX-License-Identifier: Apache-2.0
//! JPIP, the JPEG 2000 Interactive Protocol (ITU-T T.808 | ISO/IEC 15444-9), for emuella-j2k:
//! a server that answers requests for a window of an image (a region at a resolution, some
//! components, some quality layers) with the data-bins that window needs, and a client that
//! keeps the data-bins it receives and rebuilds from them a codestream the engine decodes.
//!
//! - [`stream`]: JPP-stream and JPT-stream messages and their VBAS headers (Annex A).
//! - [`request`]: the request fields read and written (Annex C).
//! - [`model`]: the cache model and the `model` field (Annex B, C.9).
//! - [`view`]: the window of interest, and the precincts its samples depend on.
//! - [`target`]: a served image cut into data-bins.
//! - [`server`]: sessions, responses (Annex D) and an HTTP server on `std::net` (Annex F).
//! - [`client`]: the client's data-bin cache, its requests, and the rebuilt codestream.
//!
//! Checked against the text of Rec. ITU-T T.808 (12/2022) | ISO/IEC 15444-9:2023; the crate's
//! README has conformance notes clause by clause, what is not implemented, and how the
//! data-bins describe a transcoded codestream (see [`target`]).

#![forbid(unsafe_code)]

pub mod boxes;
pub mod client;
mod http;
pub mod model;
pub mod request;
pub mod server;
pub mod stream;
pub mod target;
pub mod view;

pub use client::{Cache, Client, Limits, Response};
pub use request::{Request, Round, StreamType};
pub use server::{Config, Reply, Server, ServerHandle};
pub use view::View;

/// What went wrong.
#[derive(Debug)]
pub enum Error {
    /// A request the server cannot serve as asked (HTTP 400).
    Request(String),
    /// Something T.808 allows that this crate does not do (HTTP 501).
    Unsupported(String),
    /// No image return type asked for can be served (HTTP 415, D.1.3.6).
    MediaType(String),
    /// A channel the server does not have (HTTP 503, D.1.3.8).
    Channel(String),
    /// A target the server does not have (HTTP 404).
    NotFound(String),
    /// A size past a limit.
    Limit(String),
    /// A stream or response that breaks the protocol.
    Protocol(String),
    /// What the cache holds is not yet enough.
    Incomplete(String),
    /// A server's answer other than success.
    Http(u16, String),
    /// The engine's error.
    Engine(emuella_j2k_engine::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(m) => write!(f, "bad request: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
            Self::MediaType(m) => write!(f, "unsupported media type: {m}"),
            Self::Channel(m) => write!(f, "no such channel: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Limit(m) => write!(f, "past a limit: {m}"),
            Self::Protocol(m) => write!(f, "protocol: {m}"),
            Self::Incomplete(m) => write!(f, "incomplete: {m}"),
            Self::Http(s, m) => write!(f, "HTTP {s}: {m}"),
            Self::Engine(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
