use super::*;
use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::StreamExt;
use std::io::Write;
use std::sync::{Arc, Mutex};

const OVERLOADED_EVENT: &str = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
const MESSAGE_START: &str =
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n";

/// Run `chunks` through an inspector and return (passthrough bytes, outcomes).
async fn inspect(
    chunks: Vec<Vec<u8>>,
    content_encoding: Option<&str>,
) -> (Vec<u8>, Vec<InspectionOutcome>) {
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let sink_outcomes = outcomes.clone();
    let stream = futures_util::stream::iter(
        chunks
            .into_iter()
            .map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
    );
    let inspector = SseErrorInspector::new(
        stream,
        content_encoding,
        Box::new(move |outcome| sink_outcomes.lock().unwrap().push(outcome)),
    );
    let collected: Vec<Bytes> = inspector.map(|r| r.unwrap()).collect().await;
    let bytes = collected.concat();
    let outcomes = outcomes.lock().unwrap().clone();
    (bytes, outcomes)
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn split_every(data: &[u8], size: usize) -> Vec<Vec<u8>> {
    data.chunks(size).map(<[u8]>::to_vec).collect()
}

#[tokio::test]
async fn overloaded_event_split_across_chunks_is_recorded_once() {
    let body = format!("{OVERLOADED_EVENT}{OVERLOADED_EVENT}");
    let (bytes, outcomes) = inspect(split_every(body.as_bytes(), 7), None).await;
    assert_eq!(bytes, body.as_bytes());
    assert_eq!(
        outcomes,
        vec![InspectionOutcome::Error(StreamErrorKind::Overloaded)]
    );
}

#[tokio::test]
async fn crlf_line_endings_are_recognised() {
    let body = OVERLOADED_EVENT.replace('\n', "\r\n");
    let (_, outcomes) = inspect(vec![body.into_bytes()], Some("identity")).await;
    assert_eq!(
        outcomes,
        vec![InspectionOutcome::Error(StreamErrorKind::Overloaded)]
    );
}

#[tokio::test]
async fn gzip_overloaded_event_is_recorded_and_bytes_pass_through() {
    let compressed = gzip(OVERLOADED_EVENT.as_bytes());
    let (bytes, outcomes) = inspect(split_every(&compressed, 5), Some("gzip")).await;
    assert_eq!(bytes, compressed);
    assert_eq!(
        outcomes,
        vec![InspectionOutcome::Error(StreamErrorKind::Overloaded)]
    );
}

#[tokio::test]
async fn normal_stream_records_nothing_even_if_error_follows_message_start() {
    let body = format!("event: ping\ndata: {{}}\n\n{MESSAGE_START}{OVERLOADED_EVENT}");
    let (bytes, outcomes) = inspect(vec![body.clone().into_bytes()], None).await;
    assert_eq!(bytes, body.as_bytes());
    assert_eq!(outcomes, vec![]);
}

#[tokio::test]
async fn error_after_inspection_cap_is_not_recorded() {
    let padding = format!("event: ping\ndata: {}\n\n", "x".repeat(MAX_INSPECT_BYTES));
    let body = format!("{padding}{OVERLOADED_EVENT}");
    let (_, outcomes) = inspect(vec![body.into_bytes()], None).await;
    assert_eq!(outcomes, vec![]);
}

#[tokio::test]
async fn error_types_map_to_bounded_kinds() {
    let cases = [
        ("api_error", StreamErrorKind::Api),
        ("rate_limit_error", StreamErrorKind::RateLimit),
        ("something_new", StreamErrorKind::Other),
    ];
    for (error_type, expected) in cases {
        let body = format!(
            "event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"{error_type}\"}}}}\n\n"
        );
        let (_, outcomes) = inspect(vec![body.into_bytes()], None).await;
        assert_eq!(
            outcomes,
            vec![InspectionOutcome::Error(expected)],
            "{error_type}"
        );
    }
    let (_, outcomes) = inspect(vec![b"event: error\ndata: not json\n\n".to_vec()], None).await;
    assert_eq!(
        outcomes,
        vec![InspectionOutcome::Error(StreamErrorKind::Other)]
    );
}

#[tokio::test]
async fn unsupported_encoding_reports_uninspected_and_passes_through() {
    let body = b"\x01\x02opaque-brotli".to_vec();
    let (bytes, outcomes) = inspect(vec![body.clone()], Some("br")).await;
    assert_eq!(bytes, body);
    assert_eq!(outcomes, vec![InspectionOutcome::Uninspected]);
}

#[tokio::test]
async fn corrupt_gzip_reports_uninspected_and_passes_through() {
    let body = b"not a gzip stream at all".to_vec();
    let (bytes, outcomes) = inspect(vec![body.clone()], Some("gzip")).await;
    assert_eq!(bytes, body);
    assert_eq!(outcomes, vec![InspectionOutcome::Uninspected]);
}

#[tokio::test]
async fn cr_only_and_split_crlf_line_endings_are_recognised() {
    for body in [
        OVERLOADED_EVENT.replace('\n', "\r"),
        OVERLOADED_EVENT.replace('\n', "\r\n"),
    ] {
        let (_, outcomes) = inspect(split_every(body.as_bytes(), 1), None).await;
        assert_eq!(
            outcomes,
            vec![InspectionOutcome::Error(StreamErrorKind::Overloaded)],
            "{body:?}"
        );
    }
}

#[test]
fn event_stream_media_type_matches_case_insensitively_and_exactly() {
    for (content_type, expected) in [
        ("text/event-stream", true),
        ("Text/Event-Stream; charset=utf-8", true),
        (" TEXT/EVENT-STREAM ;charset=utf-8", true),
        ("text/event-streamx", false),
        ("application/json", false),
    ] {
        assert_eq!(is_event_stream(content_type), expected, "{content_type}");
    }
}
