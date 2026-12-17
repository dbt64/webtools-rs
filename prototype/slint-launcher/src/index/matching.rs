//! 应用索引搜索匹配、高亮范围计算、条目打分与中文名称排序。

use std::cmp::Ordering;

use super::{recent_rank, AppEntry, Hit, Index, Launch};

impl Index {
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let Some(prepared) = crate::search::PreparedQuery::new(query) else {
            return Vec::new();
        };
        self.search_prepared(&prepared, limit, &[])
    }

    pub fn search_prepared(
        &self,
        query: &crate::search::PreparedQuery,
        limit: usize,
        recent_cmd_keys: &[String],
    ) -> Vec<Hit> {
        let mut hits: Vec<Hit> = Vec::new();
        let mut over = Vec::new();
        for (index, app) in self.apps.iter().enumerate() {
            if !launchable(app) {
                continue;
            }
            if app.is_over() {
                if over.len() < limit && crate::search::over_allowed(&app.search.entry, query) {
                    over.push(Hit { index, score: 0, recent_rank: usize::MAX });
                }
                continue;
            }
            if app.source == "start-apps"
                && !query.normalized.is_empty()
                && is_broad_vs_tool_match(app.search.normalized_name(), &query.normalized)
            {
                continue;
            }
            if let Some(score) = crate::search::score_prepared(&app.search.entry, query) {
                let recent_rank = if recent_cmd_keys.is_empty() {
                    usize::MAX
                } else {
                    recent_rank(recent_cmd_keys, &app.recent_key())
                };
                hits.push(Hit { index, score, recent_rank });
            }
        }
        hits.sort_by(|left, right| {
            right.score.cmp(&left.score).then_with(|| {
                compare_names_zh(&self.apps[left.index].name, &self.apps[right.index].name)
            })
        });
        if !recent_cmd_keys.is_empty() {
            hits.sort_by_key(|hit| hit.recent_rank);
        }
        hits.truncate(limit);
        hits.extend(over.into_iter().take(limit.saturating_sub(hits.len())));
        hits
    }
}

// The Start menu exposes four architecture variants beneath Visual Studio's
// VC tools folder. Keep them searchable by their own names, but don't let a
// broad match on the shared "for VS 2022" suffix crowd out the applications.
fn is_broad_vs_tool_match(name: &str, needle: &str) -> bool {
    let Some((prefix, suffix)) = name.split_once("toolscommandpromptfor") else {
        return false;
    };
    (prefix.starts_with("x64") || prefix.starts_with("x86"))
        && (prefix.ends_with("native") || prefix.ends_with("cross"))
        && suffix.starts_with("vs")
        && suffix.contains(needle)
}

fn launchable(app: &AppEntry) -> bool {
    !matches!(app.launch, Launch::None)
}

fn normalize_search_text(value: &str) -> String {
    webtools_ipc::state::normalize_query(value)
}

fn search_tokens(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Default)]
struct MappedSearchText {
    text: String,
    // Each normalized span points back to a complete character in the title.
    spans: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>,
}

impl MappedSearchText {
    fn push(&mut self, text: &str, original: std::ops::Range<usize>) {
        let normalized = normalize_search_text(text);
        if normalized.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(&normalized);
        self.spans.push((start..self.text.len(), original));
    }

    fn find(&self, needle: &str) -> Option<Vec<std::ops::Range<usize>>> {
        let start = self.text.find(needle)?;
        let end = start + needle.len();
        Some(merge_highlight_ranges(
            self.spans
                .iter()
                .filter(|(normalized, _)| normalized.start < end && normalized.end > start)
                .map(|(_, original)| original.clone())
                .collect(),
        ))
    }
}

