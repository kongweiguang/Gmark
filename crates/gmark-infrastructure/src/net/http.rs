// @author kongweiguang

//! Bounded blocking HTTP transport for remote image loading.
//!
//! Enforces strict safety invariants independent of GPUI:
//! - HTTP/HTTPS only with no embedded URL credentials;
//! - at most 5 redirects, each re-validated against the same URL policy;
//! - 3s connect timeout and 15s total request timeout;
//! - at most 6 concurrent in-flight requests process-wide;
//! - `Cookie`, `Authorization`, and `Referer` headers stripped on every request;
//! - 20 MiB hard response body cap checked both from `Content-Length` and incrementally.

use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, CACHE_CONTROL, COOKIE, HeaderMap, HeaderName,
    HeaderValue, PRAGMA, REFERER, USER_AGENT,
};

/// Default browser-like `User-Agent` used when fetching remote Markdown images.
pub const DEFAULT_IMAGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36";
/// Default `Accept` header advertised for remote image fetches.
pub const DEFAULT_IMAGE_ACCEPT: &str =
    "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
/// Default `Accept-Language` header advertised for remote image fetches.
pub const DEFAULT_ACCEPT_LANGUAGE: &str = "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7";
/// Default cache directive discouraging stale proxy responses.
pub const DEFAULT_CACHE_CONTROL: &str = "no-cache";
/// Connect timeout for remote image requests.
pub const REMOTE_IMAGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Total end-to-end timeout for remote image requests.
pub const REMOTE_IMAGE_TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum number of HTTP redirects followed per image fetch.
pub const REMOTE_IMAGE_MAX_REDIRECTS: usize = 5;
/// Hard upper bound on a single remote image response body (20 MiB).
pub const REMOTE_IMAGE_MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;
/// Process-wide cap on concurrent remote image downloads.
pub const REMOTE_IMAGE_MAX_CONCURRENT_REQUESTS: usize = 6;

static REMOTE_IMAGE_REQUEST_LIMITER: OnceLock<Arc<ImageRequestLimiter>> = OnceLock::new();

struct ImageRequestLimiter {
    available: Mutex<usize>,
    wake: Condvar,
}

struct ImageRequestPermit {
    limiter: Arc<ImageRequestLimiter>,
}

impl ImageRequestLimiter {
    fn acquire(self: &Arc<Self>) -> ImageRequestPermit {
        let mut available = match self.available.lock() {
            Ok(available) => available,
            Err(poisoned) => poisoned.into_inner(),
        };
        while *available == 0 {
            available = match self.wake.wait(available) {
                Ok(available) => available,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        *available -= 1;
        ImageRequestPermit {
            limiter: Arc::clone(self),
        }
    }
}

impl Drop for ImageRequestPermit {
    fn drop(&mut self) {
        let mut available = match self.limiter.available.lock() {
            Ok(available) => available,
            Err(poisoned) => poisoned.into_inner(),
        };
        *available = available
            .saturating_add(1)
            .min(REMOTE_IMAGE_MAX_CONCURRENT_REQUESTS);
        self.limiter.wake.notify_one();
    }
}

fn remote_image_request_limiter() -> Arc<ImageRequestLimiter> {
    REMOTE_IMAGE_REQUEST_LIMITER
        .get_or_init(|| {
            Arc::new(ImageRequestLimiter {
                available: Mutex::new(REMOTE_IMAGE_MAX_CONCURRENT_REQUESTS),
                wake: Condvar::new(),
            })
        })
        .clone()
}

/// Returns whether `source` is a valid credential-free HTTP(S) image URL.
pub fn is_remote_image_source(source: &str) -> bool {
    parse_remote_http_url(source).is_ok()
}

/// Parses and validates a remote HTTP(S) URL, rejecting non-HTTP schemes and credentials.
pub fn parse_remote_http_url(source: &str) -> anyhow::Result<reqwest::Url> {
    let url = reqwest::Url::parse(source)
        .map_err(|error| anyhow::anyhow!("invalid remote image URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        anyhow::bail!("remote image requests require an HTTP(S) URL");
    }
    if !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("remote image URLs must not include credentials");
    }
    Ok(url)
}

/// Completed HTTP response returned by [`RemoteImageTransport::execute_blocking`].
#[derive(Clone, Debug)]
pub struct RemoteHttpResponse {
    pub status: reqwest::StatusCode,
    pub version: reqwest::Version,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Pure-Rust reqwest blocking transport used behind the shell's GPUI `HttpClient` bridge.
#[derive(Clone)]
pub struct RemoteImageTransport {
    client: reqwest::blocking::Client,
    user_agent: HeaderValue,
    default_headers: HeaderMap,
}

impl RemoteImageTransport {
    /// Constructs a new remote image transport with enforced timeouts and redirect limits.
    pub fn new(user_agent: &str) -> anyhow::Result<Self> {
        let default_headers = default_image_request_headers(user_agent)?;
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(REMOTE_IMAGE_CONNECT_TIMEOUT)
            .timeout(REMOTE_IMAGE_TOTAL_TIMEOUT)
            .redirect(remote_image_redirect_policy())
            .referer(false)
            .user_agent(user_agent)
            .default_headers(default_headers.clone())
            .build()?;
        Ok(Self {
            client,
            user_agent: HeaderValue::from_str(user_agent)?,
            default_headers,
        })
    }

    /// Returns the configured default `User-Agent` header value.
    pub fn user_agent(&self) -> &HeaderValue {
        &self.user_agent
    }

    /// Executes one bounded, credential-stripped HTTP(S) request under the global
    /// concurrency limiter and 20 MiB incremental response cap.
    pub fn execute_blocking(
        &self,
        method: reqwest::Method,
        uri: &str,
        request_headers: &HeaderMap,
        body_bytes: Vec<u8>,
    ) -> anyhow::Result<RemoteHttpResponse> {
        let url = parse_remote_http_url(uri)?;
        let _permit = remote_image_request_limiter().acquire();

        let mut builder = apply_missing_default_headers(
            self.client.request(method, url),
            request_headers,
            &self.default_headers,
        );
        if !body_bytes.is_empty() {
            builder = builder.body(body_bytes);
        }

        let response = builder.send()?;
        let status = response.status();
        let version = response.version();
        let headers = response.headers().clone();
        let body = read_response_body(response)?;
        Ok(RemoteHttpResponse {
            status,
            version,
            headers,
            body,
        })
    }
}

fn remote_image_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= REMOTE_IMAGE_MAX_REDIRECTS {
            return attempt.error(anyhow::anyhow!(
                "remote image redirect limit exceeded (maximum {REMOTE_IMAGE_MAX_REDIRECTS})"
            ));
        }
        if let Err(error) = parse_remote_http_url(attempt.url().as_str()) {
            return attempt.error(error);
        }
        attempt.follow()
    })
}

