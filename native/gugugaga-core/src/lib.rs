//! Pure-Rust, UI-independent core domain, protocol, and algorithm modules for GuguGaga.
//!
//! Zero AppKit / Objective-C / windowing dependencies and `#![forbid(unsafe_code)]`, so incremental
//! UI edits in `gugugaga-app` never recompile these modules.

#![forbid(unsafe_code)]

pub mod document;
pub mod lsp_codec;
pub mod pricing;
pub mod symbols;
pub mod util;
pub mod wire;
