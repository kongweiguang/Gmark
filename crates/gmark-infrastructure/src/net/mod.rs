// @author kongweiguang

//! Pure-Rust HTTP transport and update download infrastructure.

pub mod http;
pub mod update;
pub mod update_v2;

pub use http::{
    DEFAULT_ACCEPT_LANGUAGE, DEFAULT_CACHE_CONTROL, DEFAULT_IMAGE_ACCEPT, DEFAULT_IMAGE_USER_AGENT,
    REMOTE_IMAGE_MAX_CONCURRENT_REQUESTS, REMOTE_IMAGE_MAX_REDIRECTS,
    REMOTE_IMAGE_MAX_RESPONSE_BYTES, RemoteHttpResponse, RemoteImageTransport,
    apply_missing_default_headers, default_image_request_headers, is_remote_image_source,
    parse_remote_http_url, read_limited_body,
};
