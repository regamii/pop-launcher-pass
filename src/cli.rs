//! Command-line entry points: the plugin's request loop (no arguments) and
//! the detached action helper (`--run <verb> <entry>`).

use std::io::{self, BufRead, BufWriter, Write};
use std::process::ExitCode;

use crate::actions::{self, Action};
use crate::config::{Config, Env};
use crate::ipc::{JsonLines, Request};
use crate::plugin::Plugin;
use crate::{logging, notify};

/// Run the program with `args` (excluding the program name).
pub fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        None => run_plugin(),
        Some("--run") => run_helper(&args[1..]),
        Some("--version") => print_version(),
        Some(other) => {
            log!("unknown argument {other:?}");
            ExitCode::from(2)
        }
    }
}

#[allow(
    clippy::print_stdout,
    reason = "--version is never used in plugin mode, where stdout is the IPC stream"
)]
fn print_version() -> ExitCode {
    println!("pop-launcher-pass {}", env!("CARGO_PKG_VERSION"));
    ExitCode::SUCCESS
}

/// Plugin mode: answer pop-launcher's requests on stdin/stdout until `Exit`.
fn run_plugin() -> ExitCode {
    let mut plugin = Plugin::new();
    let config = plugin.config();
    log!(
        "started v{} (program: {}, store: {})",
        env!("CARGO_PKG_VERSION"),
        config.program,
        config
            .store_dir
            .as_ref()
            .map_or_else(|| "unknown".into(), |p| p.display().to_string()),
    );
    match serve(&mut plugin, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("I/O error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Helper mode, started detached by the plugin: run one action to completion
/// and report the result as a notification. Exit codes: 0 done, 1 the action
/// failed, 2 bad arguments.
fn run_helper(args: &[String]) -> ExitCode {
    let action = match args {
        [verb, arg] => Action::from_args(verb, arg),
        _ => None,
    };
    let Some(action) = action else {
        log!("usage: pop-launcher-pass --run <verb> <entry>");
        return ExitCode::from(2);
    };
    let (config, config_error) = Config::load(&Env::current());
    logging::set_file_enabled(config.log);
    if let Some(err) = config_error {
        log!("config error, using defaults: {err}");
    }
    match actions::execute(&action, &config) {
        Ok(message) => {
            if config.notify {
                notify::show(notify::Kind::Success, &message);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let message = err.to_string();
            log!("{message}");
            notify::show(notify::Kind::Error, &message);
            ExitCode::FAILURE
        }
    }
}

/// Answer requests from `input` on `output` until `Exit` or end of input.
///
/// One line buffer is reused for the whole session, requests borrow from it,
/// and each request's responses are buffered and flushed together: a search
/// reaches pop-launcher in a single write.
///
/// # Errors
///
/// Reading `input` or writing `output` failed.
pub fn serve(plugin: &mut Plugin, mut input: impl BufRead, output: impl Write) -> io::Result<()> {
    let mut out = JsonLines(BufWriter::new(output));
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let request = match serde_json::from_str::<Request<'_>>(text) {
            Ok(Request::Exit) => break,
            Ok(request) => request,
            Err(e) => {
                // Only the error: the line itself may contain typed text.
                log!("ignoring unparseable request: {e}");
                continue;
            }
        };
        let action = plugin.handle(request, &mut out)?;
        out.flush()?;
        // After flushing, so pop-launcher already has the `Close`.
        if let Some(action) = action {
            actions::dispatch(&action);
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A plugin over a temporary store with `bank.gpg` and `work/mail.gpg`.
    fn plugin() -> (tempfile::TempDir, Plugin) {
        let store = tempfile::tempdir().unwrap();
        fs::create_dir_all(store.path().join("work")).unwrap();
        fs::write(store.path().join("bank.gpg"), b"").unwrap();
        fs::write(store.path().join("work/mail.gpg"), b"").unwrap();
        let config = Config {
            program: "pass".into(),
            notify: false,
            log: false,
            extension: ".gpg".into(),
            store_dir: Some(store.path().to_path_buf()),
        };
        (store, Plugin::with_config(config))
    }

    /// Feed `input` through `serve` and return stdout split into lines.
    fn serve_str(input: &str) -> Vec<String> {
        let (_store, mut plugin) = plugin();
        let mut out = Vec::new();
        serve(&mut plugin, input.as_bytes(), &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn every_output_line_is_one_json_message() {
        let lines = serve_str("{\"Search\":\"pass \"}\n\"Exit\"\n");
        assert_eq!(lines.len(), 3, "{lines:?}");
        for line in &lines {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        assert_eq!(lines.last().unwrap(), "\"Finished\"");
    }

    #[test]
    fn blank_and_bad_lines_are_skipped() {
        let lines = serve_str("\n   \nnot json\n{\"Bogus\":1}\n{\"Search\":\"pass bank\"}\n");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("\"bank\""));
    }

    #[test]
    fn exit_stops_reading() {
        let lines = serve_str("\"Exit\"\n{\"Search\":\"pass bank\"}\n");
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn eof_without_exit_and_without_newline() {
        // No trailing newline and no "Exit": the last request still counts.
        let lines = serve_str("{\"Search\":\"pass mail\"}");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("work/mail"));
    }

    #[test]
    fn requests_without_responses_write_nothing() {
        let lines = serve_str("\"Interrupt\"\n{\"Quit\":0}\n{\"Activate\":7}\n");
        assert!(lines.is_empty(), "{lines:?}");
    }
}
