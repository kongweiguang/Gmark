// @author kongweiguang

use super::{
    DEFAULT_PNG_DEVICE_SCALE_FACTOR, cancellable_browser_work, export_runtime,
    launch_export_browser, png_device_metrics_params, shared_export_runtime,
};

/// BUG-044: PNG export defaults to 2.0 HiDPI scaling, rejects non-finite or out-of-range values, and reuses the shared Tokio runtime.
#[test]
fn png_metrics_default_to_hidpi_and_runtime_is_reused() -> anyhow::Result<()> {
    let default_metrics = png_device_metrics_params(DEFAULT_PNG_DEVICE_SCALE_FACTOR);
    assert!((default_metrics.device_scale_factor - 2.0).abs() < f64::EPSILON);
    assert!((png_device_metrics_params(f64::NAN).device_scale_factor - 2.0).abs() < f64::EPSILON);
    assert!((png_device_metrics_params(99.0).device_scale_factor - 4.0).abs() < f64::EPSILON);
    assert!((png_device_metrics_params(0.1).device_scale_factor - 0.5).abs() < f64::EPSILON);

    let first = shared_export_runtime("first runtime")?;
    let second = shared_export_runtime("second runtime")?;
    assert!(std::ptr::eq(first, second));
    Ok(())
}

/// Bounded waits share one deadline; a hung browser operation must return a timeout reason in a recognizable format.
#[test]
fn stalled_browser_work_times_out() -> anyhow::Result<()> {
    let runtime = export_runtime("gmark-timeout-test", "create timeout test runtime")?;
    let error = runtime
        .block_on(cancellable_browser_work(
            std::future::pending::<anyhow::Result<()>>(),
            &std::sync::atomic::AtomicBool::new(false),
            tokio::time::Instant::now() + std::time::Duration::from_millis(20),
            "PDF",
        ))
        .err()
        .ok_or_else(|| anyhow::anyhow!("stalled operation completed"))?;
    assert_eq!(
        error.to_string(),
        "PDF export timed out while waiting for Chromium"
    );
    Ok(())
}

/// Launch failure must preserve each candidate's path and reason, so a found-but-unusable browser is not misreported as uninstalled.
#[test]
fn failed_launch_reports_every_browser() -> anyhow::Result<()> {
    let root =
        std::env::temp_dir().join(format!("gmark-missing-browsers-{}", uuid::Uuid::new_v4()));
    let executables = [root.join("missing-chrome"), root.join("missing-edge")];
    let runtime = export_runtime("gmark-launch-test", "create launch test runtime")?;
    let error = runtime
        .block_on(launch_export_browser(
            "<p>test</p>",
            "PDF",
            &executables,
            &std::sync::atomic::AtomicBool::new(false),
            tokio::time::Instant::now() + std::time::Duration::from_secs(45),
        ))
        .err()
        .ok_or_else(|| anyhow::anyhow!("missing browsers unexpectedly launched"))?;
    let message = error.to_string();
    assert!(message.contains("PDF export"));
    assert!(message.contains("All detected browsers failed"));
    assert!(message.contains("missing-chrome"));
    assert!(message.contains("missing-edge"));
    assert!(!message.contains("Install Chrome"));
    Ok(())
}