fn read_response_body(mut response: reqwest::blocking::Response) -> anyhow::Result<Vec<u8>> {
    let content_length = response.content_length();
    read_limited_body(&mut response, content_length)
}

/// Reads an HTTP response body incrementally up to [`REMOTE_IMAGE_MAX_RESPONSE_BYTES`].
///
/// Rejects both oversized `Content-Length` declarations up front and chunked/streaming
/// bodies that exceed 20 MiB while reading.
pub fn read_limited_body<R: Read>(
    mut reader: R,
    content_length: Option<u64>,
) -> anyhow::Result<Vec<u8>> {
    if content_length.is_some_and(|length| length > REMOTE_IMAGE_MAX_RESPONSE_BYTES as u64) {
        anyhow::bail!(
            "remote image response body exceeds the {} MiB limit",
            REMOTE_IMAGE_MAX_RESPONSE_BYTES / (1024 * 1024)
        );
    }

    let capacity = content_length
        .map(|length| length.min(REMOTE_IMAGE_MAX_RESPONSE_BYTES as u64) as usize)
        .unwrap_or_default();
    let mut bytes = Vec::with_capacity(capacity);
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            break;
        }

        let next_len = bytes
            .len()
            .checked_add(read)
            .ok_or_else(|| anyhow::anyhow!("remote image response body size overflowed"))?;
        if next_len > REMOTE_IMAGE_MAX_RESPONSE_BYTES {
            anyhow::bail!(
                "remote image response body exceeds the {} MiB limit",
                REMOTE_IMAGE_MAX_RESPONSE_BYTES / (1024 * 1024)
            );
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(bytes)
}

/// Builds the browser-like default header set without transport-managed headers.
pub fn default_image_request_headers(user_agent: &str) -> anyhow::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_str(user_agent)?);
    headers.insert(ACCEPT, HeaderValue::from_static(DEFAULT_IMAGE_ACCEPT));
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(DEFAULT_ACCEPT_LANGUAGE),
    );
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(DEFAULT_CACHE_CONTROL),
    );
    headers.insert(PRAGMA, HeaderValue::from_static(DEFAULT_CACHE_CONTROL));
    Ok(headers)
}

/// Strips `Cookie`, `Authorization`, and `Referer` headers and fills missing defaults.
pub fn apply_missing_default_headers(
    builder: reqwest::blocking::RequestBuilder,
    request_headers: &HeaderMap,
    default_headers: &HeaderMap,
) -> reqwest::blocking::RequestBuilder {
    let mut headers = request_headers.clone();
    for name in [COOKIE, AUTHORIZATION, REFERER] {
        headers.remove(name);
    }
    for (name, value) in default_headers {
        if !is_restricted_image_request_header(name) && !headers.contains_key(name) {
            headers.insert(name.clone(), value.clone());
        }
    }
    builder.headers(headers)
}

fn is_restricted_image_request_header(name: &HeaderName) -> bool {
    name == COOKIE || name == AUTHORIZATION || name == REFERER
}
