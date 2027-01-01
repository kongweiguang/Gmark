// @author kongweiguang

use super::*;

/// Both languages provide clear and executable instructions for restoration. These instructions are also clearly distinguished from one another.
#[test]
fn package_guidance_is_localized() {
    let zh = TypstStrings {
        base: Arc::new(I18nStrings::zh_cn()),
        zh: true,
    };
    let en = TypstStrings {
        base: Arc::new(I18nStrings::en_us()),
        zh: false,
    };
    assert_eq!(
        zh.package_error_title(PackageGuidance::EnableDownloads)
            .as_ref(),
        "缺少 Typst 包"
    );
    assert_eq!(
        zh.package_error_title(PackageGuidance::SaveDocument)
            .as_ref(),
        "无法加载 Typst 包"
    );
    assert_eq!(
        zh.package_error_title(PackageGuidance::WorkspaceSandbox)
            .as_ref(),
        "无法加载 Typst 包"
    );
    assert!(
        zh.package_guidance(PackageGuidance::EnableDownloads)
            .contains("下载缺失的包")
    );
    assert!(
        zh.package_guidance(PackageGuidance::SaveDocument)
            .contains("保存")
    );
    assert!(
        zh.package_guidance(PackageGuidance::WorkspaceSandbox)
            .contains("工作区")
    );
    assert_eq!(
        en.package_error_title(PackageGuidance::EnableDownloads)
            .as_ref(),
        "Missing Typst package"
    );
    assert_eq!(
        en.package_error_title(PackageGuidance::SaveDocument)
            .as_ref(),
        "Typst package unavailable"
    );
    assert_eq!(
        en.package_error_title(PackageGuidance::WorkspaceSandbox)
            .as_ref(),
        "Typst package unavailable"
    );
    assert!(
        en.package_guidance(PackageGuidance::EnableDownloads)
            .contains("Download Missing Packages")
    );
    assert!(
        en.package_guidance(PackageGuidance::SaveDocument)
            .contains("Save")
    );
    assert!(
        en.package_guidance(PackageGuidance::WorkspaceSandbox)
            .contains("Workspace Folder")
    );
}

#[test]
fn chinese_locale_detection_uses_language_id_and_handles_utf8_safely() {
    for tag in ["zh", "ZH", "zh-CN", "zh-TW", "zh-Hans", "zh_CN", " zh-HK "] {
        assert!(is_chinese_language_id(tag), "expected Chinese tag: {tag:?}");
    }
    for tag in ["", "en", "en-US", "zhTW", "ja-JP", "fr-FR", "中文", "z"] {
        assert!(
            !is_chinese_language_id(tag),
            "expected non-Chinese tag: {tag:?}"
        );
    }
}
