//! Crema's GUI: an Elm-style `App` (state, `Message`, `update`) and the iced `Shell` that runs
//! its effects.

mod app;
mod canvas;
mod compare;
mod crop;
mod culler;
mod disk;
mod export;
mod grid;
mod identities;
mod journaler;
mod keymap;
mod latest_writer;
mod library;
mod mailbox;
mod mask;
mod panel;
mod recognizer;
mod relocator;
mod script;
mod selection;
mod shelf;
mod shell;
mod spot;
mod style;
#[cfg(test)]
mod testing;
mod view;
mod viewer;
mod widget;
mod workers;
mod writer;

pub use script::{Script, parse as parse_script};
pub use shell::{Options, Shell};
