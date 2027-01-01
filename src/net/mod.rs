// @author kongweiguang

//! Thin GPUI `HttpClient` bridge delegating HTTP transport and updates to `gmark-infrastructure`.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use futures::AsyncReadExt;
use futures::FutureExt;
use futures::channel::oneshot;
use gmark_infrastructure::net::{DEFAULT_IMAGE_USER_AGENT, RemoteImageTransport};
use gpui::App;
use gpui::http_client::{self, AsyncBody, HttpClient};
use reqwest::header::HeaderValue;

pub(crate) use gmark_infrastructure::net::update_v2;

/// There is a limit on the number of HTTP worker threads for background processing. This prevents infinite creation of OS threads when dealing with large documents containing numerous external links.
const MAX_IMAGE_HTTP_WORKERS: usize = 8;
/// Maximum hard limit on waiting queues: Once this limit is reached, requests will fail quickly instead of being stored indefinitely in memory.
const MAX_PENDING_IMAGE_REQUESTS: usize = 256;

type ImageHttpJob = Box<dyn FnOnce() + Send + 'static>;

/// A shared HTTP image processing thread pool with a fixed maximum number of threads.
struct BoundedHttpPool {
    queue: Arc<(Mutex<VecDeque<ImageHttpJob>>, Condvar)>,
}

impl BoundedHttpPool {
    /// Create a shared bounded worker thread pool, where threads are reused in a lazy startup or fixed-pool manner.
    fn new(workers: usize) -> Self {
        let queue = Arc::new((Mutex::new(VecDeque::<ImageHttpJob>::new()), Condvar::new()));
        for index in 0..workers.max(1) {
            let shared = Arc::clone(&queue);
            let _ = thread::Builder::new()
                .name(format!("gmark-image-http-{index}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let (lock, cvar) = &*shared;
                            let mut guard =
                                lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            while guard.is_empty() {
                                guard = cvar
                                    .wait(guard)
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                            }
                            guard.pop_front()
                        };
                        if let Some(job) = job {
                            job();
                        }
                    }
                });
        }
        Self { queue }
    }

    /// Attempt to add an HTTP request task to the queue. If the queue is already full, return `false` so that the caller can immediately report an error and release the task from the queue.
    fn try_submit(&self, job: ImageHttpJob) -> bool {
        let (lock, cvar) = &*self.queue;
        let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() >= MAX_PENDING_IMAGE_REQUESTS {
            return false;
        }
        guard.push_back(job);
        cvar.notify_one();
        true
    }
}

/// Installs the bounded remote-image HTTP client onto the GPUI application context.
pub(crate) fn install_http_client(cx: &mut App) {
    match ReqwestTransportHttpClient::new(DEFAULT_IMAGE_USER_AGENT) {
        Ok(client) => cx.set_http_client(Arc::new(client)),
        Err(error) => eprintln!("failed to install HTTP client for image loading: {error}"),
    }
}

/// GPUI `HttpClient` bridge backed by [`RemoteImageTransport`] and a bounded worker pool.
struct ReqwestTransportHttpClient {
    transport: RemoteImageTransport,
    pool: BoundedHttpPool,
}

impl ReqwestTransportHttpClient {
    fn new(user_agent: &str) -> anyhow::Result<Self> {
        Ok(Self {
            transport: RemoteImageTransport::new(user_agent)?,
            pool: BoundedHttpPool::new(MAX_IMAGE_HTTP_WORKERS),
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
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(self.transport.user_agent())
    }

    fn send(
        &self,
        request: http_client::Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<http_client::Response<AsyncBody>>> {
        let transport = self.transport.clone();
        let (tx, rx) = oneshot::channel();
        let accepted = self.pool.try_submit(Box::new(move || {
            let _ = tx.send(Self::execute_request(transport, request));
        }));
        async move {
            if !accepted {
                anyhow::bail!("image HTTP request queue is full ({MAX_PENDING_IMAGE_REQUESTS})");
            }
            rx.await
                .map_err(|_| anyhow::anyhow!("image HTTP worker dropped before responding"))?
        }
        .boxed()
    }

    fn proxy(&self) -> Option<&http_client::Url> {
        None
    }
}
