//! Content-free inspection of the head of upstream SSE responses.
//!
//! Anthropic can accept a streaming request with HTTP 200 and then report
//! failure as an in-stream `event: error` (for example `overloaded_error`).
//! Status-based classification in `proxy.rs` cannot see these, so
//! [`SseErrorInspector`] watches the beginning of a successful SSE body and
//! records the error type without altering the bytes sent to the client.
//!
//! Invariants:
//! - Every chunk is forwarded unchanged and in order; inspection works on a copy.
//! - Inspection stops at the first `message_start`, the first error event, or
//!   after [`MAX_INSPECT_BYTES`] of decoded data, so cost is bounded per stream.
//! - Only the error `type` is extracted and mapped to a bounded label; message
//!   text and other event content are never logged or recorded.
//! - The outcome sink fires at most once per stream.

use bytes::Bytes;
use futures_util::Stream;
use std::io::Write;
use std::pin::Pin;
use std::task::{Context, Poll};
use tracing::{debug, warn};

/// Decoded bytes examined before inspection gives up.
const MAX_INSPECT_BYTES: usize = 8 * 1024;

/// Compressed bytes fed to the gzip decoder per step, bounding how far one
/// write can expand past [`MAX_INSPECT_BYTES`].
const GZIP_FEED_STEP: usize = 64;

/// Bounded classification of an in-stream upstream error event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamErrorKind {
    Overloaded,
    Api,
    RateLimit,
    Other,
}

impl StreamErrorKind {
    fn from_error_type(error_type: Option<&str>) -> Self {
        match error_type {
            Some("overloaded_error") => Self::Overloaded,
            Some("api_error") => Self::Api,
            Some("rate_limit_error") => Self::RateLimit,
            _ => Self::Other,
        }
    }

    /// `error_type` label for `proxy_upstream_errors_total`.
    fn metric_label(self) -> &'static str {
        match self {
            Self::Overloaded => "stream_overloaded_error",
            Self::Api => "stream_api_error",
            Self::RateLimit => "stream_rate_limit_error",
            Self::Other => "stream_other",
        }
    }
}

/// What the inspector reports, at most once per stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectionOutcome {
    Error(StreamErrorKind),
    /// The body uses a content encoding the inspector cannot decode, or the
    /// encoded data is corrupt.
    Uninspected,
}

type OutcomeSink = Box<dyn FnOnce(InspectionOutcome) + Send>;

enum Decoder {
    Identity,
    Gzip(Box<flate2::write::GzDecoder<Vec<u8>>>),
}

enum Verdict {
    Continue,
    Done(Option<StreamErrorKind>),
    Uninspected,
}

struct Inspection {
    decoder: Decoder,
    parser: EventParser,
}

impl Inspection {
    fn feed(&mut self, chunk: &[u8]) -> Verdict {
        match &mut self.decoder {
            Decoder::Identity => {
                if let Some(v) = self.parser.absorb(chunk) {
                    return v;
                }
            }
            Decoder::Gzip(gz) => {
                for step in chunk.chunks(GZIP_FEED_STEP) {
                    if gz.write_all(step).is_err() {
                        return Verdict::Uninspected;
                    }
                    let decoded = std::mem::take(gz.get_mut());
                    if let Some(v) = self.parser.absorb(&decoded) {
                        return v;
                    }
                }
            }
        }
        Verdict::Continue
    }
}

#[derive(Default)]
struct EventParser {
    /// Decoded bytes, line endings normalized to LF, not yet parsed into
    /// complete events.
    pending: Vec<u8>,
    decoded_total: usize,
    /// The previous byte was CR, so an immediately following LF is part of
    /// the same CRLF line ending (possibly split across chunks).
    after_cr: bool,
}

impl EventParser {
    /// Append decoded bytes (up to the cap) and parse complete events.
    fn absorb(&mut self, decoded: &[u8]) -> Option<Verdict> {
        let room = MAX_INSPECT_BYTES.saturating_sub(self.decoded_total);
        let take = decoded.len().min(room);
        self.decoded_total += take;
        for &byte in &decoded[..take] {
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue;
            }
            if byte == b'\r' {
                self.after_cr = true;
                self.pending.push(b'\n');
            } else {
                self.pending.push(byte);
            }
        }

        while let Some(end) = find_event_end(&self.pending) {
            let event: Vec<u8> = self.pending.drain(..end + 2).collect();
            match classify_event(&event[..end]) {
                EventClass::MessageStart => return Some(Verdict::Done(None)),
                EventClass::Error(kind) => return Some(Verdict::Done(Some(kind))),
                EventClass::Other => {}
            }
        }
        (self.decoded_total >= MAX_INSPECT_BYTES).then_some(Verdict::Done(None))
    }
}

