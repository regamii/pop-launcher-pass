//! pop-launcher plugin for `pass`, the standard Unix password manager.
//!
//! The binary (`src/main.rs`) is a thin wrapper around [`cli::run`]. This
//! library exists so integration tests and benchmarks can reach the internals;
//! it is not a stable API.
//!
//! The one rule that shapes everything: in plugin mode **stdout carries only
//! the newline-delimited JSON IPC stream**. Diagnostics go through [`log!`]
//! (log file, or stderr on a terminal); `print!`/`println!` are denied by lint.

/// Log a diagnostic line; see [`logging`] for where it goes.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::logging::write(format_args!($($arg)*))
    };
}

pub mod actions;
pub mod cli;
pub mod config;
pub mod ipc;
pub mod logging;
pub mod notify;
pub mod plugin;
pub mod search;
pub mod store;
