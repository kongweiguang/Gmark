// @author kongweiguang

//! Thin GPUI `HttpClient` bridge delegating HTTP transport and updates to `gmark-infrastructure`.

use std::io;
use std::sync::Arc;

use futures::AsyncReadExt;
use futures::FutureExt;
use futures::channel::oneshot;
use gmark_infrastructure::net::{DEFAULT_IMAGE_USER_AGENT, RemoteImageTransport};
use gpui::App;
use gpui::http_client::{self, AsyncBody, HttpClient};
use reqwest::header::HeaderValue;

#[cfg(test)]
pub(crate) use gmark_infrastructure::net::update;
pub(crate) use gmark_infrastructure::net::{is_remote_image_source, update_v2};

/// Installs the bounded remote-image HTTP client onto the GPUI application context.
pub(crate) fn install_http_client(cx: &mut App) {
    match ReqwestTransportHttpClient::new(DEFAULT_IMAGE_USER_AGENT) {
        Ok(client) => cx.set_http_client(Arc::new(client)),
        Err(error) => eprintln!("failed to install HTTP client for image loading: {error}"),
    }
}

/// GPUI `HttpClient` bridge backed by [`RemoteImageTransport`].
struct ReqwestTransportHttpClient {
    transport: RemoteImageTransport,
}

impl ReqwestTransportHttpClient {
    fn new(user_agent: &str) -> anyhow::Result<Self> {
        Ok(Self {
            transport: RemoteImageTransport::new(user_agent)?,
        })
    }

    fn execute_request(
        transport: RemoteImageTransport,
        request: http_client::Request<AsyncBody>,
    ) -> anyhow::Result<http_client::Response<AsyncBody>> {
        let (parts, mut body) = request.into_parts();
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())?;
        let uri = parts.uri.to_string();
        let body_bytes = futures::executor::block_on(async move {
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            Ok::<Vec<u8>, io::Error>(bytes)
        })?;

        let response = transport.execute_blocking(method, &uri, &parts.headers, body_bytes)?;
        let mut response_builder = http_client::Response::builder()
            .status(response.status)
            .version(response.version);
        for (name, value) in &response.headers {
            response_builder = response_builder.header(name, value);
        }
        Ok(response_builder.body(AsyncBody::from(response.body))?)
    }
}

impl HttpClient for ReqwestTransportHttpClient {
    fn type_name(&self) -> &'static str {
        "gmark_reqwest_transport_http_client"
    }

    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(self.transport.user_agent())
    }

    fn send(
        &self,
        request: http_client::Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<http_client::Response<AsyncBody>>> {
        let transport = self.transport.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Self::execute_request(transport, request));
        });
        async move {
            rx.await
                .map_err(|_| anyhow::anyhow!("image HTTP worker dropped before responding"))?
        }
        .boxed()
    }

    fn proxy(&self) -> Option<&http_client::Url> {
        None
    }
}
