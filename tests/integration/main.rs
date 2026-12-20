//! Integration tests: the binary and its helper processes, driven as
//! pop-launcher would, with every external tool faked (a scripted password
//! manager, a recording clipboard, an unreachable D-Bus). Deterministic and
//! runnable anywhere.
//!
//! Real tools are exercised by the e2e suite (`tests/e2e`).

#[path = "../common/mod.rs"]
mod common;

mod cli;
mod config;
mod helper;
mod protocol;
mod session;
