#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Pure-Rust synchronous stdio Model Context Protocol (MCP) server for NoteF vaults.
//!
//! Exposes a local NoteF Markdown vault over line-delimited JSON-RPC 2.0 on `stdin`/`stdout`
//! with zero async runtime, strict vault-root sandboxing, incremental metadata reconciliation
//! via `notef-core`, atomic note writes, and optional `--read-only` enforcement.

pub mod protocol;
pub mod server;
pub mod tools;
