// @author kongweiguang

//! 编辑器排版（字号、行高、正文最大宽度与字体族）唯一边界常量与归一化真值。
//!
//! 由 `gmark-config` 统一导出，`gmark-application`、`gmark-ui` 与 `gmark-plugin-settings`
//! 全部直接复用本模块，消除多处重复硬编码区间导致的漂移。

/// 默认正文字号（px）。
pub const DEFAULT_EDITOR_FONT_SIZE: u8 = 16;
/// 最小正文字号（px）。
pub const MIN_EDITOR_FONT_SIZE: u8 = 10;
/// 最大正文字号（px）。
pub const MAX_EDITOR_FONT_SIZE: u8 = 40;
/// 正文字号微调步进（px）。
pub const EDITOR_FONT_SIZE_STEP: u8 = 1;

/// 默认正文行高百分比（%）。
pub const DEFAULT_EDITOR_LINE_HEIGHT_PERCENT: u16 = 160;
/// 最小正文行高百分比（%）。
pub const MIN_EDITOR_LINE_HEIGHT_PERCENT: u16 = 100;
/// 最大正文行高百分比（%）。
pub const MAX_EDITOR_LINE_HEIGHT_PERCENT: u16 = 300;
/// 正文行高微调步进（%）。
pub const EDITOR_LINE_HEIGHT_STEP: u16 = 5;

/// 默认正文最大列宽（px）。
pub const DEFAULT_EDITOR_CONTENT_WIDTH: u16 = 1200;
/// 最小正文最大列宽（px）。
pub const MIN_EDITOR_CONTENT_WIDTH: u16 = 480;
/// 最大正文最大列宽（px）。
pub const MAX_EDITOR_CONTENT_WIDTH: u16 = 2400;
/// 正文最大列宽微调步进（px）。
pub const EDITOR_CONTENT_WIDTH_STEP: u16 = 40;

/// 字体族或字体回退栈字符串允许保留的最大字符数。
pub const MAX_EDITOR_FONT_FAMILY_CHARS: usize = 256;

/// 将正文字号钳制在合法可读区间 `[10, 40]` 内。
#[must_use]
pub const fn normalize_editor_font_size(value: u8) -> u8 {
    if value < MIN_EDITOR_FONT_SIZE {
        MIN_EDITOR_FONT_SIZE
    } else if value > MAX_EDITOR_FONT_SIZE {
        MAX_EDITOR_FONT_SIZE
    } else {
        value
    }
}

/// 将行高百分比按 `5%` 步进四舍五入并钳制在 `[100, 300]` 区间内。
#[must_use]
pub fn normalize_editor_line_height_percent(value: u16) -> u16 {
    let clamped = value.clamp(
        MIN_EDITOR_LINE_HEIGHT_PERCENT,
        MAX_EDITOR_LINE_HEIGHT_PERCENT,
    );
    ((clamped + EDITOR_LINE_HEIGHT_STEP / 2) / EDITOR_LINE_HEIGHT_STEP * EDITOR_LINE_HEIGHT_STEP)
        .clamp(
            MIN_EDITOR_LINE_HEIGHT_PERCENT,
            MAX_EDITOR_LINE_HEIGHT_PERCENT,
        )
}

/// 将正文最大列宽按 `40px` 步进对齐并钳制在 `[480, 2400]` 区间内。
#[must_use]
pub fn normalize_editor_content_width(value: u16) -> u16 {
    let clamped = value.clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH);
    ((clamped + EDITOR_CONTENT_WIDTH_STEP / 2) / EDITOR_CONTENT_WIDTH_STEP
        * EDITOR_CONTENT_WIDTH_STEP)
        .clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH)
}

/// 清理字体族输入中的首尾空白与控制字符并限制最大字符数。
#[must_use]
pub fn normalize_editor_font_family(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_EDITOR_FONT_FAMILY_CHARS)
        .collect()
}

/// 按平台默认字体解析后的主字体与有序回退链。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolvedFontSpec {
    pub primary: Option<String>,
    pub fallbacks: Vec<String>,
}

/// 编辑器字体回退栈值对象。
///
/// 统一处理 VS Code 风格的英文/中文逗号分隔列表、引号包裹、控制字符及大小写无关去重，
/// 让 GPUI 渲染、设置持久化与导出链路共享同一套字体栈语义。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct EditorFontStack {
    entries: Vec<String>,
}

