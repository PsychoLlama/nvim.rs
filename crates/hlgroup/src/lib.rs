//! Highlight groups: the named sets of colours and attributes that text is
//! drawn with.
//!
//! [`Groups`] is the table, by id and by name, with the links between groups.
//! A [`Group`] holds what `:highlight` or `nvim_set_hl()` gave it and where
//! that came from; [`command`] reads `:highlight` itself and stores what it
//! says. [`builtin`] names the groups the editor's own screen is drawn with,
//! and [`defaults`] says what they look like before a colour scheme does.
//!
//! What the editor keeps: the attribute table a group's settings are numbered
//! in, namespaces (which put their own definitions in front of a group's),
//! and the messages.

#![forbid(unsafe_code)]

pub mod builtin;
pub mod command;
pub mod defaults;
mod error;
mod group;
mod table;

pub use error::{KeyError, LinkError, NameError};
pub use group::{Given, Group, GuiColor, Origin};
pub use table::{Checked, Groups};

/// The most groups there can be.
pub const MAX_HL_ID: i32 = 20000;

/// The longest group name, in bytes.
pub const MAX_SYN_NAME: usize = 200;
