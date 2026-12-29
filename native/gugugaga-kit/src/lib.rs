//! The parts GuguGaga's native interface is made of. Everything unsafe about AppKit stays in
//! here, and nothing in here knows of projects, agents or chats.
//!
//! A page is described with [`element`]s; a [`tree::Tree`] turns descriptions into views and keeps
//! them in step. Long lists make views only for the rows in sight ([`list`]). What is too heavy to
//! describe anew each time is a [`native::Native`] view its owner keeps, such as a [`terminal`].

pub mod art;
pub mod boxes;
pub mod chrome;
pub mod clipboard;
pub mod code;
pub mod drive;
pub mod editor;
pub mod element;
pub mod glyphs;
pub mod grammar;
pub mod guard;
pub mod ink;
pub mod keys;
pub mod knob;
pub mod lines;
pub mod list;
pub mod markdown;
pub mod memory;
pub mod menu;
pub mod native;
pub mod pdf;
pub mod pencil;
pub mod picture;
pub mod prose;
pub mod rich;
pub mod scroller;
pub mod terminal;
pub mod text;
pub mod theme;
pub mod thumb;
pub mod tree;
pub mod typing;
pub mod views;
pub mod zoom;