impl EditorFontStack {
    /// 解析逗号（英文 `,` 或中文 `，`）分隔的字体栈字符串并按出现顺序去重。
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut entries = Vec::new();
        for segment in raw.split([',', '，']) {
            if let Some(entry) = sanitize_font_entry(segment) {
                push_unique_ascii(&mut entries, entry);
            }
        }
        Self { entries }
    }

    /// 由独立字体族条目构造字体栈，逐项清理引号与控制字符并去重（不做逗号拆分）。
    #[must_use]
    pub fn from_entries(entries: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let mut cleaned = Vec::new();
        for item in entries {
            if let Some(entry) = sanitize_font_entry(item.as_ref()) {
                push_unique_ascii(&mut cleaned, entry);
            }
        }
        Self { entries: cleaned }
    }

    /// 返回按优先级排序且已去重的字体族列表。
    #[must_use]
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// 判断字体栈是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 返回字体栈条目数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 序列化为配置字符串，按完整字体名边界连接并受 `MAX_EDITOR_FONT_FAMILY_CHARS` 上限约束。
    ///
    /// 避免在字符上限处将末尾字体名截断成半截无效名称；仅当首项自身超过上限时才对其截断。
    #[must_use]
    pub fn to_config_string(&self) -> String {
        let mut out = String::new();
        let mut out_chars = 0usize;
        for (idx, entry) in self.entries.iter().enumerate() {
            let entry_chars = entry.chars().count();
            if idx == 0 {
                if entry_chars <= MAX_EDITOR_FONT_FAMILY_CHARS {
                    out.push_str(entry);
                    out_chars = entry_chars;
                } else {
                    out.extend(entry.chars().take(MAX_EDITOR_FONT_FAMILY_CHARS));
                    break;
                }
            } else {
                let needed = 2 + entry_chars;
                if out_chars + needed > MAX_EDITOR_FONT_FAMILY_CHARS {
                    break;
                }
                out.push_str(", ");
                out.push_str(entry);
                out_chars += needed;
            }
        }
        out
    }

    /// 判断名称是否为可映射至平台具体默认字体的 CSS 通用关键字（ASCII 大小写无关，忽略首尾空白）。
    ///
    /// 仅覆盖 `resolve_for_platform` 实际映射的 7 个关键字；`cursive` 与 `fantasy` 无统一跨平台映射，
    /// 因此不在本集合内，避免 UI 错误跳过缺失字体提示。
    #[must_use]
    pub fn is_mapped_generic_keyword(name: &str) -> bool {
        classify_mapped_generic_keyword(name).is_some()
    }

    /// 判断名称是否为 CSS 通用字体族关键字（ASCII 大小写无关，供 Typst 等引擎剔除全部 CSS 关键字）。
    #[must_use]
    pub fn is_generic_keyword(name: &str) -> bool {
        if Self::is_mapped_generic_keyword(name) {
            return true;
        }
        let trimmed = name.trim();
        trimmed.eq_ignore_ascii_case("cursive") || trimmed.eq_ignore_ascii_case("fantasy")
    }

    /// 将 CSS 通用关键字映射为当前平台具体字体并再次去重，拆分出主字体与回退链。
    ///
    /// 与 [`Self::is_mapped_generic_keyword`] 共享 `classify_mapped_generic_keyword` 分类逻辑，防止两处集合漂移。
    #[must_use]
    pub fn resolve_for_platform(&self, mono: &str, sans: &str, serif: &str) -> ResolvedFontSpec {
        let mut resolved = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let mapped = match classify_mapped_generic_keyword(entry) {
                Some(MappedGenericFamily::Monospace) => mono.trim(),
                Some(MappedGenericFamily::SansSerif) => sans.trim(),
                Some(MappedGenericFamily::Serif) => serif.trim(),
                None => entry.as_str(),
            };
            if !mapped.is_empty() {
                push_unique_ascii(&mut resolved, mapped.to_owned());
            }
        }
        let mut iter = resolved.into_iter();
        ResolvedFontSpec {
            primary: iter.next(),
            fallbacks: iter.collect(),
        }
    }

    /// 返回剔除 CSS 通用关键字后的具体字体族列表，供 Typst 等不识别 CSS 关键字的引擎使用。
    #[must_use]
    pub fn typst_families(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| !Self::is_generic_keyword(entry))
            .cloned()
            .collect()
    }
}

/// 可映射为平台默认字体槽位的 CSS 通用字体族分类。
enum MappedGenericFamily {
    Monospace,
    SansSerif,
    Serif,
}

/// 统一分类可映射的 CSS 通用字体族关键字，供缺失检测与平台解析共用唯一真值。
fn classify_mapped_generic_keyword(name: &str) -> Option<MappedGenericFamily> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("monospace") || trimmed.eq_ignore_ascii_case("ui-monospace") {
        Some(MappedGenericFamily::Monospace)
    } else if trimmed.eq_ignore_ascii_case("sans-serif")
        || trimmed.eq_ignore_ascii_case("system-ui")
        || trimmed.eq_ignore_ascii_case("ui-sans-serif")
    {
        Some(MappedGenericFamily::SansSerif)
    } else if trimmed.eq_ignore_ascii_case("serif") || trimmed.eq_ignore_ascii_case("ui-serif") {
        Some(MappedGenericFamily::Serif)
    } else {
        None
    }
}

/// 清理单个字体族条目：移除控制字符，并剥离外层空白与成对/残留引号。
fn sanitize_font_entry(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim_matches(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// 仅当列表中尚无 ASCII 大小写等价项时追加元素，保持首次出现顺序。
fn push_unique_ascii(target: &mut Vec<String>, candidate: String) {
    if !target
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&candidate))
    {
        target.push(candidate);
    }
}
