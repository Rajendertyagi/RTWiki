//! Bounded multipart reading (the shared reader both upload routes use).

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Request},
    http::{header, StatusCode},
};
use bytes::Bytes;
use http_body_util::Limited;

/// One multipart file part.
#[derive(Debug, Clone)]
pub struct MultipartFile {
    pub field_name: String,
    pub file_name: String,
    pub content_type: Option<String>,
    /// The part's payload as the multipart reader produced it: one shared
    /// buffer that later stages clone by refcount instead of copying.
    pub bytes: Bytes,
}

/// One multipart value: a text field or a file part.
#[derive(Debug, Clone)]
pub enum MultipartValue {
    Text(String),
    File(MultipartFile),
}

/// Every part of a multipart body, in submission order.
#[derive(Debug, Default)]
pub struct MultipartForm {
    values: Vec<(String, MultipartValue)>,
}

impl MultipartForm {
    /// The last value for a key: Hono's non-`all` `parseBody` overwrites.
    pub fn last_value(&self, name: &str) -> Option<&MultipartValue> {
        self.values
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    /// The last file under a key (non-`all` semantics).
    pub fn last_file(&self, name: &str) -> Option<&MultipartFile> {
        match self.last_value(name) {
            Some(MultipartValue::File(file)) => Some(file),
            _ => None,
        }
    }

    /// Every file under a key, in submission order (`all: true` semantics).
    pub fn files(&self, name: &str) -> Vec<&MultipartFile> {
        self.values
            .iter()
            .filter(|(key, _)| key == name)
            .filter_map(|(_, value)| match value {
                MultipartValue::File(file) => Some(file),
                MultipartValue::Text(_) => None,
            })
            .collect()
    }

    /// The first text value under a key (`firstString` over Hono's all-mode
    /// array: the first occurrence decides, and a file there yields nothing).
    pub fn first_text(&self, name: &str) -> Option<String> {
        match self.values.iter().find(|(key, _)| key == name) {
            Some((_, MultipartValue::Text(text))) => Some(text.clone()),
            _ => None,
        }
    }

    /// The last text value under a key (non-`all` semantics).
    pub fn last_text(&self, name: &str) -> Option<String> {
        match self.last_value(name) {
            Some(MultipartValue::Text(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// Why a multipart read stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartReadError {
    /// The body exceeds the route's byte ceiling (checked before buffering,
    /// then enforced while the body streams).
    TooLarge,
    /// The route requires `multipart/form-data`.
    WrongMediaType,
    /// The multipart body could not be parsed (boundary/headers).
    Malformed,
    /// The body stream itself failed for a reason other than the byte
    /// ceiling (aborted upload, malformed chunked encoding, truncated part).
    BodyMalformed,
}

/// Whether a route checks the media type before parsing (the import family
/// does; the attachment upload route does not, exactly as Bun).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartPolicy {
    ParseOnlyMultipart,
    RequireMultipart,
}

/// The import family's answer for a failed multipart read
/// (`importMultipartErrorResponse`): 413 and 415 keep their exact bodies, a
/// multipart parse failure is the 500 Bun's uncaught `formData()` throw
/// produces, and a body stream failure is a 400 (the client sent a broken
/// body; it is not the server's fault and not the size limit).
pub fn import_multipart_error_response(err: MultipartReadError) -> axum::response::Response {
    use crate::core::error::{internal_error_response, json_error_with_code};
    use axum::http::StatusCode;
    match err {
        MultipartReadError::TooLarge => json_error_with_code(
            StatusCode::PAYLOAD_TOO_LARGE,
            "That file is too large",
            "too_large",
        ),
        MultipartReadError::WrongMediaType => json_error_with_code(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "This endpoint accepts a multipart file upload.",
            "wrong_media_type",
        ),
        MultipartReadError::Malformed => internal_error_response(),
        MultipartReadError::BodyMalformed => json_error_with_code(
            StatusCode::BAD_REQUEST,
            "The request body could not be read.",
            "invalid_field",
        ),
    }
}

/// JS `parseInt(raw, 10)`: leading whitespace, optional sign, digit prefix;
/// `None` is `NaN` (every comparison against it is false).
fn parse_int_js(raw: &str) -> Option<f64> {
    let trimmed = raw.trim_start();
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1.0f64;
    if let Some(first) = chars.peek() {
        match first {
            '+' => {
                chars.next();
            }
            '-' => {
                sign = -1.0;
                chars.next();
            }
            _ => {}
        }
    }
    let mut digits = String::new();
    while let Some(ch) = chars.peek() {
        if ch.is_ascii_digit() {
            digits.push(*ch);
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok().map(|value| sign * value)
}

/// Whether the error chain carries the body-length limit. The `Limited`
/// wrapper is ours, and axum's own status mapping only unwraps one error
/// layer, so the chain is walked here instead of trusting `status()` alone.
fn is_length_limit(err: &axum::extract::multipart::MultipartError) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(error) = current {
        if error
            .downcast_ref::<http_body_util::LengthLimitError>()
            .is_some()
        {
            return true;
        }
        current = error.source();
    }
    false
}

/// A failed multipart read is a 413 only when the byte ceiling stopped it;
/// every other stream error is the request body's fault, not the server's.
fn map_multipart_error(err: &axum::extract::multipart::MultipartError) -> MultipartReadError {
    if err.status() == StatusCode::PAYLOAD_TOO_LARGE || is_length_limit(err) {
        MultipartReadError::TooLarge
    } else {
        MultipartReadError::BodyMalformed
    }
}

/// Reads a multipart body under Bun's exact `bodyLimit` semantics:
///
/// 1. when a `Content-Length` is present and there is no
///    `Transfer-Encoding`, `parseInt(content-length) > max` refuses
///    **before** the body is read;
/// 2. otherwise the body streams through a [`Limited`] wrapper with the same
///    ceiling and is refused the moment it crosses `max` (never buffered past
///    it);
/// 3. only then is the media type considered and the form parsed.
///
/// The body is consumed by axum's multipart reader directly over the limited
/// stream, so no second multipart parser is introduced and no whole-body copy
/// is made: each part is buffered once, as the reader produces it.
pub async fn read_multipart_with_limit(
    req: Request,
    max_bytes: usize,
    policy: MultipartPolicy,
) -> Result<MultipartForm, MultipartReadError> {
    let headers = req.headers().clone();
    let has_transfer_encoding = headers.contains_key(header::TRANSFER_ENCODING);
    if !has_transfer_encoding {
        if let Some(raw) = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
        {
            if let Some(declared) = parse_int_js(raw) {
                if declared > max_bytes as f64 {
                    return Err(MultipartReadError::TooLarge);
                }
            }
        }
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let essence = content_type
        .as_deref()
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if essence != "multipart/form-data" {
        // Bun's import routes test `startsWith('multipart/form-data')`; a body
        // whose media type merely starts with it reaches Hono's parseBody,
        // which returns {} for anything that is not exactly multipart.
        if policy == MultipartPolicy::RequireMultipart
            && !essence.starts_with("multipart/form-data")
        {
            return Err(MultipartReadError::WrongMediaType);
        }
        // Hono's parseBody returns {} for any other media type; the route then
        // reports the missing file.
        return Ok(MultipartForm::default());
    }

    let (mut parts, body) = req.into_parts();
    // The Multipart extractor would wrap the body in its own 2 MiB default
    // limit; the ceiling is the Limited wrapper below, applied once.
    parts.extensions.insert(DefaultBodyLimit::disable());
    let bounded = Limited::new(body, max_bytes);
    let mut multipart = Multipart::from_request(Request::from_parts(parts, Body::new(bounded)), &())
        .await
        .map_err(|_| MultipartReadError::Malformed)?;
    let mut form = MultipartForm::default();
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => return Err(map_multipart_error(&err)),
        };
        let field_name = field.name().unwrap_or("").to_string();
        let file_name = field.file_name().map(str::to_string);
        let content_type = field.content_type().map(str::to_string);
        let data = match field.bytes().await {
            Ok(data) => data,
            Err(err) => return Err(map_multipart_error(&err)),
        };
        match file_name {
            Some(file_name) => form.values.push((
                field_name.clone(),
                MultipartValue::File(MultipartFile {
                    field_name,
                    file_name,
                    // FormData's File.type is "" when the part declares no
                    // Content-Type; the ingest hint logic keys on that empty
                    // string exactly as Bun's `file.type` does.
                    content_type: Some(content_type.unwrap_or_default()),
                    bytes: data,
                }),
            )),
            None => form.values.push((
                field_name,
                MultipartValue::Text(String::from_utf8_lossy(&data).into_owned()),
            )),
        }
    }
    Ok(form)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Request;

    const BOUNDARY: &str = "round-c-boundary";

    fn multipart_body(parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, filename, bytes) in parts {
            body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
            match filename {
                Some(filename) => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: text/plain\r\n\r\n").as_bytes(),
                ),
                None => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        body
    }

    fn request(body: Vec<u8>) -> Request {
        Request::builder()
            .method("POST")
            .header("content-type", format!("multipart/form-data; boundary={BOUNDARY}"))
            .body(Body::from(body))
            .expect("request")
    }

    #[tokio::test]
    async fn file_parts_keep_the_bytes_buffer_without_a_copy() {
        let payload: &[u8] = b"exact payload bytes";
        let form = read_multipart_with_limit(
            request(multipart_body(&[("file", Some("x.bin"), payload)])),
            1024 * 1024,
            MultipartPolicy::RequireMultipart,
        )
        .await
        .expect("read");
        let file = form.last_file("file").expect("file");
        assert_eq!(&file.bytes[..], payload);
    }

    #[tokio::test]
    async fn a_streamed_body_past_the_ceiling_is_too_large() {
        // No Content-Length header: the limit is enforced while the body
        // streams, not by the fast header check.
        let body = multipart_body(&[("file", Some("x.bin"), &[7u8; 4096])]);
        let err = read_multipart_with_limit(request(body), 64, MultipartPolicy::RequireMultipart)
            .await
            .expect_err("over the ceiling");
        assert_eq!(err, MultipartReadError::TooLarge);
    }

    #[tokio::test]
    async fn a_truncated_body_is_a_body_error_not_too_large() {
        // A valid start, no closing boundary: the reader fails mid-field.
        let body = b"--round-c-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"x\"\r\n\r\npartial".to_vec();
        let err = read_multipart_with_limit(request(body), 1024 * 1024, MultipartPolicy::RequireMultipart)
            .await
            .expect_err("truncated");
        assert_eq!(err, MultipartReadError::BodyMalformed);
    }

    #[tokio::test]
    async fn text_fields_are_decoded_and_non_multipart_is_empty() {
        let form = read_multipart_with_limit(
            request(multipart_body(&[("title", None, b"hello")])),
            1024,
            MultipartPolicy::RequireMultipart,
        )
        .await
        .expect("read");
        assert_eq!(form.last_text("title"), Some("hello".to_string()));

        // ParseOnlyMultipart (the attachment route) accepts any media type and
        // yields the empty form Hono's parseBody would.
        let req = Request::builder()
            .method("POST")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .expect("request");
        let form = read_multipart_with_limit(req, 1024, MultipartPolicy::ParseOnlyMultipart)
            .await
            .expect("read");
        assert!(form.last_file("file").is_none());
    }
}
