//! Binary entry point; everything lives in the library (see `src/lib.rs`).

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    pop_launcher_pass::cli::run(&args)
}
