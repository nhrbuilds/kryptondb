//! Where the process's log lines go: to stderr, and only there.
//!
//! A CLI command's stdout is a contract: `branch` prints a URI,
//! `branch --json` prints one JSON object, and callers capture it —
//! `BRANCH_URI="$(kryptondb branch ...)"`. Any log line on stdout would
//! corrupt that capture, so every event this subscriber writes goes to
//! stderr, in the text format by default or as one JSON object per line
//! under `--log-format json`.
//!
//! The JSON formatter is written by hand rather than pulled from
//! `tracing-subscriber`'s `json` feature: that feature is not in
//! `Cargo.lock`, and enabling it would add crates to a `--locked` build.

use std::fmt;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

use crate::cli::LogFormat;

/// Install the process's tracing subscriber.
///
/// Called once, before commands run: every event after this point goes
/// to stderr in the chosen format.
pub(super) fn init(format: LogFormat) {
    // A reload layer is what lets `setParameter: logLevel` change the filter
    // of a running server without replacing the subscriber.
    let (filter, handle) =
        tracing_subscriber::reload::Layer::new(tracing_subscriber::EnvFilter::from_default_env());
    match format {
        LogFormat::Text => tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init(),
        LogFormat::Json => tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .event_format(JsonEvents),
            )
            .init(),
    }
    kryptondb_server::logging::install(handle);
}

/// One JSON object per event.
///
/// The object carries the event's timestamp, level, target and fields
/// (its `message` among them), and the name of the span it was recorded
/// in when there is one. Written with a small hand-rolled string
/// escaper: no JSON library is added for this.
struct JsonEvents;

impl<S, N> FormatEvent<S, N> for JsonEvents
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let metadata = event.metadata();
        let mut fields = String::new();
        event.record(&mut FieldJson {
            out: &mut fields,
            first: true,
        });

        writer.write_str("{\"timestamp\":")?;
        write_json_string(&mut writer, &timestamp())?;
        writer.write_str(",\"level\":")?;
        write_json_string(&mut writer, metadata.level().as_str())?;
        writer.write_str(",\"target\":")?;
        write_json_string(&mut writer, metadata.target())?;
        if let Some(span) = ctx.lookup_current() {
            writer.write_str(",\"span\":")?;
            write_json_string(&mut writer, span.name())?;
        }
        if !fields.is_empty() {
            writer.write_str(",")?;
            writer.write_str(&fields)?;
        }
        writer.write_str("}\n")
    }
}

/// The event time, RFC 3339 in UTC with millisecond precision.
fn timestamp() -> String {
    bson::datetime::DateTime::now()
        .try_to_rfc3339_string()
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_string())
}

/// Write `text` as a JSON string literal, escaping what must be escaped.
///
/// Non-ASCII characters are left as themselves: they are valid inside a
/// JSON string, and escaping them would make the logs harder to read.
fn write_json_string(writer: &mut Writer<'_>, text: &str) -> fmt::Result {
    writer.write_str("\"")?;
    for character in text.chars() {
        match character {
            '"' => writer.write_str("\\\"")?,
            '\\' => writer.write_str("\\\\")?,
            '\n' => writer.write_str("\\n")?,
            '\r' => writer.write_str("\\r")?,
            '\t' => writer.write_str("\\t")?,
            '\u{08}' => writer.write_str("\\b")?,
            '\u{0c}' => writer.write_str("\\f")?,
            control if control.is_control() => {
                write!(writer, "\\u{:04x}", control as u32)?;
            }
            other => write!(writer, "{other}")?,
        }
    }
    writer.write_str("\"")
}

/// Collects an event's fields as `\"key\":value` members of a JSON object.
struct FieldJson<'a> {
    out: &'a mut String,
    first: bool,
}

impl FieldJson<'_> {
    fn push(&mut self) {
        if self.first {
            self.first = false;
        } else {
            self.out.push(',');
        }
    }

    fn key(&mut self, field: &Field) {
        self.push();
        write_escaped(self.out, field.name());
        self.out.push(':');
    }

    fn string(&mut self, text: &str) {
        write_escaped(self.out, text);
    }
}

impl Visit for FieldJson<'_> {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.key(field);
        self.out.push_str(&value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.key(field);
        self.out.push_str(&value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.key(field);
        self.out.push_str(if value { "true" } else { "false" });
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.key(field);
        self.string(value);
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.key(field);
        self.string(&value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.key(field);
        self.string(&format!("{value:?}"));
    }
}

/// Escape `text` into `out` as the inside of a JSON string literal.
fn write_escaped(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            control if control.is_control() => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing::Level;

    /// A writer that captures the formatted events in a shared buffer.
    type Capture = Arc<Mutex<Vec<u8>>>;

    struct WriteAdapter(Capture);

    impl std::io::Write for WriteAdapter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Format one event with the JSON formatter and return what was written.
    fn format_one(record: impl FnOnce()) -> String {
        let capture: Capture = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .event_format(JsonEvents)
            .with_max_level(Level::INFO)
            .with_writer({
                let capture = capture.clone();
                move || WriteAdapter(capture.clone())
            })
            .finish();
        let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::new(subscriber));
        record();
        let written = capture.lock().unwrap().clone();
        drop(_guard);
        String::from_utf8(written).expect("utf-8")
    }

    #[test]
    fn an_event_is_one_json_object_with_its_fields() {
        let written = format_one(|| {
            tracing::info!(database = "app", documents = 7, "seed loaded");
        });
        let value: serde_json::Value = serde_json::from_str(written.trim())
            .map_err(|e| format!("{e} in {written}"))
            .unwrap();
        assert_eq!(value["level"], "INFO");
        assert_eq!(value["target"], module_path!());
        assert_eq!(value["database"], "app");
        assert_eq!(value["documents"], 7);
        assert_eq!(value["message"], "seed loaded");
        assert!(
            value["timestamp"]
                .as_str()
                .is_some_and(|t| t.ends_with('Z') && t.len() > 20),
            "timestamp is RFC 3339: {written}"
        );
    }

    #[test]
    fn every_event_is_its_own_line_of_json() {
        let written = format_one(|| {
            tracing::info!(first = true, "one");
            tracing::warn!(code = 3, "two");
        });
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 2, "{written}");
        for line in &lines {
            let value: serde_json::Value = serde_json::from_str(line)
                .map_err(|e| format!("{e} in {line}"))
                .unwrap();
            assert!(value["message"].is_string());
        }
        assert!(lines[0].contains("\"first\":true"), "{written}");
        assert!(lines[1].contains("\"code\":3"), "{written}");
    }

    #[test]
    fn characters_that_json_reserves_are_escaped() {
        let written = format_one(|| {
            tracing::info!(message = "quote \" backslash \\ newline \n tab \t");
        });
        let value: serde_json::Value = serde_json::from_str(written.trim())
            .map_err(|e| format!("{e} in {written}"))
            .unwrap();
        assert_eq!(value["message"], "quote \" backslash \\ newline \n tab \t");
    }
}
