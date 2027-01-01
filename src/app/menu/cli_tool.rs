// @author kongweiguang

//! macOS command-line tool installation actions.

use super::*;

#[cfg(target_os = "macos")]
/// Determine whether the current UI language is Simplified Chinese, ensuring the macOS CLI install dialog follows the application language instead of hardcoded English.
fn is_chinese_ui(cx: &App) -> bool {
    cx.global::<I18nManager>()
        .current_language_id()
        .to_ascii_lowercase()
        .starts_with("zh")
}

#[cfg(target_os = "macos")]
/// Install from an app bundle so the command points to the bundled executable.
///
/// Execute the `osascript` privileged command on a background thread, avoiding freezing the GPUI main thread while waiting for the administrator password popup;
/// ensure `/usr/local/bin` exists before installing, for compatibility with fresh Apple Silicon macOS environments.
pub(crate) fn install_cli_tool(cx: &mut App) {
    use std::process::Command;

    const BIN_DIR: &str = "/usr/local/bin";
    const BIN_LINK: &str = "/usr/local/bin/gmark";

    let zh = is_chinese_ui(cx);
    let current_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            let detail = if zh {
                format!("无法获取当前可执行文件路径：{err}")
            } else {
                format!("Failed to get executable path: {err}")
            };
            show_install_cli_error(cx, &detail);
            return;
        }
    };

    // Only allow from a portable .app bundle (e.g. drag-installed to /Applications)
    if !current_exe
        .to_string_lossy()
        .contains(".app/Contents/MacOS/")
    {
        let detail = if zh {
            "安装命令行工具需要从 .app 应用包运行 Gmark。\n\n请先从 DMG 将 Gmark.app 拖入「应用程序」文件夹后打开再试。"
        } else {
            "Command-line tool installation requires running from a .app bundle.\n\n\
             Please drag Gmark.app from the DMG into Applications and launch it from there."
        };
        show_install_cli_error(cx, detail);
        return;
    }

    let exe_path = applescript_string_literal(&current_exe.to_string_lossy());
    let bin_dir = applescript_string_literal(BIN_DIR);
    let link_path = applescript_string_literal(BIN_LINK);
    let script = format!(
        r#"set exePath to {exe_path}
set binDir to {bin_dir}
set linkPath to {link_path}
do shell script "mkdir -p " & quoted form of binDir & " && rm -f " & quoted form of linkPath & " && ln -s " & quoted form of exePath & space & quoted form of linkPath with administrator privileges"#
    );

    let active_window = primary_window(cx);
    cx.spawn(async move |cx| {
        let output = cx
            .background_spawn(async move { Command::new("osascript").arg("-e").arg(&script).output() })
            .await;
        cx.update(move |cx| {
            let strings = cx.global::<I18nManager>().strings().clone();
            match output {
                Ok(output) if output.status.success() => {
                    let (title, detail) = if zh {
                        (
                            "命令行工具已安装",
                            format!(
                                "安装成功！现在可以在终端中使用 `gmark` 命令：\n\n\
                                 gmark README.md\n\
                                 gmark file1.md file2.md\n\n\
                                 链接位置：{BIN_LINK}\n\n\
                                 提示：移动或删除 Gmark.app 后，可在此菜单重新安装或卸载链接。"
                            ),
                        )
                    } else {
                        (
                            "CLI Command Installed",
                            format!(
                                "Successfully installed! You can now use 'gmark' from the terminal:\n\n\
                                 gmark README.md\n\
                                 gmark file1.md file2.md\n\n\
                                 Location: {BIN_LINK}\n\n\
                                 Note: If you move or delete Gmark.app, reinstall or uninstall the link from this menu."
                            ),
                        )
                    };
                    if let Some(window) = active_window.or_else(|| primary_window(cx)) {
                        let ok = strings.info_dialog_ok.clone();
                        let _ = window.update(cx, |_view, window, cx| {
                            let _ = window.prompt(
                                PromptLevel::Info,
                                title,
                                Some(&detail),
                                &[ok.as_str()],
                                cx,
                            );
                        });
                    }
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                    let cancelled = stderr.contains("User canceled") || stderr.contains("(-128)");
                    let detail = if cancelled {
                        if zh {
                            "已取消安装。".to_owned()
                        } else {
                            "Installation cancelled.".to_owned()
                        }
                    } else if zh {
                        format!("安装失败：{stderr}")
                    } else {
                        format!("Installation failed: {stderr}")
                    };
                    show_install_cli_error(cx, &detail);
                }
                Err(err) => {
                    let detail = if zh {
                        format!("无法启动安装程序：{err}")
                    } else {
                        format!("Failed to run installer: {err}")
                    };
                    show_install_cli_error(cx, &detail);
                }
            }
            install_menus(cx);
        });
    })
    .detach();
}

