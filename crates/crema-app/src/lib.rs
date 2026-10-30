//! Crema's GUI: an Elm-style `App` (state, `Message`, `update`) and the iced `Shell` that runs
//! its effects.

mod app;
mod disk;
mod grid;
mod keymap;
mod library;
mod script;
mod selection;
mod shell;
mod style;
#[cfg(test)]
mod testing;
mod view;
mod writer;

pub use script::{Script, parse as parse_script};
pub use shell::{Options, Shell};
