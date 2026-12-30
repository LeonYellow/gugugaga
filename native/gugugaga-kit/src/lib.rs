//! The parts GuguGaga's native interface is made of. Everything unsafe about AppKit stays in
//! here, and nothing in here knows of projects, agents or chats.
//!
//! A page is described with [`element`]s; a [`tree::Tree`] turns descriptions into views and keeps
//! them in step. Long lists make views only for the rows in sight ([`list`]). What is too heavy to
//! describe anew each time is a [`native::Native`] view its owner keeps, such as a [`terminal`].

#[cfg(target_os = "macos")]
pub mod art;
#[cfg(target_os = "macos")]
pub mod boxes;
#[cfg_attr(target_os = "windows", path = "win/chrome.rs")]
pub mod chrome;
#[cfg_attr(target_os = "windows", path = "win/clipboard.rs")]
pub mod clipboard;
pub mod code;
#[cfg_attr(target_os = "windows", path = "win/drive.rs")]
pub mod drive;
pub mod editor;
pub mod element;
#[cfg_attr(target_os = "windows", path = "win/glyphs.rs")]
pub mod glyphs;
pub mod grammar;
pub mod guard;
pub mod ink;
pub mod keys;
pub mod knob;
pub mod lines;
pub mod list;
pub mod markdown;
#[cfg_attr(target_os = "windows", path = "win/memory.rs")]
pub mod memory;
pub mod menu;
pub mod native;
#[cfg_attr(target_os = "windows", path = "win/pdf.rs")]
pub mod pdf;
#[cfg_attr(target_os = "windows", path = "win/pencil.rs")]
pub mod pencil;
#[cfg(target_os = "macos")]
pub mod picture;
pub mod platform;
pub mod prose;
#[cfg(target_os = "macos")]
pub mod rich;
#[cfg(target_os = "macos")]
pub mod scroller;
pub mod terminal;
#[cfg(target_os = "macos")]
pub mod text;
pub mod theme;
#[cfg_attr(target_os = "windows", path = "win/thumb.rs")]
pub mod thumb;
#[cfg_attr(target_os = "windows", path = "win/tree.rs")]
pub mod tree;
pub mod typing;
#[cfg_attr(target_os = "windows", path = "win/views.rs")]
pub mod views;
#[cfg(target_os = "windows")]
pub mod win;
pub mod zoom;
