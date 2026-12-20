//! The subset of the pop-launcher plugin protocol this plugin speaks.
//!
//! Messages are newline-delimited JSON using serde's externally tagged enum
//! representation, e.g. `{"Search":"pass git"}`, `"Exit"`, `{"Append":{...}}`.
//!
//! Both directions borrow instead of owning: a request's search text points
//! into the line just read, and responses point at the plugin's cached index.
//! Answering a keystroke therefore needs no per-result allocations.

use std::borrow::Cow;
use std::io::{self, Write};

use serde::{Deserialize, Serialize};

/// Messages sent by the launcher service to the plugin (on our stdin).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub enum Request<'a> {
    /// The user activated the result with this id.
    Activate(u32),
    /// The user picked context option `context` on result `id`.
    ActivateContext { id: u32, context: u32 },
    /// Tab-completion requested for a result.
    Complete(u32),
    /// The user requested the context menu for a result.
    Context(u32),
    /// The launcher is shutting down; the plugin should exit.
    Exit,
    /// The current search should be abandoned.
    Interrupt,
    /// Request to quit the item (only meaningful for windows).
    Quit(u32),
    /// A new query, including the trigger prefix. Borrowed from the input
    /// line unless it contains JSON escapes.
    Search(#[serde(borrow)] Cow<'a, str>),
}

/// Messages sent by the plugin to the launcher service (on our stdout).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum PluginResponse<'a> {
    Append(PluginSearchResult<'a>),
    Clear,
    Close,
    Context {
        id: u32,
        options: &'a [ContextOption<'a>],
    },
    Fill(Cow<'a, str>),
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginSearchResult<'a> {
    pub id: u32,
    pub name: &'a str,
    pub description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<&'a [&'a str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconSource<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextOption<'a> {
    pub id: u32,
    pub name: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum IconSource<'a> {
    Name(&'a str),
    Mime(&'a str),
}

/// Where responses go. Implemented for stdout ([`JsonLines`]) and, in tests,
/// for collectors.
pub trait Sink {
    /// Emit one response.
    ///
    /// # Errors
    ///
    /// Whatever the underlying writer reports.
    fn send(&mut self, response: &PluginResponse<'_>) -> io::Result<()>;
}

/// Writes each response as one line of JSON. Buffering and flushing are up to
/// `W`, so a whole search can go out in a single write.
#[derive(Debug)]
pub struct JsonLines<W>(pub W);

impl<W: Write> JsonLines<W> {
    /// Flush the underlying writer.
    ///
    /// # Errors
    ///
    /// Whatever the underlying writer reports.
    pub fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<W: Write> Sink for JsonLines<W> {
    fn send(&mut self, response: &PluginResponse<'_>) -> io::Result<()> {
        serde_json::to_writer(&mut self.0, response)?;
        self.0.write_all(b"\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn de(s: &str) -> Request<'_> {
        serde_json::from_str(s).unwrap()
    }

    fn ser(r: &PluginResponse<'_>) -> String {
        serde_json::to_string(r).unwrap()
    }

    #[test]
    fn deserializes_every_request() {
        assert_eq!(
            de(r#"{"Search":"pass git"}"#),
            Request::Search("pass git".into())
        );
        assert_eq!(de(r#"{"Activate":3}"#), Request::Activate(3));
        assert_eq!(de(r#"{"Context":1}"#), Request::Context(1));
        assert_eq!(de(r#"{"Complete":2}"#), Request::Complete(2));
        assert_eq!(de(r#"{"Quit":2}"#), Request::Quit(2));
        assert_eq!(
            de(r#"{"ActivateContext":{"id":4,"context":1}}"#),
            Request::ActivateContext { id: 4, context: 1 }
        );
        assert_eq!(de(r#""Exit""#), Request::Exit);
        assert_eq!(de(r#""Interrupt""#), Request::Interrupt);
    }

    #[test]
    fn search_text_is_borrowed_unless_escaped() {
        assert!(matches!(
            de(r#"{"Search":"pass git"}"#),
            Request::Search(Cow::Borrowed(_))
        ));
        assert_eq!(
            de(r#"{"Search":"pass \"q\""}"#),
            Request::Search(Cow::Owned("pass \"q\"".into()))
        );
    }

    #[test]
    fn rejects_unknown_requests() {
        assert!(serde_json::from_str::<Request<'_>>(r#"{"Bogus":1}"#).is_err());
        assert!(serde_json::from_str::<Request<'_>>("not json").is_err());
    }

    #[test]
    fn serializes_unit_responses_as_strings() {
        assert_eq!(ser(&PluginResponse::Finished), r#""Finished""#);
        assert_eq!(ser(&PluginResponse::Close), r#""Close""#);
        assert_eq!(ser(&PluginResponse::Clear), r#""Clear""#);
        assert_eq!(
            ser(&PluginResponse::Fill("pass x".into())),
            r#"{"Fill":"pass x"}"#
        );
    }

    #[test]
    fn serializes_append_without_empty_optionals() {
        let r = PluginResponse::Append(PluginSearchResult {
            id: 0,
            name: "work/github.com",
            description: "Copy password",
            keywords: None,
            icon: Some(IconSource::Name("dialog-password-symbolic")),
            exec: None,
            window: None,
        });
        assert_eq!(
            ser(&r),
            r#"{"Append":{"id":0,"name":"work/github.com","description":"Copy password","icon":{"Name":"dialog-password-symbolic"}}}"#
        );
    }

    #[test]
    fn serializes_context() {
        let r = PluginResponse::Context {
            id: 2,
            options: &[ContextOption {
                id: 0,
                name: "Copy OTP code",
            }],
        };
        assert_eq!(
            ser(&r),
            r#"{"Context":{"id":2,"options":[{"id":0,"name":"Copy OTP code"}]}}"#
        );
    }

    #[test]
    fn json_lines_writes_one_line_per_response() {
        let mut sink = JsonLines(Vec::new());
        sink.send(&PluginResponse::Close).unwrap();
        sink.send(&PluginResponse::Finished).unwrap();
        assert_eq!(sink.0, b"\"Close\"\n\"Finished\"\n");
    }
}