#[cfg(target_os = "macos")]
/// Remove the command only when the link belongs to the current app (non-blocking).
pub(crate) fn uninstall_cli_tool(cx: &mut App) {
    use std::process::Command;

    const BIN_LINK: &str = "/usr/local/bin/gmark";

    let zh = is_chinese_ui(cx);
    if !is_cli_symlink_current_app() {
        let detail = if zh {
            "当前应用未安装命令行工具链接。"
        } else {
            "CLI command is not installed for this app."
        };
        show_install_cli_error(cx, detail);
        return;
    }

    let link_path = applescript_string_literal(BIN_LINK);
    let script = format!(
        r#"set linkPath to {link_path}
do shell script "rm -f " & quoted form of linkPath with administrator privileges"#
    );

    let active_window = primary_window(cx);
    cx.spawn(async move |cx| {
        let output = cx
            .background_spawn(
                async move { Command::new("osascript").arg("-e").arg(&script).output() },
            )
            .await;
        cx.update(move |cx| {
            let strings = cx.global::<I18nManager>().strings().clone();
            match output {
                Ok(output) if output.status.success() => {
                    let (title, detail) = if zh {
                        ("命令行工具已卸载", "已成功移除 `gmark` 命令行链接。")
                    } else {
                        (
                            "CLI Command Uninstalled",
                            "CLI command has been removed successfully.",
                        )
                    };
                    if let Some(window) = active_window.or_else(|| primary_window(cx)) {
                        let ok = strings.info_dialog_ok.clone();
                        let _ = window.update(cx, |_view, window, cx| {
                            let _ = window.prompt(
                                PromptLevel::Info,
                                title,
                                Some(detail),
                                &[ok.as_str()],
                                cx,
                            );
                        });
                    }
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                    let cancelled = stderr.contains("User canceled") || stderr.contains("(-128)");
                    let detail = if cancelled {
                        if zh {
                            "已取消卸载。".to_owned()
                        } else {
                            "Uninstall cancelled.".to_owned()
                        }
                    } else if zh {
                        format!("卸载失败：{stderr}")
                    } else {
                        format!("Uninstall failed: {stderr}")
                    };
                    show_install_cli_error(cx, &detail);
                }
                Err(err) => {
                    let detail = if zh {
                        format!("无法启动卸载程序：{err}")
                    } else {
                        format!("Failed to run uninstaller: {err}")
                    };
                    show_install_cli_error(cx, &detail);
                }
            }
            install_menus(cx);
        });
    })
    .detach();
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn install_cli_tool(cx: &mut App) {
    show_install_cli_error(
        cx,
        "Command-line tool installation is only available on macOS.",
    );
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn uninstall_cli_tool(cx: &mut App) {
    show_install_cli_error(
        cx,
        "Command-line tool uninstallation is only available on macOS.",
    );
}

fn show_install_cli_error(cx: &mut App, detail: &str) {
    let strings = cx.global::<I18nManager>().strings();
    let zh = cx
        .global::<I18nManager>()
        .current_language_id()
        .to_ascii_lowercase()
        .starts_with("zh");
    let title = if zh {
        "命令行工具操作失败"
    } else {
        "Install Command-Line Tool Failed"
    };

    if let Some(window) = primary_window(cx) {
        let ok = strings.info_dialog_ok.clone();
        let _ = window.update(cx, |_view, window, cx| {
            let _ = window.prompt(
                PromptLevel::Critical,
                title,
                Some(detail),
                &[ok.as_str()],
                cx,
            );
        });
    } else {
        eprintln!("{title}: {detail}");
    }
}
