//! GPUI desktop UI library for Retrace.
//!
//! View-model state ([`state`]), settings editor state ([`settings`]), clip player & trimmer
//! state ([`player`]), design tokens ([`theme`]), and the background IPC worker ([`ipc_client`])
//! are intentionally decoupled from GPUI rendering so headless tests run without requiring a
//! display server or GPU.

pub mod drag;
pub mod drive;
pub mod encoder_speed;
pub mod installation;
pub mod ipc_client;
pub mod layout;
pub mod library;
pub mod player;
pub mod settings;
pub mod state;
pub mod theme;
pub mod trouble;
pub mod updates;
pub mod window_state;