fn merge_highlight_ranges(ranges: Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

struct SearchWord {
    text: String,
    characters: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>,
}

fn title_words(title: &str) -> Vec<SearchWord> {
    crate::search::split_words_with_spans(title)
        .into_iter()
        .filter_map(|span| {
            let mut word = SearchWord {
                text: String::new(),
                characters: Vec::new(),
            };
            for (local_offset, ch) in span.text.char_indices() {
                let normalized = normalize_search_text(&ch.to_string());
                if normalized.is_empty() {
                    continue;
                }
                let start = word.text.len();
                word.text.push_str(&normalized);
                let original_start = span.range.start + local_offset;
                word.characters.push((
                    start..word.text.len(),
                    original_start..original_start + ch.len_utf8(),
                ));
            }
            (!word.text.is_empty()).then_some(word)
        })
        .collect()
}

fn word_match_ranges(
    query: &[String],
    words: &[SearchWord],
    query_index: usize,
    word_index: usize,
) -> Option<Vec<std::ops::Range<usize>>> {
    if query_index == query.len() {
        return Some(Vec::new());
    }
    let word = words.get(word_index)?;
    let token = &query[query_index];
    if word.text.starts_with(token) {
        if let Some(rest) = word_match_ranges(query, words, query_index + 1, word_index + 1) {
            let mut ranges: Vec<_> = word
                .characters
                .iter()
                .filter(|(normalized, _)| normalized.start < token.len())
                .map(|(_, original)| original.clone())
                .collect();
            ranges.extend(rest);
            return Some(ranges);
        }
    }
    let mut initials = String::new();
    for end in word_index..words.len() {
        if let Some(first) = words[end].text.chars().next() {
            initials.push(first);
        }
        if initials == *token {
            if let Some(rest) = word_match_ranges(query, words, query_index + 1, end + 1) {
                let mut ranges: Vec<_> = words[word_index..=end]
                    .iter()
                    .filter_map(|word| {
                        word.characters
                            .first()
                            .map(|(_, original)| original.clone())
                    })
                    .collect();
                ranges.extend(rest);
                return Some(ranges);
            }
        }
        if initials.len() >= token.len() {
            break;
        }
    }
    None
}

/// Map the same visible-title matches used by search back to UTF-8 title ranges.
pub fn match_highlight_ranges(title: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let needle = normalize_search_text(trimmed);
    if needle.is_empty() {
        return Vec::new();
    }

    // 1. 优先精确/原文可见文本匹配（包含 NFKD 去重音容错）
    let mut direct = MappedSearchText::default();
    for (offset, ch) in title.char_indices() {
        direct.push(&ch.to_string(), offset..offset + ch.len_utf8());
    }
    if let Some(ranges) = direct.find(&needle) {
        return ranges;
    }
    if trimmed.chars().count() > crate::search::MAX_FUZZY_QUERY_CHARS {
        return Vec::new();
    }

    // 2. 驼峰/分词多词前缀与英文首字母匹配（如 `dsh` -> `DeepSeek Harness`, `pc` -> `PyCharm`）
    let tokens = search_tokens(trimmed);
    let words = title_words(title);
    if !tokens.is_empty() {
        if let Some(ranges) = word_match_ranges(&tokens, &words, 0, 0) {
            return merge_highlight_ranges(ranges);
        }
    }
    // 支持非前缀的英文首字母窗口命中（如 `sc` -> `Visual Studio Code` 中的 `S`/`C`）
    if tokens.len() == 1 && needle.len() >= 2 && needle.len() < 10 && words.len() >= 2 {
        let mut en_initials = MappedSearchText::default();
        for word in &words {
            if let Some((_, first_range)) = word.characters.first() {
                if let Some(first_ch) = word.text.chars().next() {
                    if first_ch.is_ascii_alphanumeric() {
                        en_initials.push(&first_ch.to_string(), first_range.clone());
                    }
                }
            }
        }
        if let Some(ranges) = en_initials.find(&needle) {
            return ranges;
        }
    }

    // 3. 拼音音节起点对齐匹配与拼音/混合首字母匹配（杜绝 `PingAn` 误高亮 `gan`）
    let atoms = crate::search::extract_pinyin_atoms(title);
    if atoms.is_empty() {
        return Vec::new();
    }
    let mut full = MappedSearchText::default();
    let mut atom_starts: Vec<usize> = Vec::with_capacity(atoms.len());
    let mut initials = MappedSearchText::default();
    for atom in &atoms {
        atom_starts.push(full.text.len());
        full.push(&atom.reading, atom.original.clone());
        if let Some(first) = atom.reading.chars().next() {
            let first_original = if atom.from_cjk {
                atom.original.clone()
            } else {
                let first_len = title[atom.original.clone()]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8);
                atom.original.start..(atom.original.start + first_len)
            };
            initials.push(&first.to_string(), first_original);
        }
    }

    for (start_pos, _) in full.text.match_indices(&needle) {
        if !atom_starts.contains(&start_pos) {
            continue;
        }
        let end_pos = start_pos + needle.len();
        let ranges = merge_highlight_ranges(
            full.spans
                .iter()
                .filter(|(normalized, _)| normalized.start < end_pos && normalized.end > start_pos)
                .map(|(_, original)| original.clone())
                .collect(),
        );
        if !ranges.is_empty() {
            return ranges;
        }
    }

    initials.find(&needle).unwrap_or_default()
}

/// Scores website and feature entries with the same 6-bucket matching used for local applications.
#[cfg(test)]
pub fn score_entry(name: &str, aliases: &[String], extra: &str, needle: &str) -> Option<i32> {
    let query = crate::search::PreparedQuery::new(needle)?;
    score_entry_prepared(name, &[], aliases, extra, &query)
}

/// 使用预解析查询对网址或插件功能打分（支持独立高权重的插件 `commands` 列表）。
pub fn score_entry_prepared(
    name: &str,
    commands: &[String],
    aliases: &[String],
    extra: &str,
    query: &crate::search::PreparedQuery,
) -> Option<i32> {
    if query.is_long {
        // 未缓存的网址和插件只需归一化主名及描述，无需构造拼音和别名键。
        return crate::search::score_long_query(
            &normalize_search_text(name),
            &normalize_search_text(extra),
            &query.normalized,
        );
    }
    let entry = crate::search::PreparedEntry::new(name, commands, aliases, extra);
    crate::search::score_prepared(&entry, query)
}

/// Uses the same zh-CN collation as the WPF launcher for equal-rank results.
pub fn compare_names_zh(left: &str, right: &str) -> Ordering {
    use windows_sys::Win32::Globalization::{
        CompareStringEx, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN,
    };
    let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
    let left_wide: Vec<u16> = left.encode_utf16().collect();
    let right_wide: Vec<u16> = right.encode_utf16().collect();
    let result = unsafe {
        CompareStringEx(
            locale.as_ptr(),
            0,
            left_wide.as_ptr(),
            left_wide.len() as i32,
            right_wide.as_ptr(),
            right_wide.len() as i32,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    match result {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_GREATER_THAN => Ordering::Greater,
        CSTR_EQUAL => Ordering::Equal,
        _ => left.cmp(right),
    }
}
