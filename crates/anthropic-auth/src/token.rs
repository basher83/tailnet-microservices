//! OAuth token exchange and refresh
//!
//! Handles the two token endpoint interactions:
//! 1. Authorization code exchange (initial OAuth flow completion)
//! 2. Token refresh (proactive and request-time refresh)
//!
//! Both operations POST to `TOKEN_ENDPOINT` with different grant types.
//! The token endpoint is on `platform.claude.com`, not the inference API
//! (`api.anthropic.com`).

use serde::{Deserialize, Serialize};

use crate::constants::{ANTHROPIC_CLIENT_ID, REDIRECT_URI, TOKEN_ENDPOINT};
use crate::error::{Error, Result};

/// Response from the token endpoint for both exchange and refresh.
///
/// `expires_in` is a delta in seconds from the response time. The caller
/// converts this to an absolute unix millisecond timestamp when storing
/// the credential.
#[derive(Debug, Deserialize, Serialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
    /// Seconds until the access token expires (delta, not absolute)
    pub expires_in: u64,
}

/// The response's OAuth error code if RFC 6749 §5.2 defines it, otherwise
/// `unrecognized`. Returning only fixed strings keeps response text out of errors.
fn known_error_code(body: &str) -> &'static str {
    const CODES: [&str; 6] = [
        "invalid_request",
        "invalid_client",
        "invalid_grant",
        "unauthorized_client",
        "unsupported_grant_type",
        "invalid_scope",
    ];
    let body: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    CODES
        .into_iter()
        .find(|code| body["error"] == *code)
        .unwrap_or("unrecognized")
}

/// Exchange an authorization code for tokens (initial OAuth flow).
///
/// Errors never quote the response, because the admin API logs and returns them.
///
/// This is the second step of the PKCE flow: the user has authorized
/// in their browser, and we received the authorization code. We send
/// the code along with the PKCE verifier to prove we initiated the flow.
pub async fn exchange_code(
    client: &reqwest::Client,
    code: &str,
    state: &str,
    verifier: &str,
) -> Result<TokenResponse> {
    exchange_code_at(client, TOKEN_ENDPOINT, code, state, verifier).await
}

/// [`exchange_code`] against an explicit token endpoint, so tests can use a
/// local mock instead of contacting Anthropic.
async fn exchange_code_at(
    client: &reqwest::Client,
    token_endpoint: &str,
    code: &str,
    state: &str,
    verifier: &str,
) -> Result<TokenResponse> {
    // `state` is echoed to the token endpoint alongside the code, matching
    // what Claude Code and pi send (pi: packages/ai/src/auth/oauth/anthropic.ts).
    let response = client
        .post(token_endpoint)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("state", state),
            ("code_verifier", verifier),
            ("client_id", ANTHROPIC_CLIENT_ID),
            ("redirect_uri", REDIRECT_URI),
        ])
        .send()
        .await
        .map_err(|e| {
            Error::Http(format!(
                "token exchange request failed: {}",
                e.without_url()
            ))
        })?;

    let status = response.status();
    if !status.is_success() {
        let body = response
            .text()
            .await
            .unwrap_or_else(|_| String::from("<no body>"));
        return Err(Error::TokenExchange(format!(
            "token endpoint returned {status}, error code {}",
            known_error_code(&body)
        )));
    }

    response
        .json::<TokenResponse>()
        .await
        .map_err(|e| Error::TokenExchange(format!("invalid token response: {}", e.without_url())))
}

/// How long to wait for the token endpoint to answer a refresh. The endpoint may
/// have issued new tokens already, and giving up loses them, so this is long.
const REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Refresh an access token using a refresh token.
///
/// Called proactively by the background refresh task (before expiration)
/// and reactively at request time (when token is about to expire).
pub async fn refresh_token(client: &reqwest::Client, refresh: &str) -> Result<TokenResponse> {
    refresh_token_at(client, TOKEN_ENDPOINT, refresh).await
}

