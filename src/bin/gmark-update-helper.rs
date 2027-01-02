// @author kongweiguang

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

//! Thin GUI-free update helper delegating transactional apply work to `kong-updater-apply`.

use std::process::ExitCode;

use kong_updater::ReleaseUrlPolicy;
use kong_updater_apply::{HelperCliConfig, WindowsInnoOptions, run_helper_cli};

fn main() -> ExitCode {
    let key = option_env!("GMARK_UPDATE_PUBLIC_KEY_BASE64").unwrap_or_default();
    let policy = ReleaseUrlPolicy::https_any()
        .with_allowed_hosts(["github.com", "raw.giteeusercontent.com"])
        .with_required_path_prefix("/kongweiguang/gmark/")
        .allow_loopback_http(cfg!(feature = "updater-e2e"));
    let config = HelperCliConfig::new("Gmark", key)
        .url_policy(policy)
        .windows_inno(WindowsInnoOptions::default())
        .macos_bundle_id("com.kongweiguang.gmark");
    ExitCode::from(run_helper_cli(&config) as u8)
}
