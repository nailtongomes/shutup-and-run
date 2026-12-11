//! Correlate panel -> worker requests without logging URLs or bodies.
use axum::http::HeaderValue;
use axum::{extract::Request, middleware::Next, response::Response};
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::Instrument;
tokio::task_local! {
    static ID: String;
    static UPSTREAM: std::cell::RefCell<Option<Upstream>>;
}
#[derive(Clone, serde::Serialize)]
struct Upstream {
    upstream_status: u16,
    retry_after: Option<u64>,
    cf_ray: Option<String>,
}
pub fn upstream(status: u16, retry_after: Option<u64>, cf_ray: Option<&str>) {
    let _ = UPSTREAM.try_with(|slot| {
        *slot.borrow_mut() = Some(Upstream {
            upstream_status: status,
            retry_after,
            cf_ray: cf_ray
                .filter(|s| {
                    s.len() <= 100
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                })
                .map(String::from),
        })
    });
}
static SERIAL: AtomicU64 = AtomicU64::new(0);
pub fn current() -> String {
    ID.try_with(Clone::clone).unwrap_or_else(|_| fresh())
}
fn fresh() -> String {
    format!(
        "sar-{:x}-{:x}-{:x}",
        crate::status::now_unix(),
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}
pub async fn correlate(request: Request, next: Next) -> Response {
    handle(request, next, true).await
}
/// Worker response bodies are a public contract (including empty 403).
pub async fn correlate_worker(request: Request, next: Next) -> Response {
    handle(request, next, false).await
}
async fn handle(request: Request, next: Next, normalize: bool) -> Response {
    let id = request
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 80
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
        .map(String::from)
        .unwrap_or_else(fresh);
    let method = request.method().clone();
    let (mut response, upstream) = UPSTREAM
        .scope(std::cell::RefCell::new(None), async {
            let response = ID
                .scope(
                    id.clone(),
                    next.run(request)
                        .instrument(tracing::info_span!("request", request_id = %id)),
                )
                .await;
            let upstream = UPSTREAM.with(|slot| slot.borrow().clone());
            (response, upstream)
        })
        .await;
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&id).expect("validated id"),
    );
    if !normalize {
        return response;
    }
    if response.status().is_client_error() || response.status().is_server_error() {
        let status = response.status();
        let (mut parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 256 * 1024)
            .await
            .unwrap_or_default();
        let mut data: serde_json::Value = serde_json::from_slice(&bytes)
            .ok()
            .filter(|v: &serde_json::Value| v.is_object())
            .unwrap_or_else(
                || serde_json::json!({"error": "request failed; check state before retrying"}),
            );
        data["request_id"] = serde_json::json!(id);
        if data.get("status").is_none() {
            data["status"] = serde_json::json!(status.as_u16());
        }
        if data.get("code").is_none() {
            data["code"] = serde_json::json!("HTTP_ERROR");
        }
        if data.get("hint").is_none() {
            data["hint"] = serde_json::json!(crate::hints::hint("HTTP_ERROR"));
        }
        data["retryable"] = serde_json::json!(status.as_u16() == 429 || status.is_server_error());
        data["outcome"] = serde_json::json!(if status.is_server_error() {
            "unknown"
        } else {
            "refused"
        });
        data["safe_to_retry"] = serde_json::json!(method == axum::http::Method::GET);
        if let Some(upstream) = upstream {
            data["upstream_status"] = serde_json::json!(upstream.upstream_status);
            data["cf_ray"] = serde_json::json!(upstream.cf_ray);
            data["retry_after"] = serde_json::json!(upstream.retry_after);
            if let Some(seconds) = upstream.retry_after {
                parts.headers.insert(
                    "retry-after",
                    HeaderValue::from_str(&seconds.to_string()).expect("number"),
                );
            }
        }
        if data["error"].as_str().is_some_and(|s| s.contains('<')) {
            data["error"] = serde_json::json!(
                "upstream returned an invalid response; check state before retrying"
            );
        }
        parts.headers.remove("content-length");
        parts
            .headers
            .insert("content-type", HeaderValue::from_static("application/json"));
        response = Response::from_parts(parts, axum::body::Body::from(data.to_string()));
        tracing::warn!(request_id = %id, %method, status = response.status().as_u16(), "request failed");
    }
    response
}
