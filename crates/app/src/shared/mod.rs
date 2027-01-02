//! UI pieces and state shared by several features, with no feature logic of their own.

pub mod assets;
pub mod backdrop;
pub mod banner;
pub mod button;
pub mod command_key;
pub mod data_dir;
#[cfg(test)]
mod design_tokens;
pub mod diagnostics;
pub mod dictation;
pub mod floating;
pub mod gentle_state;
pub mod http;
pub mod keymap;
pub mod kisses;
pub mod language;
pub mod overlay;
pub mod pane;
pub mod panel_borders;
pub mod qr;
pub mod rose;
pub mod surge;
pub mod themes;
pub mod ui;
pub mod vim_keys;
