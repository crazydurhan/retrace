//! GPUI desktop UI library for Retrace.
//!
//! View-model state ([`state`]), design tokens ([`theme`]), and the background IPC worker
//! ([`ipc_client`]) are intentionally decoupled from GPUI rendering so headless tests run
//! without requiring a display server or GPU.

pub mod ipc_client;
pub mod state;
pub mod theme;
