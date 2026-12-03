// @author kongweiguang

//! Background `OpenRouter` preparation and UI-thread installation for workbench windows.

use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_media::MediaRouteOpenResult;
use gmark_plugin_source::SourcePluginFactory;
use gmark_workbench::DocumentOpenRequest;

use crate::composition::DesktopComposition;

pub(super) const FILE_OPEN_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
pub(super) struct OpenCancellation {
    cancelled: Arc<AtomicBool>,
}

impl OpenCancellation {
    fn check(&self) -> anyhow::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(anyhow::anyhow!("file open request was cancelled"))
        } else {
            Ok(())
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// 后台经 `OpenRouter` 完成探测和单飞租约准备后的不可变载荷。
///
/// 保持 `outcome` 及其持有的 `DocumentLease` 存活直至主线程完成 `Workbench` 挂载，
/// 确保零重复读盘与零重复文件监视器。
pub(super) struct PreparedFileOpen {
    pub(super) path: PathBuf,
    pub(super) outcome: OpenRouteOutcome,
}

/// 在后台线程通过唯一 `OpenRouter` 执行格式解析、64 KiB 探测与单飞租约打开。
pub(super) fn prepare_file_open(
    router: Arc<OpenRouter>,
    path: PathBuf,
    loading: LoadingPolicy,
    cancellation: OpenCancellation,
) -> anyhow::Result<PreparedFileOpen> {
    cancellation.check()?;
    let outcome = router.prepare_open_for(OpenEntryPoint::NewWindow, &path, loading);
    cancellation.check()?;
    Ok(PreparedFileOpen { path, outcome })
}

/// 将后台准备完成的单个 `OpenRouteOutcome` 挂载到目标 `Workbench` 窗口的焦点窗格。
///
/// 保持 `outcome` 及其持有的 `DocumentLease` 存活直至插件工厂完成租约复用，避免零租约回收与重复读盘。
pub(super) fn mount_prepared_file_outcome(
    wb: &mut Workbench,
    outcome: OpenRouteOutcome,
    wire_composition: &DesktopComposition,
    loading: LoadingPolicy,
    window: &mut Window,
    cx: &mut gpui::Context<Workbench>,
) {
    let weak_wb = cx.entity().downgrade();
    match outcome {
        OpenRouteOutcome::Markdown(route) => {
            let mut request = DocumentOpenRequest::for_path(
                route.format_id.clone(),
                route.open.file_path.clone(),
                OpenEntryPoint::NewWindow,
            );
            request.initial_view = Some(route.plan.initial_view.clone());
            let _ = wb.open_document(request, None, window, cx);
            // 保持 `route` 在 `open_document` 完成后再释放，确保 `DocumentService` 命中 Reused。
            drop(route);
        }
        OpenRouteOutcome::StructuredOrSource(route) => {
            let mut request = DocumentOpenRequest::for_path(
                route.format_id.clone(),
                route.open.file_path.clone(),
                OpenEntryPoint::NewWindow,
            );
            request.initial_view = Some(route.plan.initial_view.clone());
            let _ = wb.open_document(request, None, window, cx);
            drop(route);
        }
        OpenRouteOutcome::Paged(route) => {
            let request = DocumentOpenRequest::for_path(
                FormatId::PLAIN_TEXT,
                route.open.file_path.clone(),
                OpenEntryPoint::NewWindow,
            );
            let source_factory = SourcePluginFactory::new(
                wire_composition.source_open_options_for(weak_wb, loading),
            );
            if let Ok(item) = source_factory.create_paged_fallback_item(request, cx) {
                let _ = wb.open_item_in_focused_pane(item.into_any(), cx);
            }
            drop(route);
        }
        OpenRouteOutcome::Pdf(route) => {
            let mut request = DocumentOpenRequest::for_path(
                route.format_id.clone(),
                route.path.clone(),
                OpenEntryPoint::NewWindow,
            );
            request.initial_view = Some(route.plan.initial_view.clone());
            let _ = wb.open_document(request, None, window, cx);
        }
        media_or_failure @ (OpenRouteOutcome::Svg(_)
        | OpenRouteOutcome::Image(_)
        | OpenRouteOutcome::Unsupported { .. }
        | OpenRouteOutcome::Failed { .. }) => {
            let media_factory = wire_composition.media_factory_for(weak_wb, loading);
            if let MediaRouteOpenResult::Opened(item) =
                media_factory.open_from_route(media_or_failure, None, None, cx)
            {
                let _ = wb.open_item_in_focused_pane(item.into_any_item(), cx);
            }
        }
    }
}

/// 在 GPUI 主线程消费 `OpenRouteOutcome` 并挂载至新建 `Workbench` 窗口。
///
/// 返回 `Ok(true)` 表示文档正常打开（应记入最近文件），`Ok(false)` 表示以失败占位页打开。
pub(super) fn install_prepared_file_open(
    cx: &mut App,
    prepared: PreparedFileOpen,
    loading: LoadingPolicy,
) -> anyhow::Result<bool> {
    let PreparedFileOpen { path, outcome } = prepared;
    let composition = DesktopComposition::ensure(cx);
    let title = super::open::window_title(Some(&path));
    let options = super::open::window_options_for(cx, title, None);

    let succeeded = !matches!(
        outcome,
        OpenRouteOutcome::Unsupported { .. } | OpenRouteOutcome::Failed { .. }
    );

    let wire_composition = composition.clone();
    let handle =
        composition.open_workbench_window(cx, options, loading, move |wb, window, cx| {
            mount_prepared_file_outcome(wb, outcome, &wire_composition, loading, window, cx);
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(succeeded)
}
