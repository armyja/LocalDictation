//! LocalDictation Windows P2 client library targets.
//!
//! `mouse_hook` is the WH_MOUSE_LL side-button hook; `model_path` is the pure
//! X-ASR model-directory path resolution; `tray_menu` is the pure tray-menu
//! specification (items + ID→command mapping) consumed by the Windows binary;
//! the binary entry point and the audio/input modules are owned by the P2
//! integration worker.

pub mod cli;
pub mod control;
#[cfg(windows)]
pub mod control_ipc;
pub mod diag;
pub mod finish_flow;
pub mod model_path;
pub mod mouse_hook;
pub mod stop_notice;
pub mod tray_menu;
#[cfg(windows)]
pub mod uia_metadata;
