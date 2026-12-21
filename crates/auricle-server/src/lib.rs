//! Auricle daemon: session engine + SQLite persistence + axum REST/WS API.
//!
//! The engine wires the existing crates (capture → pipeline → stt →
//! assembler) exactly like `auricle record`, but driven by the REST
//! lifecycle instead of Ctrl+C. The assembler's broadcast feeds both the
//! WebSocket fan-out and the persistence path (finals only; partials are
//! never persisted).

mod api;
mod ask;
mod assemble;
mod chatgpt;
mod diagnostics;
mod egress;
mod engine;
mod events;
mod export;
mod gpu;
mod lifecycle;
mod mcp;
mod polish;
mod redact;
mod retention;
mod ring;
mod soundcheck;
mod store;
mod title;
mod ws;

pub use api::{build_router, build_router_with_reader, serve, serve_engine};
pub use engine::{
    AudioSource, Dictated, DictationError, DictationParams, DictationStarted, Engine,
    EngineOptions, RetranscribeError, RetranscribeParams, RetranscribeStarted, RetranscribeStatus,
    StartParams, Sweep,
};
pub use events::WsEvent;
pub use export::render_markdown_full;
pub use store::{AskRow, SegmentRow, SessionPage, SessionRow, Store, SummaryRow};

use std::path::PathBuf;

use auricle_core::{Error, Result};

/// Root data directory: `%LOCALAPPDATA%\auricle` (DB, models/, sessions/).
pub fn default_data_root() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| Error::Config("LOCALAPPDATA is not set".to_string()))?;
    Ok(PathBuf::from(base).join("auricle"))
}
