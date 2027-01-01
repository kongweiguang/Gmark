// @author kongweiguang

//! Thin GPUI `HttpClient` bridge owning remote-image HTTP transport and re-exporting `gmark_updater::transport`.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

pub(crate) mod http;

use futures::AsyncReadExt;
use futures::FutureExt;
use futures::channel::oneshot;
use gpui::App;
use gpui::http_client::{self, AsyncBody, HttpClient};
use http::{DEFAULT_IMAGE_USER_AGENT, RemoteImageTransport};
use reqwest::header::HeaderValue;

pub(crate) use gmark_updater::transport as update_v2;

/// 有界后台图片 HTTP 工作线程上限，避免长文档并发大量外链图片时无限创建 OS 线程。
const MAX_IMAGE_HTTP_WORKERS: usize = 8;
/// 等待队列硬上限：超出后快速失败而非无界堆积请求内存。
const MAX_PENDING_IMAGE_REQUESTS: usize = 256;

type ImageHttpJob = Box<dyn FnOnce() + Send + 'static>;

/// 固定上限的共享 HTTP 图片工作线程池。
struct BoundedHttpPool {
    queue: Arc<(Mutex<VecDeque<ImageHttpJob>>, Condvar)>,
}

impl BoundedHttpPool {
    /// 创建共享有界工作线程池，线程按懒启动或固定池方式常驻复用。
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

    /// 尝试入队一个 HTTP 请求任务；队列已满时返回 `false` 以便调用方立即报错释放。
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