/// Media types are case-insensitive; parameters such as `charset` are ignored.
fn is_event_stream(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
}

fn find_event_end(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\n\n")
}

enum EventClass {
    MessageStart,
    Error(StreamErrorKind),
    Other,
}

fn classify_event(block: &[u8]) -> EventClass {
    let text = String::from_utf8_lossy(block);
    let mut event_name = None;
    let mut data = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event_name = Some(value.trim_start().to_string());
        } else if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    let json: Option<serde_json::Value> = serde_json::from_str(&data).ok();
    let data_type = json
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(|t| t.as_str());
    let name = event_name.as_deref().or(data_type);
    match name {
        Some("message_start") => EventClass::MessageStart,
        Some("error") => {
            let error_type = json
                .as_ref()
                .and_then(|v| v.pointer("/error/type"))
                .and_then(|t| t.as_str());
            EventClass::Error(StreamErrorKind::from_error_type(error_type))
        }
        _ => EventClass::Other,
    }
}

pin_project_lite::pin_project! {
    /// Byte-stream adapter that passes every chunk through unchanged while
    /// classifying an early in-stream error event.
    pub(crate) struct SseErrorInspector<S> {
        #[pin]
        inner: S,
        inspection: Option<Inspection>,
        sink: Option<OutcomeSink>,
    }
}

impl<S> SseErrorInspector<S> {
    /// Build an inspector for a body with the given `Content-Encoding`.
    /// Unsupported encodings report [`InspectionOutcome::Uninspected`]
    /// immediately and pass the body through untouched.
    fn new(inner: S, content_encoding: Option<&str>, sink: OutcomeSink) -> Self {
        let encoding = content_encoding.map(|e| e.trim().to_ascii_lowercase());
        let decoder = match encoding.as_deref() {
            None | Some("") | Some("identity") => Some(Decoder::Identity),
            Some("gzip") | Some("x-gzip") => Some(Decoder::Gzip(Box::new(
                flate2::write::GzDecoder::new(Vec::new()),
            ))),
            Some(_) => None,
        };
        match decoder {
            Some(decoder) => Self {
                inner,
                inspection: Some(Inspection {
                    decoder,
                    parser: EventParser::default(),
                }),
                sink: Some(sink),
            },
            None => {
                sink(InspectionOutcome::Uninspected);
                Self {
                    inner,
                    inspection: None,
                    sink: None,
                }
            }
        }
    }

    /// Wrap a successful upstream body. Non-SSE responses pass through without
    /// inspection. SSE error events are recorded in `proxy_upstream_errors_total`;
    /// undecodable bodies in `proxy_sse_uninspected_total`.
    pub(crate) fn for_upstream(
        inner: S,
        headers: &reqwest::header::HeaderMap,
        request_id: &str,
    ) -> Self {
        let is_sse = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_event_stream);
        if !is_sse {
            return Self {
                inner,
                inspection: None,
                sink: None,
            };
        }
        let encoding = headers
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok());
        let request_id = request_id.to_string();
        Self::new(
            inner,
            encoding,
            Box::new(move |outcome| match outcome {
                InspectionOutcome::Error(kind) => {
                    let label = kind.metric_label();
                    crate::metrics::record_upstream_error(label);
                    warn!(
                        request_id = %request_id,
                        error_type = label,
                        "upstream stream reported an error event"
                    );
                }
                InspectionOutcome::Uninspected => {
                    crate::metrics::record_sse_uninspected();
                    debug!(request_id = %request_id, "upstream stream not inspectable");
                }
            }),
        )
    }
}

impl<S, E> Stream for SseErrorInspector<S>
where
    S: Stream<Item = Result<Bytes, E>>,
{
    type Item = Result<Bytes, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        let item = this.inner.poll_next(cx);
        match &item {
            Poll::Ready(Some(Ok(chunk))) => {
                if let Some(inspection) = this.inspection.as_mut() {
                    match inspection.feed(chunk) {
                        Verdict::Continue => {}
                        Verdict::Done(kind) => {
                            *this.inspection = None;
                            if let (Some(kind), Some(sink)) = (kind, this.sink.take()) {
                                sink(InspectionOutcome::Error(kind));
                            }
                        }
                        Verdict::Uninspected => {
                            *this.inspection = None;
                            if let Some(sink) = this.sink.take() {
                                sink(InspectionOutcome::Uninspected);
                            }
                        }
                    }
                }
            }
            Poll::Ready(Some(Err(_))) | Poll::Ready(None) => *this.inspection = None,
            Poll::Pending => {}
        }
        item
    }
}

#[cfg(test)]
#[path = "sse_inspect_tests.rs"]
mod tests;
