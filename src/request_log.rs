use crate::codec;
use axum::{
    body::{Body, HttpBody},
    extract::{MatchedPath, Request, State},
    http::{HeaderMap, Method, Uri, header},
    middleware::Next,
    response::Response,
};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::Value;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

const TARGET: &str = "sekai_redux::http";
const REDACTED: &str = "[redacted]";
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    max_body_bytes: usize,
    log_asset_requests: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_body_bytes: 1024 * 1024,
            log_asset_requests: false,
        }
    }
}

pub async fn exchange(
    State(settings): State<Settings>,
    mut request: Request,
    next: Next,
) -> Response {
    if !tracing::event_enabled!(target: TARGET, tracing::Level::INFO) {
        return next.run(request).await;
    }
    let request_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let started = Instant::now();
    let path = request.uri().path();
    let private_dashboard =
        path == "/admin" || path.starts_with("/admin/") || path.starts_with("/player/");
    let bundle = request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|route| route.as_str() == "/{version}/{revision}/{platform}/{*name}")
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && !path.starts_with("/api/")
        && matches!(path.split('/').nth(3), Some("ios" | "android"));
    if bundle && !settings.log_asset_requests {
        let method = request.method().clone();
        let uri = logged_uri(request.uri());
        let response = next.run(request).await;
        if response.status().is_client_error() || response.status().is_server_error() {
            tracing::warn!(target: TARGET, request_id, %method, %uri,
                status = response.status().as_u16(), "asset download failed");
        }
        return response;
    }
    tracing::info!(
        target: TARGET, request_id, method = %request.method(), uri = %logged_uri(request.uri()),
        version = ?request.version(), body_bytes = ?request.body().size_hint().exact(),
        headers = ?logged_headers(request.headers()), "HTTP request"
    );
    if !private_dashboard && !bundle {
        let (parts, body) = request.into_parts();
        let body = observe(body, &parts.headers, settings, request_id, "request");
        request = Request::from_parts(parts, body);
    }

    let response = next.run(request).await;
    tracing::info!(
        target: TARGET, request_id, status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        body_bytes = ?response.body().size_hint().exact(),
        headers = ?logged_headers(response.headers()), "HTTP response"
    );
    if private_dashboard || (bundle && response.status().is_success()) {
        return response;
    }

    let (parts, body) = response.into_parts();
    let body = observe(body, &parts.headers, settings, request_id, "response");
    Response::from_parts(parts, body)
}

fn observe(
    body: Body,
    headers: &HeaderMap,
    settings: Settings,
    request_id: u64,
    direction: &'static str,
) -> Body {
    let expected_bytes = body.size_hint().exact();
    let limit = settings.max_body_bytes;
    if limit == 0 || expected_bytes == Some(0) || headers.contains_key(header::CONTENT_RANGE) {
        return body;
    }
    if expected_bytes.is_some_and(|size| size > limit as u64) {
        tracing::info!(target: TARGET, request_id, direction, limit, "body exceeds log limit");
        return body;
    }

    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let mut capture = Capture {
        request_id,
        direction,
        media_type,
        expected_bytes,
        limit,
        seen: 0,
        bytes: Vec::new(),
    };
    Body::new(body.map_frame(move |frame| {
        if let Some(data) = frame.data_ref() {
            capture.record(data);
        }
        frame
    }))
}

struct Capture {
    request_id: u64,
    direction: &'static str,
    media_type: String,
    expected_bytes: Option<u64>,
    limit: usize,
    seen: usize,
    bytes: Vec<u8>,
}

impl Capture {
    fn record(&mut self, bytes: &[u8]) {
        self.seen = self.seen.saturating_add(bytes.len());
        if self.seen <= self.limit {
            self.bytes.extend_from_slice(bytes);
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let Self {
            request_id,
            direction,
            seen,
            limit,
            ..
        } = *self;
        if seen > limit {
            tracing::info!(target: TARGET, request_id, direction, limit, "body exceeds log limit");
        } else if self.expected_bytes.is_some_and(|size| size != seen as u64) {
            tracing::info!(target: TARGET, request_id, direction, read_bytes = seen, "body not fully read");
        } else if seen != 0 {
            let decoded = if self.media_type == "application/json"
                || self.media_type.ends_with("+json")
            {
                serde_json::from_slice(&self.bytes).map_err(anyhow::Error::from)
            } else if self.media_type.starts_with("text/") && direction == "response" {
                if let Ok(text) = std::str::from_utf8(&self.bytes) {
                    tracing::info!(target: TARGET, request_id, direction, body = ?text, "HTTP text body");
                }
                return;
            } else {
                let bytes = std::mem::take(&mut self.bytes);
                if direction == "request" {
                    codec::decode_optional(bytes)
                } else {
                    codec::decode(bytes)
                }
            };
            match decoded {
                Ok(mut value) => {
                    redact(&mut value);
                    tracing::info!(target: TARGET, request_id, direction, body = %value, "HTTP decoded body");
                }
                Err(error) => {
                    tracing::info!(target: TARGET, request_id, direction, error = ?error.to_string(), "HTTP body decode failed");
                }
            }
        }
    }
}

fn sensitive(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "sid"
        || [
            "authorization",
            "cookie",
            "credential",
            "token",
            "password",
            "inheritid",
            "transfer_id",
            "transferid",
            "encryptionkey",
            "encryptioniv",
            "encryptionmackey",
            "secret",
            "api-key",
            "api_key",
            "apikey",
        ]
        .iter()
        .any(|part| name.contains(part))
}

fn logged_headers(headers: &HeaderMap) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = if value.is_sensitive() || sensitive(name.as_str()) {
                REDACTED
            } else {
                value.to_str().unwrap_or("[non-text header]")
            };
            (name.as_str(), value)
        })
        .collect()
}

fn logged_uri(uri: &Uri) -> String {
    let Some(query) = uri.query() else {
        return uri.to_string();
    };
    let mut output = uri.path().to_owned();
    for (i, part) in query.split('&').enumerate() {
        output.push(if i == 0 { '?' } else { '&' });
        if url::form_urlencoded::parse(part.as_bytes())
            .next()
            .is_some_and(|(key, _)| sensitive(&key))
        {
            output.push_str(part.split('=').next().unwrap_or_default());
            output.push('=');
            output.push_str(REDACTED);
        } else {
            output.push_str(part);
        }
    }
    output
}

fn redact(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if sensitive(key) {
                    *value = Value::String(REDACTED.into());
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact(item);
            }
        }
        _ => {}
    }
}