/// Refresh an access token against an explicit token endpoint.
///
/// Identical to [`refresh_token`] except for the endpoint URL. Production code
/// uses [`TOKEN_ENDPOINT`]; callers inject a local mock endpoint so refresh
/// behavior can be tested without contacting Anthropic.
pub async fn refresh_token_at(
    client: &reqwest::Client,
    token_endpoint: &str,
    refresh: &str,
) -> Result<TokenResponse> {
    let response = client
        .post(token_endpoint)
        .timeout(REFRESH_TIMEOUT)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", ANTHROPIC_CLIENT_ID),
        ])
        .send()
        .await
        .map_err(|e| Error::Http(format!("token refresh request failed: {}", e.without_url())))?;

    let status = response.status();
    if !status.is_success() {
        let body = response
            .text()
            .await
            .unwrap_or_else(|_| String::from("<no body>"));
        return Err(classify_token_endpoint_error(status, &body));
    }

    response
        .json::<TokenResponse>()
        .await
        .map_err(|e| Error::TokenExchange(format!("invalid refresh response: {}", e.without_url())))
}

/// Classify a non-success response from the token endpoint.
///
/// A refresh token that is revoked, expired, or otherwise unusable is a
/// *permanent* condition — retrying never succeeds, so the account must be
/// disabled. Per OAuth 2.0 (RFC 6749 §5.2) the token endpoint signals this with
/// an `invalid_grant` error code in the response body. Anthropic returns it with
/// HTTP 400 (not 401/403), so the status code alone is insufficient; we also
/// inspect the body's `error` field. A bare 401/403 is treated as permanent too.
///
/// Everything else (5xx, 429, other 400s such as `invalid_request`) is treated
/// as transient: the background refresh task leaves the account unchanged and
/// retries on the next cycle.
///
/// Callers log the error, so it never quotes the response. It gives the status, and
/// the error code and reason if they are ones listed here.
fn classify_token_endpoint_error(status: reqwest::StatusCode, body: &str) -> Error {
    let body: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let code = match body["error"].as_str() {
        // The codes of RFC 6749 §5.2.
        Some("invalid_request") => "invalid_request",
        Some("invalid_client") => "invalid_client",
        Some("invalid_grant") => "invalid_grant",
        Some("unauthorized_client") => "unauthorized_client",
        Some("unsupported_grant_type") => "unsupported_grant_type",
        Some("invalid_scope") => "invalid_scope",
        _ => "unrecognized",
    };
    // The descriptions Anthropic has sent, see docs/runbook/accounts.md.
    let reason = match body["error_description"].as_str() {
        Some("Refresh token expired") => "expired",
        Some("Refresh token not found or invalid") => "not found or invalid",
        _ => "unrecognized",
    };
    let detail = format!("HTTP {status}, error code {code}, reason: {reason}");

    if status == reqwest::StatusCode::UNAUTHORIZED
        || status == reqwest::StatusCode::FORBIDDEN
        || code == "invalid_grant"
    {
        Error::InvalidCredentials(format!("refresh token rejected: {detail}"))
    } else {
        Error::TokenExchange(format!("token refresh failed: {detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    // --- Token-endpoint error classification ---

    #[test]
    fn classify_400_invalid_grant_is_permanent() {
        // The real Anthropic response when a refresh token is dead: HTTP 400 with
        // an OAuth `invalid_grant` code. Must disable the account, not retry.
        let body =
            r#"{"error":"invalid_grant","error_description":"Refresh token not found or invalid"}"#;
        assert!(
            matches!(
                classify_token_endpoint_error(StatusCode::BAD_REQUEST, body),
                Error::InvalidCredentials(_)
            ),
            "400 invalid_grant must be classified permanent (InvalidCredentials)"
        );
    }

    #[test]
    fn classify_401_is_permanent() {
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::UNAUTHORIZED, "<no body>"),
            Error::InvalidCredentials(_)
        ));
    }

    #[test]
    fn classify_403_is_permanent() {
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::FORBIDDEN, ""),
            Error::InvalidCredentials(_)
        ));
    }

    #[test]
    fn classify_invalid_grant_wins_over_status() {
        // `invalid_grant` is permanent regardless of the accompanying status code.
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::BAD_GATEWAY, r#"{"error":"invalid_grant"}"#),
            Error::InvalidCredentials(_)
        ));
    }

    #[test]
    fn classify_400_invalid_request_is_transient() {
        // A non-credential 400 (e.g. malformed request) must NOT disable the account.
        let body = r#"{"error":"invalid_request","error_description":"missing field"}"#;
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::BAD_REQUEST, body),
            Error::TokenExchange(_)
        ));
    }

    #[test]
    fn classify_500_is_transient() {
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::INTERNAL_SERVER_ERROR, "upstream boom"),
            Error::TokenExchange(_)
        ));
    }

    #[test]
    fn classify_429_is_transient() {
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::TOO_MANY_REQUESTS, "slow down"),
            Error::TokenExchange(_)
        ));
    }

    #[test]
    fn classify_non_json_body_is_transient() {
        // Malformed/non-JSON body must not panic and must default to transient.
        assert!(matches!(
            classify_token_endpoint_error(StatusCode::BAD_REQUEST, "not json at all"),
            Error::TokenExchange(_)
        ));
    }

    /// The error ends up in the log, so it names the rejection without quoting
    /// the response body, which could hold anything, even the token we sent.
    #[test]
    fn refresh_error_names_the_rejection_without_quoting_the_body() {
        for (status, body, expected) in [
            (
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid_grant","error_description":"Refresh token expired"}"#,
                "invalid credentials: refresh token rejected: HTTP 400 Bad Request, \
                 error code invalid_grant, reason: expired",
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid_grant","error_description":"Refresh token not found or invalid"}"#,
                "invalid credentials: refresh token rejected: HTTP 400 Bad Request, \
                 error code invalid_grant, reason: not found or invalid",
            ),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"error":"rt_secret","error_description":"Refresh token expired: rt_secret"}"#,
                "invalid credentials: refresh token rejected: HTTP 401 Unauthorized, \
                 error code unrecognized, reason: unrecognized",
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid_request","error_description":"bad token rt_secret"}"#,
                "token exchange failed: token refresh failed: HTTP 400 Bad Request, \
                 error code invalid_request, reason: unrecognized",
            ),
            (
                StatusCode::BAD_GATEWAY,
                "upstream could not handle rt_secret",
                "token exchange failed: token refresh failed: HTTP 502 Bad Gateway, \
                 error code unrecognized, reason: unrecognized",
            ),
        ] {
            assert_eq!(
                classify_token_endpoint_error(status, body).to_string(),
                expected
            );
        }
    }

    #[test]
    fn token_response_deserializes() {
        let json = r#"{"access_token":"at_abc","refresh_token":"rt_def","expires_in":3600}"#;
        let token: TokenResponse = serde_json::from_str(json).unwrap();
        assert_eq!(token.access_token, "at_abc");
        assert_eq!(token.refresh_token, "rt_def");
        assert_eq!(token.expires_in, 3600);
    }

    #[test]
    fn token_response_serializes() {
        let token = TokenResponse {
            access_token: "at_test".into(),
            refresh_token: "rt_test".into(),
            expires_in: 3600,
        };
        let json = serde_json::to_string(&token).unwrap();
        assert!(json.contains("\"access_token\":\"at_test\""));
        assert!(json.contains("\"refresh_token\":\"rt_test\""));
        assert!(json.contains("\"expires_in\":3600"));
    }

    #[test]
    fn exchange_uses_correct_endpoint() {
        assert_eq!(TOKEN_ENDPOINT, "https://platform.claude.com/v1/oauth/token");
    }

    #[test]
    fn exchange_includes_client_id() {
        // Verify the client ID constant is the known Anthropic public OAuth client
        assert_eq!(ANTHROPIC_CLIENT_ID, "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
    }

    #[test]
    fn exchange_includes_redirect_uri() {
        assert_eq!(
            REDIRECT_URI,
            "https://platform.claude.com/oauth/code/callback"
        );
    }

    /// Serve exactly one request on a loopback port with a fixed response.
    /// Returns the endpoint URL and a handle resolving to the request body.
    async fn mock_token_endpoint(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/oauth/token", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0, "connection closed before request headers completed");
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
            let content_length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|v| v.trim().parse().unwrap())
                .unwrap_or(0);
            while buf.len() < header_end + content_length {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0, "connection closed before request body completed");
                buf.extend_from_slice(&chunk[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            String::from_utf8_lossy(&buf[header_end..]).into_owned()
        });
        (url, handle)
    }

    /// Bypasses any environment proxy so requests reach the loopback mock; the
    /// timeout turns a stalled mock into a failure instead of a hang.
    fn mock_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap()
    }

    fn form_pairs(body: &str) -> Vec<(String, String)> {
        fn decode(s: &str) -> String {
            let bytes = s.as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut i = 0;
            while i < bytes.len() {
                match bytes[i] {
                    b'+' => out.push(b' '),
                    b'%' => {
                        out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                        i += 2;
                    }
                    b => out.push(b),
                }
                i += 1;
            }
            String::from_utf8(out).unwrap()
        }
        body.split('&')
            .map(|pair| {
                let (k, v) = pair.split_once('=').unwrap();
                (decode(k), decode(v))
            })
            .collect()
    }

    #[tokio::test]
    async fn exchange_code_sends_pkce_form_and_parses_tokens() {
        let (url, request) = mock_token_endpoint(
            200,
            r#"{"access_token":"at_new","refresh_token":"rt_new","expires_in":28800}"#,
        )
        .await;

        let token = exchange_code_at(
            &mock_client(),
            &url,
            "the-code",
            "the-state",
            "the-verifier",
        )
        .await
        .unwrap();

        assert_eq!(
            (
                token.access_token.as_str(),
                token.refresh_token.as_str(),
                token.expires_in
            ),
            ("at_new", "rt_new", 28800)
        );
        assert_eq!(
            form_pairs(&request.await.unwrap()),
            [
                ("grant_type", "authorization_code"),
                ("code", "the-code"),
                ("state", "the-state"),
                ("code_verifier", "the-verifier"),
                ("client_id", ANTHROPIC_CLIENT_ID),
                ("redirect_uri", REDIRECT_URI),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
        );
    }

    #[tokio::test]
    async fn exchange_code_rejects_invalid_code() {
        let (url, _request) = mock_token_endpoint(
            400,
            r#"{"error":"invalid_grant","error_description":"Invalid code"}"#,
        )
        .await;

        let result =
            exchange_code_at(&mock_client(), &url, "invalid-code", "state", "verifier").await;

        assert!(
            matches!(result, Err(Error::TokenExchange(ref msg)) if msg.contains("400")),
            "rejected code must surface as TokenExchange, got {result:?}"
        );
    }

    /// The admin API logs this error and returns it, so it must not quote the
    /// response, which could hold anything, even the code we sent.
    #[tokio::test]
    async fn exchange_error_names_the_failure_without_quoting_the_response() {
        for (status, body, expected) in [
            (
                400,
                r#"{"error":"invalid_grant","error_description":"Invalid code the-code"}"#,
                "token endpoint returned 400 Bad Request, error code invalid_grant",
            ),
            (
                400,
                r#"{"error":"the-code"}"#,
                "token endpoint returned 400 Bad Request, error code unrecognized",
            ),
            (
                502,
                "could not handle the-code",
                "token endpoint returned 502 Bad Gateway, error code unrecognized",
            ),
            (
                200,
                r#"{"access_token":"at_secret","refresh_token":"rt_secret","expires_in":"at_secret"}"#,
                "invalid token response: error decoding response body",
            ),
        ] {
            let (url, _request) = mock_token_endpoint(status, body).await;

            let result =
                exchange_code_at(&mock_client(), &url, "the-code", "state", "verifier").await;

            match result {
                Err(Error::TokenExchange(msg)) => assert_eq!(msg, expected),
                other => panic!("failed exchange must be a TokenExchange, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn refresh_token_rejects_invalid_token() {
        let (url, request) = mock_token_endpoint(
            400,
            r#"{"error":"invalid_grant","error_description":"Refresh token not found or invalid"}"#,
        )
        .await;

        let result = refresh_token_at(&mock_client(), &url, "rt_invalid").await;

        assert!(
            matches!(result, Err(Error::InvalidCredentials(_))),
            "invalid_grant refresh must be permanent, got {result:?}"
        );
        assert_eq!(
            form_pairs(&request.await.unwrap()),
            [
                ("grant_type", "refresh_token"),
                ("refresh_token", "rt_invalid"),
                ("client_id", ANTHROPIC_CLIENT_ID),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
        );
    }

    /// A 200 the client can't use (here, a text where a number belongs) must stay
    /// transient so callers keep the account, and the error must not echo the
    /// body.
    #[tokio::test]
    async fn refresh_token_unusable_success_is_transient() {
        let (url, _request) = mock_token_endpoint(
            200,
            r#"{"access_token":"at_secret","refresh_token":"rt_secret","expires_in":"at_secret"}"#,
        )
        .await;

        let result = refresh_token_at(&mock_client(), &url, "rt_valid").await;

        match result {
            Err(Error::TokenExchange(msg)) => {
                assert_eq!(
                    msg,
                    "invalid refresh response: error decoding response body"
                );
            }
            other => panic!("unusable 200 must be a transient TokenExchange, got {other:?}"),
        }
    }
}
