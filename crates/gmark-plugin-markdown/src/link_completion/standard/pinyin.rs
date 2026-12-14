// @author kongweiguang

//! 基于维护中的 `pinyin` crate 生成拼音检索键。
//!
//! 不再内嵌自制词表或外部数据；直接消费依赖提供的无调全拼与多音字表，
//! 并为每个文本生成有界的全拼/首字母组合变体，兼顾检索覆盖与内存/排序成本。

use pinyin::ToPinyinMulti;

/// 单个文本最多展开的拼音组合数；避免多音字标题组合爆炸拖慢索引与每次查询。
const MAX_PINYIN_VARIANTS: usize = 8;

/// 单个文本的拼音检索键：`full` 为连续全拼，`initials` 为音节首字母。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinyinSearchKey {
    pub full: String,
    pub initials: String,
}

/// 生成不区分大小写的拼音全拼与首字母候选组合，多音字按依赖读音表展开并去重。
#[must_use]
pub fn pinyin_search_keys(text: &str) -> Vec<PinyinSearchKey> {
    let mut variants = vec![(String::new(), String::new())];
    let mut rest = text;

    while !rest.is_empty() {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let char_len = ch.len_utf8();
        if ch.is_ascii_alphanumeric() {
            let token_len = rest
                .chars()
                .take_while(|candidate| candidate.is_ascii_alphanumeric())
                .map(char::len_utf8)
                .sum::<usize>();
            let token = rest[..token_len].to_ascii_lowercase();
            expand_variants(&mut variants, &[token]);
            rest = &rest[token_len..];
            continue;
        }
        if let Some(multi) = ch.to_pinyin_multi() {
            let mut alternatives = Vec::new();
            for reading in multi.into_iter() {
                let plain = sanitize_reading(reading.plain());
                if !plain.is_empty() && !alternatives.contains(&plain) {
                    alternatives.push(plain);
                }
            }
            if !alternatives.is_empty() {
                expand_variants(&mut variants, &alternatives);
            }
        }
        rest = &rest[char_len..];
    }

    let mut keys = Vec::with_capacity(variants.len());
    for (full, initials) in variants {
        let key = PinyinSearchKey { full, initials };
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// 将单个字符或 ASCII 词的读音候选展开进已有组合，并在上限处截断防止组合爆炸。
fn expand_variants(variants: &mut Vec<(String, String)>, alternatives: &[String]) {
    if alternatives.is_empty() {
        return;
    }
    let mut next = Vec::with_capacity(
        variants
            .len()
            .saturating_mul(alternatives.len())
            .min(MAX_PINYIN_VARIANTS),
    );
    for (full, initials) in variants.iter() {
        for alternative in alternatives {
            if next.len() >= MAX_PINYIN_VARIANTS {
                break;
            }
            let mut next_full = full.clone();
            next_full.push_str(alternative);
            let mut next_initials = initials.clone();
            if let Some(first) = alternative.chars().next() {
                next_initials.push(first);
            }
            next.push((next_full, next_initials));
        }
        if next.len() >= MAX_PINYIN_VARIANTS {
            break;
        }
    }
    *variants = next;
}

/// 归一化依赖返回的无调拼音：`ü` 映射为键盘可输入的 `v`，只保留 ASCII 小写字母。
fn sanitize_reading(plain: &str) -> String {
    plain
        .chars()
        .filter_map(|ch| match ch {
            'ü' => Some('v'),
            candidate if candidate.is_ascii_alphabetic() => Some(candidate.to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}
