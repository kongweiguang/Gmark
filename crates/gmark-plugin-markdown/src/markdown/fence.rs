// @author kongweiguang

//! CommonMark fenced-code helpers shared by editor parsers.

/// Returns whether `line` terminates a fence opened by `opener_ch` and `opener_len`.
///
/// Callers handle container prefixes and permitted indentation before invoking
/// this predicate. CommonMark permits a closing fence with the same marker
/// whose run length is greater than or equal to the opening fence; only
/// whitespace may follow that run.
pub fn is_closing_fence(line: &str, opener_ch: char, opener_len: usize) -> bool {
    let trimmed = line.trim_end();
    if !trimmed.starts_with(opener_ch) {
        return false;
    }

    let run_len = trimmed
        .chars()
        .take_while(|current| *current == opener_ch)
        .count();
    run_len >= opener_len && trimmed[opener_ch.len_utf8() * run_len..].trim().is_empty()
}

fn longest_marker_run(content: &str, marker: char) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in content.chars() {
        if ch == marker {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// 为指定代码块正文选择一个不与内容冲突的安全围栏（反引号或波浪线）。
#[must_use]
pub fn safe_code_fence(content: &str) -> String {
    let longest_backticks = longest_marker_run(content, '`');
    if longest_backticks < 3 {
        return "```".to_string();
    }
    let longest_tildes = longest_marker_run(content, '~');
    "~".repeat(longest_tildes.max(2) + 1)
}

/// 综合考虑 info 字符串中的反引号，选择安全围栏。
#[must_use]
pub fn safe_code_fence_with_info(content: &str, info: Option<&str>) -> String {
    if info.is_some_and(|info| info.contains('`')) {
        let longest_tildes = longest_marker_run(content, '~');
        return "~".repeat(longest_tildes.max(2) + 1);
    }
    safe_code_fence(content)
}
