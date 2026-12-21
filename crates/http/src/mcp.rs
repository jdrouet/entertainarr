//! Assistant endpoint: the bearer-guarded JSON-RPC subset of MCP described in ADR-0015.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::{ALLOW, AUTHORIZATION, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use entertainarr_core::{AccessTokenStore, AccessTokens};
use serde_json::{Value, json};

use super::{error, internal_error};

const BODY_LIMIT: usize = 64 * 1024;
const SUPPORTED_VERSIONS: [&str; 2] = ["2025-06-18", "2025-03-26"];

enum Message {
    Request { id: Value, method: String },
    Notification,
}

/// Auth runs first, and the body is read last, so a refused caller learns nothing about the rest.
pub(crate) async fn mcp<S: AccessTokenStore>(
    Extension(tokens): Extension<Arc<AccessTokens<S>>>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(secret) = bearer(&headers) else {
        return refused();
    };
    match tokens.authenticate(secret).await {
        Ok(Some(_)) => {}
        Ok(None) => return refused(),
        Err(_) => return internal_error(),
    }
    if headers.contains_key(ORIGIN) {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }
    let version_ok = headers
        .get("mcp-protocol-version")
        .is_none_or(|v| v.to_str().is_ok_and(|v| SUPPORTED_VERSIONS.contains(&v)));
    if !version_ok {
        return error(StatusCode::BAD_REQUEST, "unsupported protocol version");
    }
    if method != Method::POST {
        return (StatusCode::METHOD_NOT_ALLOWED, [(ALLOW, "POST")]).into_response();
    }
    let Ok(body) = to_bytes(body, BODY_LIMIT).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
    };
    match parse(&body) {
        Err((code, message)) => rpc_error(StatusCode::BAD_REQUEST, &Value::Null, code, message),
        Ok(Message::Notification) => StatusCode::ACCEPTED.into_response(),
        Ok(Message::Request { id, method }) => match method.as_str() {
            "ping" => reply(&id, &json!({})),
            _ => rpc_error(StatusCode::OK, &id, -32601, "method not found"),
        },
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("Bearer").then_some(token)
}

fn refused() -> Response {
    let mut res = error(StatusCode::UNAUTHORIZED, "invalid access token");
    res.headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    res
}

/// A missing `id` makes a notification; `"id":null` is still a request. The server sends no
/// requests, so a message without `method` (a client response) is invalid.
fn parse(body: &[u8]) -> Result<Message, (i64, &'static str)> {
    const INVALID: (i64, &str) = (-32600, "invalid request");
    let value: Value = serde_json::from_slice(body).map_err(|_| (-32700, "parse error"))?;
    let Value::Object(mut message) = value else {
        return Err(INVALID);
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(INVALID);
    }
    let id = message.remove("id");
    if id
        .as_ref()
        .is_some_and(|id| !matches!(id, Value::Null | Value::String(_) | Value::Number(_)))
    {
        return Err(INVALID);
    }
    let Some(Value::String(method)) = message.remove("method") else {
        return Err(INVALID);
    };
    if message
        .get("params")
        .is_some_and(|p| !matches!(p, Value::Object(_) | Value::Array(_)))
    {
        return Err(INVALID);
    }
    Ok(id.map_or(Message::Notification, |id| Message::Request { id, method }))
}

fn reply(id: &Value, result: &Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_error(status: StatusCode, id: &Value, code: i64, message: &str) -> Response {
    let body = json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}});
    (status, Json(body)).into_response()
}
