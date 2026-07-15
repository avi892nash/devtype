//! The DevType playground: a tiny, dependency-light local web server that runs
//! the real compiler frontend over posted source and returns diagnostics and
//! derived interfaces as JSON, plus an embedded offline UI.
//!
//! The crate is deliberately framework-free: HTTP is hand-rolled over
//! `std::net::TcpListener` (thread-per-connection), and the only non-workspace
//! machinery is `serde_json` for the request/response bodies. The compiler API
//! is a pure function, so concurrent requests are safe without locking.

#![forbid(unsafe_code)]

pub mod compile;
pub mod examples;
pub mod server;
