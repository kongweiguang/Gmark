// @author kongweiguang

//! Generates pinyin search keys based on the maintained `pinyin` crate.
//!
//! No longer embeds a homemade word list or external data; directly consumes the tone-less full pinyin and
//! polyphonic-character tables provided by the dependency, generating bounded full-pinyin/initials combination variants per text to balance search coverage against memory/sorting cost.

use pinyin::ToPinyinMulti;

/// Maximum pinyin combinations expanded per text; prevents polyphonic headings from exploding combinations and slowing indexing and every query.
const MAX_PINYIN_VARIANTS: usize = 8;

/// Pinyin search keys for a single text: `full` is the continuous full pinyin, `initials` the syllable initials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinyinSearchKey {
    pub full: String,
    pub initials: String,
}

/// Generates case-insensitive full-pinyin and initials candidate combinations; polyphonic characters are expanded per the dependency reading table and deduplicated.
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

/// Expands the pronunciation candidates of a single character or ASCII word into existing combinations, truncating at the cap to prevent combination explosion.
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

/// Normalizes tone-less pinyin returned by the dependency: `ü` maps to the keyboard-typeable `v`, keeping only ASCII lowercase letters.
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
