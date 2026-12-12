//! Launcher 多维搜索匹配与排序核心（借鉴 uTools 6 桶预处理 + 位置/边界加权模型）。
//!
//! 将每个候选标题预处理展开为 6 类匹配键：
//! - `base`：原始文本（保大小写与空格边界）+ 归一化文本（NFKD 去重音/去标点）
//! - `enfirst`：英文/数字驼峰与分词首字母串（如 `DeepSeek Harness` -> `dsh`）
//! - `py`：音节驼峰全拼串（如 `平安` -> `PingAn`，要求匹配起点在大写音节头）
//! - `py+`：保留分隔符的词边界全拼串（如 `微信 WeChat` -> `WeiXin WeChat`）
//! - `pyfirst`：连续拼音+英文首字母串（如 `微信 WeChat` -> `wxwc`）
//! - `pyfirst+`：保留分隔与英文词大写的首字母串（如 `微信 WeChat` -> `wx WC`）
//!
//! 同一候选命中多桶/多键时取最高分；内部使用 `f64` 精度计算后按 `×10` 刻度输出 `i32`，
//! 在保留 `len / penalty` 排序分辨力的同时与现有整型排序链路无缝衔接。

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::ops::Range;
use std::sync::OnceLock;

/// 超长输入阈值（字符数）：超过时只在主名和描述中搜索归一化子串。
pub const MAX_FUZZY_QUERY_CHARS: usize = 80;

/// 内部整数分数缩放系数（1 uTools 基准分 = 10 内部单位，保留 0.1 分精度）。
pub const SCORE_SCALE: f64 = 10.0;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub aliases: Vec<String>,
}

/// 匹配权重档位（主名称 / 插件命令 / 别名）。
#[derive(Clone, Copy, Debug)]
pub struct ScoreWeights {
    pub base: f64,
    pub penalty: f64,
    pub exact_bonus: f64,
    pub en_first_base: f64,
    pub en_first_exact_bonus: f64,
    pub py_base: f64,
    pub py_first_base: f64,
    pub py_first_exact_bonus: f64,
    pub multi_word_base: f64,
}

impl ScoreWeights {
    /// 主名称权重（全局基准 1000 / 100）。
    pub const PRIMARY: Self = Self {
        base: 1000.0,
        penalty: 100.0,
        exact_bonus: 60.0,
        en_first_base: 950.0,
        en_first_exact_bonus: 20.0,
        py_base: 940.0,
        py_first_base: 900.0,
        py_first_exact_bonus: 20.0,
        multi_word_base: 930.0,
    };

    /// 插件显式触发命令权重（接近主名称，精确命令略低于精确主名以避免误压本地同名应用）。
    pub const COMMAND: Self = Self {
        base: 980.0,
        penalty: 96.0,
        exact_bonus: 55.0,
        en_first_base: 930.0,
        en_first_exact_bonus: 20.0,
        py_base: 920.0,
        py_first_base: 890.0,
        py_first_exact_bonus: 20.0,
        multi_word_base: 910.0,
    };

    /// 别名权重（略低于主名称，但强匹配依然稳居高分档）。
    pub const ALIAS: Self = Self {
        base: 880.0,
        penalty: 85.0,
        exact_bonus: 50.0,
        en_first_base: 840.0,
        en_first_exact_bonus: 15.0,
        py_base: 830.0,
        py_first_base: 800.0,
        py_first_exact_bonus: 15.0,
        multi_word_base: 820.0,
    };
}

// ---------------------------------------------------------------- pinyin table

static READINGS: OnceLock<Vec<(u32, &'static str)>> = OnceLock::new();

fn readings() -> &'static Vec<(u32, &'static str)> {
    READINGS.get_or_init(|| {
        let text = include_str!("../assets/pinyin-map.txt");
        let mut table: Vec<(u32, &'static str)> = Vec::with_capacity(24_000);
        for line in text.lines() {
            if let Some((hex, reading)) = line.split_once('\t') {
                if let Ok(codepoint) = u32::from_str_radix(hex.trim(), 16) {
                    table.push((codepoint, reading.trim()));
                }
            }
        }
        table.sort_unstable_by_key(|entry| entry.0);
        table
    })
}

pub(crate) fn syllable(ch: char) -> Option<&'static str> {
    let table = readings();
    table
        .binary_search_by_key(&(ch as u32), |entry| entry.0)
        .ok()
        .map(|position| table[position].1)
}

/// 常用多音词读音覆盖表（与既有测试及 Windows 高频命令保持一致）。
pub(crate) const PHRASES: &[(&str, &[&str])] = &[
    ("重庆", &["chong", "qing"]),
    ("银行", &["yin", "hang"]),
    ("音乐", &["yin", "yue"]),
    ("长安", &["chang", "an"]),
    ("重复", &["chong", "fu"]),
    ("重启", &["chong", "qi"]),
    ("重置", &["chong", "zhi"]),
    ("重新", &["chong", "xin"]),
    ("重命名", &["chong", "ming", "ming"]),
    ("调度", &["diao", "du"]),
    ("调查", &["diao", "cha"]),
    ("命令行", &["ming", "ling", "hang"]),
    ("还原", &["huan", "yuan"]),
    ("长大", &["zhang", "da"]),
    ("生长", &["sheng", "zhang"]),
    ("乐器", &["yue", "qi"]),
    ("归还", &["gui", "huan"]),
    ("为了", &["wei", "le"]),
    ("和面", &["huo", "mian"]),
    ("出差", &["chu", "chai"]),
    ("传记", &["zhuan", "ji"]),
    ("首都", &["shou", "du"]),
    ("投降", &["tou", "xiang"]),
    ("落枕", &["lao", "zhen"]),
    ("淹没", &["yan", "mo"]),
    ("掉色", &["diao", "shai"]),
    ("反省", &["fan", "xing"]),
    ("似的", &["shi", "de"]),
    ("提防", &["di", "fang"]),
    ("系鞋带", &["ji", "xie", "dai"]),
    ("着急", &["zhao", "ji"]),
    ("行业", &["hang", "ye"]),
    ("换行", &["huan", "hang"]),
    ("行距", &["hang", "ju"]),
    ("行号", &["hang", "hao"]),
    ("成长", &["cheng", "zhang"]),
    ("增长", &["zeng", "zhang"]),
    ("重试", &["chong", "shi"]),
    ("重连", &["chong", "lian"]),
    ("重建", &["chong", "jian"]),
    ("重装", &["chong", "zhuang"]),
    ("重做", &["chong", "zuo"]),
    ("重定向", &["chong", "ding", "xiang"]),
    ("调用", &["diao", "yong"]),
    ("调取", &["diao", "qu"]),
    ("乐队", &["yue", "dui"]),
    ("乐谱", &["yue", "pu"]),
    ("还款", &["huan", "kuan"]),
    ("返还", &["fan", "huan"]),
    ("着色", &["zhuo", "se"]),
];

pub(crate) fn contains_cjk(value: &str) -> bool {
    value.chars().any(|ch| {
        matches!(
            ch as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
        )
    })
}

fn capitalize_ascii(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    out.extend(first.to_uppercase());
    for ch in chars {
        out.extend(ch.to_lowercase());
    }
    out
}

/// 单个驼峰/分隔切词单元及其在原始文本中的 UTF-8 字节范围。
#[derive(Clone, Debug)]
pub(crate) struct WordSpan {
    pub text: String,
    pub range: Range<usize>,
    pub is_ascii_alnum: bool,
}

/// 按非字母数字分隔符、驼峰边界（`DeepSeek`、`PDFReader`）、字母/数字切换（`VS2022`）
/// 以及汉字与拉丁字符切换切分词语，保留原文 UTF-8 范围以便搜索与高亮共用同一套规则。
pub(crate) fn split_words_with_spans(text: &str) -> Vec<WordSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut words = Vec::new();
    let mut index = 0;

    while index < chars.len() {
        let (start_byte, ch) = chars[index];
        if !ch.is_alphanumeric() {
            index += 1;
            continue;
        }
        if contains_cjk_char(ch) {
            let end_byte = start_byte + ch.len_utf8();
            words.push(WordSpan {
                text: ch.to_string(),
                range: start_byte..end_byte,
                is_ascii_alnum: false,
            });
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < chars.len() {
            let prev = chars[end - 1].1;
            let curr = chars[end].1;
            if !curr.is_alphanumeric() || contains_cjk_char(curr) {
                break;
            }
            let next = chars.get(end + 1).map(|(_, c)| *c);
            let is_camel_boundary = (prev.is_lowercase() && curr.is_uppercase())
                || (prev.is_uppercase()
                    && curr.is_uppercase()
                    && next.is_some_and(|c| c.is_lowercase()))
                || (prev.is_alphabetic() != curr.is_alphabetic());
            if is_camel_boundary {
                break;
            }
            end += 1;
        }
        let last = chars[end - 1];
        let end_byte = last.0 + last.1.len_utf8();
        let slice = &text[start_byte..end_byte];
        words.push(WordSpan {
            text: slice.to_string(),
            range: start_byte..end_byte,
            is_ascii_alnum: slice.is_ascii(),
        });
        index = end;
    }

    words
}

fn contains_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

/// 汉字与英文混合的拼音展开单元（供预处理与高亮共用）。
#[derive(Clone, Debug)]
pub(crate) struct PinyinAtom {
    pub reading: String,
    pub original: Range<usize>,
    pub from_cjk: bool,
    pub preceded_by_separator: bool,
}

/// 将任意标题展开为有序拼音/英文词原子序列：
/// - 汉字经 `PHRASES` 多音词表 + `pinyin-map.txt` 转为单音节（小写，如 `ping`、`an`）
/// - 英文按驼峰切词保留（小写，如 `we`、`chat`）
pub(crate) fn extract_pinyin_atoms(text: &str) -> Vec<PinyinAtom> {
    let mut atoms = Vec::new();
    let mut offset = 0;
    let mut had_separator = false;

    while offset < text.len() {
        if let Some((phrase, readings)) = PHRASES
            .iter()
            .find(|(phrase, _)| text[offset..].starts_with(phrase))
        {
            for ((pos, ch), reading) in phrase.char_indices().zip(readings.iter()) {
                let start = offset + pos;
                let end = start + ch.len_utf8();
                atoms.push(PinyinAtom {
                    reading: (*reading).to_string(),
                    original: start..end,
                    from_cjk: true,
                    preceded_by_separator: had_separator && pos == 0,
                });
            }
            had_separator = false;
            offset += phrase.len();
            continue;
        }

        let ch = text[offset..].chars().next().unwrap();
        if !ch.is_alphanumeric() {
            had_separator = true;
            offset += ch.len_utf8();
            continue;
        }

        if let Some(reading) = syllable(ch) {
            let end = offset + ch.len_utf8();
            atoms.push(PinyinAtom {
                reading: reading.to_string(),
                original: offset..end,
                from_cjk: true,
                preceded_by_separator: had_separator,
            });
            had_separator = false;
            offset = end;
            continue;
        }

        // 连续非汉字字母数字段：按驼峰/数字切词
        let seg_start = offset;
        while offset < text.len() {
            let next_ch = text[offset..].chars().next().unwrap();
            if !next_ch.is_alphanumeric() || syllable(next_ch).is_some() {
                break;
            }
            offset += next_ch.len_utf8();
        }
        let segment = &text[seg_start..offset];
        for (idx, word) in split_words_with_spans(segment).into_iter().enumerate() {
            let normalized = webtools_ipc::state::normalize_query(&word.text);
            if normalized.is_empty() {
                continue;
            }
            atoms.push(PinyinAtom {
                reading: normalized,
                original: (seg_start + word.range.start)..(seg_start + word.range.end),
                from_cjk: false,
                preceded_by_separator: (idx == 0 && had_separator) || idx > 0,
            });
        }
        had_separator = false;
    }

    atoms
}

// ---------------------------------------------------------------- prepared keys

/// 单条候选名称展开后的 6 桶匹配键（预计算并缓存，搜索期无额外分配）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LabelKey {
    pub raw: String,
    pub raw_lower: String,
    pub normalized: String,
    pub words_lower: Vec<String>,
    pub en_first_lower: String,
    pub py_camel: String,
    pub py_camel_lower: String,
    pub py_plus: String,
    pub py_plus_lower: String,
    pub py_first: String,
    pub py_first_plus: String,
    pub py_first_plus_lower: String,
}

impl LabelKey {
    pub fn new(label: &str) -> Self {
        let raw = label.trim().to_string();
        if raw.is_empty() {
            return Self::default();
        }
        let raw_lower = raw.to_lowercase();
        let normalized = webtools_ipc::state::normalize_query(&raw);
        let spans = split_words_with_spans(&raw);

        let words_lower: Vec<String> = spans
            .iter()
            .map(|span| webtools_ipc::state::normalize_query(&span.text))
            .filter(|word| !word.is_empty())
            .collect();

        // 英文/数字词首字母串（对应 uTools enfirst 桶）：至少 2 个词时才生成。
        let en_words: Vec<&WordSpan> = spans
            .iter()
            .filter(|span| span.is_ascii_alnum && !span.text.is_empty())
            .collect();
        let en_first_lower = if en_words.len() >= 2 {
            en_words
                .iter()
                .filter_map(|span| span.text.chars().next())
                .map(|ch| ch.to_ascii_lowercase())
                .collect()
        } else {
            String::new()
        };

        // 仅当包含汉字时生成 4 个拼音桶，避免纯英文条目冗余开销与误匹配。
        let (py_camel, py_camel_lower, py_plus, py_plus_lower, py_first, py_first_plus, py_first_plus_lower) =
            if contains_cjk(&raw) {
                let atoms = extract_pinyin_atoms(&raw);
                let mut py_camel = String::new();
                let mut py_plus = String::new();
                let mut py_first = String::new();
                let mut py_first_plus = String::new();

                for (idx, atom) in atoms.iter().enumerate() {
                    let cap = capitalize_ascii(&atom.reading);
                    if idx > 0 && atom.preceded_by_separator && !py_plus.is_empty() {
                        py_plus.push(' ');
                    }
                    py_camel.push_str(&cap);
                    py_plus.push_str(&cap);

                    if let Some(first_ch) = atom.reading.chars().next() {
                        py_first.push(first_ch.to_ascii_lowercase());
                        if idx > 0 && atom.preceded_by_separator && !py_first_plus.is_empty() {
                            py_first_plus.push(' ');
                        }
                        if atom.from_cjk {
                            py_first_plus.push(first_ch.to_ascii_lowercase());
                        } else {
                            py_first_plus.push(first_ch.to_ascii_uppercase());
                        }
                    }
                }

                let py_camel_lower = py_camel.to_lowercase();
                let py_plus_lower = py_plus.to_lowercase();
                let py_first_plus_lower = py_first_plus.to_lowercase();
                (
                    py_camel,
                    py_camel_lower,
                    py_plus,
                    py_plus_lower,
                    py_first,
                    py_first_plus,
                    py_first_plus_lower,
                )
            } else {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
            };

        Self {
            raw,
            raw_lower,
            normalized,
            words_lower,
            en_first_lower,
            py_camel,
            py_camel_lower,
            py_plus,
            py_plus_lower,
            py_first,
            py_first_plus,
            py_first_plus_lower,
        }
    }
}

/// 一条可搜索条目的完整预处理产物（主名 + 显式命令 + 别名 + 描述兜底）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreparedEntry {
    pub primary: LabelKey,
    #[serde(default)]
    pub over: bool,
    #[serde(default)]
    pub commands: Vec<LabelKey>,
    pub aliases: Vec<LabelKey>,
    pub extra_normalized: String,
}

impl PreparedEntry {
    pub fn new(name: &str, commands: &[String], aliases: &[String], extra: &str) -> Self {
        let primary = LabelKey::new(name);
        let command_keys = commands
            .iter()
            .filter(|cmd| !cmd.trim().is_empty())
            .take(32)
            .map(|cmd| LabelKey::new(&trim_chars(cmd, 128)))
            .collect();
        let alias_keys = aliases
            .iter()
            .filter(|alias| !alias.trim().is_empty())
            .take(24)
            .map(|alias| LabelKey::new(&trim_chars(alias, 128)))
            .collect();
        let extra_normalized = if extra.trim().is_empty() {
            String::new()
        } else {
            webtools_ipc::state::normalize_query(extra)
        };
        Self {
            primary,
            over: false,
            commands: command_keys,
            aliases: alias_keys,
            extra_normalized,
        }
    }

    pub fn with_over(mut self, over: bool) -> Self {
        self.over = over;
        self
    }

    pub fn normalized_name(&self) -> &str {
        &self.primary.normalized
    }
}

pub fn is_over(entry: &PreparedEntry) -> bool {
    entry.over
}

pub fn over_allowed(_entry: &PreparedEntry, _query: &PreparedQuery) -> bool {
    true
}

fn trim_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// 一次查询的预解析特征，避免在遍历候选池时重复做小写转换与正则判定。
#[derive(Clone, Debug)]
pub struct PreparedQuery {
    pub raw_lower: String,
    pub normalized: String,
    pub tokens: Vec<String>,
    pub char_len: usize,
    pub is_long: bool,
    pub has_ascii_alpha: bool,
    pub has_ascii_alpha2: bool,
    pub is_pure_ascii_alpha: bool,
    pub is_pure_ascii_alnum: bool,
}

impl PreparedQuery {
    pub fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let raw_lower = trimmed.to_lowercase();
        let normalized = webtools_ipc::state::normalize_query(trimmed);
        let tokens = query_tokens(trimmed);
        let char_len = raw_lower.chars().count();
        let is_long = char_len > MAX_FUZZY_QUERY_CHARS;
        let has_ascii_alpha = raw_lower.bytes().any(|b| b.is_ascii_lowercase());
        let has_ascii_alpha2 = raw_lower
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_lowercase());
        let is_pure_ascii_alpha =
            !raw_lower.is_empty() && raw_lower.bytes().all(|b| b.is_ascii_lowercase());
        let is_pure_ascii_alnum = !raw_lower.is_empty()
            && raw_lower
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());

        Some(Self {
            raw_lower,
            normalized,
            tokens,
            char_len,
            is_long,
            has_ascii_alpha,
            has_ascii_alpha2,
            is_pure_ascii_alpha,
            is_pure_ascii_alnum,
        })
    }
}

pub(crate) fn query_tokens(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(webtools_ipc::state::normalize_query)
        .filter(|token| !token.is_empty())
        .collect()
}

// ---------------------------------------------------------------- 6-bucket scoring

/// 长查询只比较归一化子串，分数直接使用内部单位，不参与六桶加权。
pub(crate) fn score_long_query(primary: &str, extra: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return None;
    }
    if extra.contains(needle) {
        return Some(10);
    }
    primary.contains(needle).then_some(20)
}

/// 对单条 `PreparedEntry` 打分，常规匹配按 `×10` 输出；不匹配返回 `None`。
pub fn score_prepared(entry: &PreparedEntry, query: &PreparedQuery) -> Option<i32> {
    if query.is_long {
        return score_long_query(&entry.primary.normalized, &entry.extra_normalized, &query.normalized);
    }

    let mut best: Option<f64> = score_label(&entry.primary, query, ScoreWeights::PRIMARY);

    for cmd in &entry.commands {
        if let Some(score) = score_label(cmd, query, ScoreWeights::COMMAND) {
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    }

    for alias in &entry.aliases {
        if let Some(score) = score_label(alias, query, ScoreWeights::ALIAS) {
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    }

    // 元数据/描述兜底：仅在主名/命令/别名均未命中，或需要更低分召回时参与
    if best.is_none() && !query.normalized.is_empty() && !entry.extra_normalized.is_empty() {
        if entry.extra_normalized.starts_with(&query.normalized) {
            best = Some(50.0);
        } else if entry.extra_normalized.contains(&query.normalized) {
            best = Some(30.0);
        }
    }

    best.map(|score| (score * SCORE_SCALE).round().max(1.0) as i32)
}

/// 对单个 `LabelKey` 依次运行 uTools 6 桶打分与多词前缀/首字母组合打分，取最高分（对应 `F()`）。
pub fn score_label(key: &LabelKey, query: &PreparedQuery, w: ScoreWeights) -> Option<f64> {
    if key.raw.is_empty() {
        return None;
    }
    let label_chars = key.raw.chars().count() as f64;
    let mut best: Option<f64> = None;
    let mut consider = |candidate: Option<f64>| {
        if let Some(score) = candidate {
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    };

    // 1. base 桶（N()：原文精确/前缀/词边界子串 + NFKD 去重音容错）
    consider(score_base(key, query, w));

    // 2-6. 英文/拼音衍生桶（按 uTools B() 的输入形态守卫分发）
    if query.has_ascii_alpha {
        // pyfirst+ 桶（L()）
        if !key.py_first_plus.is_empty() {
            consider(score_py_first_plus(key, &query.raw_lower, w));
        }

        // py+ 桶（z()）
        if query.has_ascii_alpha2 && !key.py_plus.is_empty() {
            consider(score_py_plus(key, &query.raw_lower, label_chars, w));
        }

        if query.is_pure_ascii_alpha {
            // pyfirst 桶（_()）
            if query.char_len < 20 && !key.py_first.is_empty() {
                consider(score_py_first(key, &query.raw_lower, w));
            }
            // py 音节驼峰桶（M()）
            if query.char_len > 1 && !key.py_camel.is_empty() {
                consider(score_py_camel(key, &query.raw_lower, label_chars, w));
            }
        }
    }

    // enfirst 桶（R()）：2..10 位纯 ASCII 字母/数字
    if query.is_pure_ascii_alnum
        && query.char_len >= 2
        && query.char_len < 10
        && !key.en_first_lower.is_empty()
    {
        consider(score_en_first(key, &query.raw_lower, label_chars, w));
    }

    // 多词前缀+首字母组合（如 `vis st` -> `Visual Studio Code`、`deep h` -> `DeepSeek Harness`）
    if !query.tokens.is_empty()
        && key.words_lower.len() >= 2
        && (query.tokens.len() >= 2 || query.char_len >= 2)
        && matches_word_initials(&query.tokens, &key.words_lower, 0, 0)
    {
        let word_score = w.multi_word_base - label_chars.min(200.0);
        consider(Some(word_score));
    }

    best
}

/// `N()` — base 桶：原文精确/前缀/词边界加分，兼顾 NFKD 归一化容错（如 `Café` -> `cafe`）。
fn score_base(key: &LabelKey, query: &PreparedQuery, w: ScoreWeights) -> Option<f64> {
    let mut best: Option<f64> = None;
    let raw_len = key.raw.chars().count() as f64;
    let clamped_len = raw_len.min(250.0);

    // 路径 A：原文保大小写与空格边界匹配（严格对齐 uTools N()）
    if key.raw_lower == query.raw_lower {
        best = Some(w.base + w.exact_bonus - clamped_len);
    } else if key.raw_lower.contains(&query.raw_lower) {
        let raw_chars: Vec<char> = key.raw.chars().collect();
        for (byte_pos, _) in key.raw_lower.match_indices(&query.raw_lower) {
            let char_idx = key.raw_lower[..byte_pos].chars().count();
            let s = if char_idx == 0 {
                w.base - clamped_len
            } else {
                let mut v = w.penalty - (char_idx as f64) - clamped_len / w.penalty;
                let curr = raw_chars.get(char_idx).copied();
                let prev = char_idx.checked_sub(1).and_then(|p| raw_chars.get(p).copied());
                let is_word_boundary = curr.is_some_and(|c| c.is_ascii_uppercase())
                    || prev.is_some_and(|c| c == ' ' || c == '-' || c == '_' || c == '.' || c == '/');
                if is_word_boundary {
                    v += w.penalty;
                }
                v
            };
            best = Some(best.map_or(s, |prev| prev.max(s)));
            if char_idx == 0 {
                break;
            }
        }
    }

    // 路径 B：NFKD 归一化去重音/去标点兜底（保留 `Café` -> `cafe`、`google chrome` -> `googlechrome`）
    if !query.normalized.is_empty() && !key.normalized.is_empty() {
        let norm_len = key.normalized.chars().count().min(250) as f64;
        let norm_score = if key.normalized == query.normalized {
            // 仅当查询不含额外噪音或与原文一致时给予精确分，否则微降 2 分让精确原文略占先
            let delta = if key.raw_lower == query.raw_lower { 0.0 } else { 2.0 };
            Some(w.base + w.exact_bonus - delta - norm_len)
        } else if key.normalized.starts_with(&query.normalized) {
            Some(w.base - 2.0 - norm_len)
        } else if let Some(byte_pos) = key.normalized.find(&query.normalized) {
            let char_idx = key.normalized[..byte_pos].chars().count();
            Some(w.penalty - (char_idx as f64) - norm_len / w.penalty - 2.0)
        } else {
            None
        };
        if let Some(score) = norm_score {
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    }

    best
}

/// `R()` — enfirst 桶：英文/数字驼峰首字母串（如 `DSH`、`VSC`、`PC`）。
fn score_en_first(key: &LabelKey, q: &str, label_chars: f64, w: ScoreWeights) -> Option<f64> {
    let pos = key.en_first_lower.find(q)?;
    let match_len = key.en_first_lower.len() as f64;
    let s = if pos == 0 {
        let exact = if q.len() == key.en_first_lower.len() {
            w.en_first_exact_bonus
        } else {
            0.0
        };
        w.en_first_base + exact - match_len
    } else {
        let v = w.penalty - (pos as f64) - label_chars;
        v.max(0.0)
    };
    Some(s)
}

/// `_()` — pyfirst 桶：连续拼音首字母串（如 `wx`、`cqyh`、`wxwc`）。
fn score_py_first(key: &LabelKey, q: &str, w: ScoreWeights) -> Option<f64> {
    let pos = key.py_first.find(q)?;
    let match_len = key.py_first.len() as f64;
    let s = if pos == 0 {
        let exact = if q.len() == key.py_first.len() {
            w.py_first_exact_bonus
        } else {
            0.0
        };
        w.py_first_base + exact - match_len
    } else {
        w.penalty - (pos as f64)
    };
    Some(s)
}

/// `L()` — pyfirst+ 桶：带词边界的拼音首字母串（前一字符非小写时加边界分）。
fn score_py_first_plus(key: &LabelKey, q: &str, w: ScoreWeights) -> Option<f64> {
    let orig_bytes = key.py_first_plus.as_bytes();
    let match_len = orig_bytes.len() as f64;
    let mut best: Option<f64> = None;

    for (pos, _) in key.py_first_plus_lower.match_indices(q) {
        let s = if pos == 0 {
            w.py_first_base - match_len
        } else {
            let mut v = w.penalty - (pos as f64);
            let prev_is_lower = orig_bytes
                .get(pos - 1)
                .is_some_and(|b| b.is_ascii_lowercase());
            if !prev_is_lower {
                v += w.penalty;
            }
            v
        };
        best = Some(best.map_or(s, |prev| prev.max(s)));
        if pos == 0 {
            break;
        }
    }
    best
}

/// `M()` — py 音节驼峰桶：起点必须是大写音节头（如 `PingAn` 允许 `an`，拒绝 `gan`）。
fn score_py_camel(key: &LabelKey, q: &str, label_chars: f64, w: ScoreWeights) -> Option<f64> {
    let orig_bytes = key.py_camel.as_bytes();
    let match_len = orig_bytes.len() as f64;
    let mut best: Option<f64> = None;

    for (pos, _) in key.py_camel_lower.match_indices(q) {
        if !orig_bytes.get(pos).is_some_and(|b| b.is_ascii_uppercase()) {
            continue;
        }
        let end = pos + q.len();
        let ends_on_boundary = end == orig_bytes.len()
            || orig_bytes
                .get(end)
                .is_some_and(|b| b.is_ascii_uppercase());
        let s = if pos == 0 {
            if ends_on_boundary {
                w.py_base - label_chars.min(200.0)
            } else {
                w.py_base - match_len.min(200.0)
            }
        } else {
            let mut v = w.penalty - (pos as f64);
            if ends_on_boundary {
                v += w.penalty;
            }
            v
        };
        best = Some(best.map_or(s, |prev| prev.max(s)));
    }
    best
}

/// `z()` — py+ 词边界桶：非前缀命中起点不能为小写；完整词双侧非小写边界各加分。
fn score_py_plus(key: &LabelKey, q: &str, label_chars: f64, w: ScoreWeights) -> Option<f64> {
    let orig_bytes = key.py_plus.as_bytes();
    let match_len = orig_bytes.len() as f64;
    let mut best: Option<f64> = None;

    for (pos, _) in key.py_plus_lower.match_indices(q) {
        if pos > 0 && orig_bytes.get(pos).is_some_and(|b| b.is_ascii_lowercase()) {
            continue;
        }
        let end = pos + q.len();
        let s = if pos == 0 {
            let next_is_lower = orig_bytes.get(end).is_some_and(|b| b.is_ascii_lowercase());
            if next_is_lower {
                w.py_base - match_len.min(200.0)
            } else {
                w.py_base - label_chars.min(200.0)
            }
        } else {
            let mut v = w.penalty - (pos as f64);
            let first_upper = orig_bytes.get(pos).is_some_and(|b| b.is_ascii_uppercase());
            let last_lower = end
                .checked_sub(1)
                .and_then(|idx| orig_bytes.get(idx))
                .is_some_and(|b| b.is_ascii_lowercase());
            if first_upper && last_lower {
                let next_not_lower = !orig_bytes.get(end).is_some_and(|b| b.is_ascii_lowercase());
                let prev_not_lower = !orig_bytes
                    .get(pos - 1)
                    .is_some_and(|b| b.is_ascii_lowercase());
                if next_not_lower {
                    v += w.penalty;
                }
                if prev_not_lower {
                    v += w.penalty;
                }
            }
            v
        };
        best = Some(best.map_or(s, |prev| prev.max(s)));
    }
    best
}

pub(crate) fn matches_word_initials(
    query: &[String],
    name: &[String],
    query_index: usize,
    name_index: usize,
) -> bool {
    if query_index == query.len() {
        return true;
    }
    if name_index >= name.len() {
        return false;
    }
    let token = &query[query_index];
    if name[name_index].starts_with(token)
        && matches_word_initials(query, name, query_index + 1, name_index + 1)
    {
        return true;
    }

    let mut initials = String::new();
    for end in name_index..name.len() {
        if let Some(first) = name[end].chars().next() {
            initials.push(first);
        }
        if initials == *token && matches_word_initials(query, name, query_index + 1, end + 1) {
            return true;
        }
        if initials.len() >= token.len() {
            break;
        }
    }
    false
}

/// 兼容旧 `search::Entry` 原型入口：使用统一的 6 桶打分算法并按分数降序返回前 8 条。
pub fn search<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let Some(prepared_query) = PreparedQuery::new(query) else {
        return vec![];
    };
    let mut ranked: Vec<(i32, usize, &'a Entry)> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            let prepared = PreparedEntry::new(&entry.name, &[], &entry.aliases, "");
            let score = score_prepared(&prepared, &prepared_query)?;
            Some((score, idx, entry))
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| Ordering::Equal)
    });
    ranked.into_iter().take(8).map(|(_, _, entry)| entry).collect()
}

pub fn move_selection(current: i32, direction: i32, len: usize) -> i32 {
    if len == 0 {
        -1
    } else {
        (current + direction).clamp(0, len as i32 - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Entry> {
        (0..247)
            .map(|i| Entry {
                name: format!("记事本 Fixture App {i:03}"),
                aliases: vec![format!("alpha-{i:03}")],
            })
            .collect()
    }

    #[test]
    fn blank_query_has_no_results() {
        assert!(search(&fixture(), "  ").is_empty());
    }

    #[test]
    fn case_insensitive_query_is_capped_at_eight() {
        assert_eq!(search(&fixture(), "APP").len(), 8);
    }

    #[test]
    fn alias_selects_exact_entry() {
        assert!(search(&fixture(), "alpha-246")[0].name.ends_with("246"));
    }

    #[test]
    fn unicode_matches_without_corruption() {
        assert_eq!(search(&fixture(), "记事本").len(), 8);
    }

    #[test]
    fn no_match_is_empty() {
        assert!(search(&fixture(), "missing").is_empty());
    }

    #[test]
    fn selection_stays_in_bounds() {
        assert_eq!(move_selection(-1, 1, 0), -1);
        assert_eq!(move_selection(-1, 1, 8), 0);
        assert_eq!(move_selection(0, -1, 8), 0);
        assert_eq!(move_selection(7, 1, 8), 7);
    }

    #[test]
    fn camel_initials_beat_infix_substring() {
        let entries = vec![
            Entry {
                name: "Spreadsheet Compare 2013".into(),
                aliases: vec![],
            },
            Entry {
                name: "DeepSeek Harness".into(),
                aliases: vec![],
            },
        ];
        let result = search(&entries, "dsh");
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "DeepSeek Harness");
        assert_eq!(result[1].name, "Spreadsheet Compare 2013");
    }

    #[test]
    fn prefix_beats_word_boundary_which_beats_infix() {
        let entries = vec![
            Entry { name: "Research Tool".into(), aliases: vec![] },
            Entry { name: "File Search".into(), aliases: vec![] },
            Entry { name: "Search Files".into(), aliases: vec![] },
        ];
        let result = search(&entries, "sear");
        assert_eq!(result[0].name, "Search Files");
        assert_eq!(result[1].name, "File Search");
        assert_eq!(result[2].name, "Research Tool");
    }

    #[test]
    fn camel_word_initials_match_common_apps() {
        for (name, query) in [
            ("PyCharm", "pc"),
            ("PowerShell", "ps"),
            ("WeChat", "wc"),
            ("PDFReader", "pr"),
            ("Visual Studio Code", "vsc"),
            ("DeepSeek Harness", "dsh"),
        ] {
            let entry = PreparedEntry::new(name, &[], &[], "");
            let q = PreparedQuery::new(query).unwrap();
            let score = score_prepared(&entry, &q);
            assert!(score.is_some_and(|s| s >= 9000), "{name} should strongly match {query}, got {score:?}");
        }
    }

    #[test]
    fn pinyin_camel_rejects_cross_syllable_false_positives() {
        let ping_an = PreparedEntry::new("平安", &[], &[], "");
        assert_eq!(score_prepared(&ping_an, &PreparedQuery::new("gan").unwrap()), None);
        assert!(score_prepared(&ping_an, &PreparedQuery::new("an").unwrap()).is_some());
        assert!(score_prepared(&ping_an, &PreparedQuery::new("ping").unwrap()).is_some());
        assert!(score_prepared(&ping_an, &PreparedQuery::new("pa").unwrap()).is_some());
    }

    #[test]
    fn mixed_cjk_and_camel_english_matches_initials_and_words() {
        let entry = PreparedEntry::new("微信 WeChat", &[], &[], "");
        for query in ["wx", "wxwc", "wc", "weixin", "wechat"] {
            let score = score_prepared(&entry, &PreparedQuery::new(query).unwrap());
            assert!(score.is_some(), "微信 WeChat should match {query}");
        }
    }

    #[test]
    fn long_query_skips_fuzzy_matching() {
        let entry = PreparedEntry::new("DeepSeek Harness", &[], &[], "");
        let q = PreparedQuery::new(&"a".repeat(81)).unwrap();
        assert!(q.is_long);
        assert_eq!(score_prepared(&entry, &q), None);
    }

    #[test]
    fn camel_word_boundary_beats_lowercase_infix() {
        let camel = PreparedEntry::new("DeepSeek Harness", &[], &[], "");
        let infix = PreparedEntry::new("Myseek", &[], &[], "");
        let q = PreparedQuery::new("seek").unwrap();
        let camel_score = score_prepared(&camel, &q).unwrap();
        let infix_score = score_prepared(&infix, &q).unwrap();
        assert!(
            camel_score > infix_score,
            "camel boundary ({camel_score}) should beat lowercase infix ({infix_score})"
        );
    }

    #[test]
    fn over_is_an_entry_flag_and_does_not_change_scoring() {
        let query = PreparedQuery::new("dsh").unwrap();
        let entry = PreparedEntry::new("DeepSeek Harness", &[], &[], "");
        assert!(!is_over(&entry));
        let score = score_prepared(&entry, &query).unwrap();
        let over = entry.with_over(true);
        assert!(is_over(&over));
        assert_eq!(score_prepared(&over, &query), Some(score));
    }

    #[test]
    fn long_label_en_first_infix_still_matches() {
        let name = format!("Very {} Testing Harness", "long".repeat(27));
        let entry = PreparedEntry::new(&name, &[], &[], "");
        let query = PreparedQuery::new("th").unwrap();
        let key = &entry.primary;
        assert_eq!(key.en_first_lower, "vlth");
        assert_eq!(
            score_en_first(key, &query.raw_lower, name.chars().count() as f64, ScoreWeights::PRIMARY),
            Some(0.0)
        );
        assert!(score_prepared(&entry, &query).is_some());
    }

    #[test]
    fn long_description_alias_ranks_below_strong_matches() {
        let entry = PreparedEntry::new(
            "x64_x86 Cross Tools Command Prompt for VS 2022",
            &[],
            &["Open Visual Studio 2022 Tools Command Prompt for targeting x86 with x64-hosted tools".into()],
            "",
        );
        let query = PreparedQuery::new("wx").unwrap();
        let weak = score_prepared(&entry, &query).unwrap();
        let strong = PreparedEntry::new("微信", &[], &[], "");
        assert!(weak < score_prepared(&strong, &query).unwrap());
    }

    #[test]
    fn long_query_falls_back_to_substring() {
        let query = PreparedQuery::new(&"document viewer ".repeat(6)).unwrap();
        assert!(query.is_long);
        let text = format!("Long Tail {}Tool", "Document-Viewer ".repeat(6));
        let title = PreparedEntry::new(&text, &[], &[], "");
        let description = PreparedEntry::new("Viewer", &[], &[], &text);
        assert_eq!(score_prepared(&title, &query), Some(20));
        assert_eq!(score_prepared(&description, &query), Some(10));
        let short = PreparedEntry::new("Long Tail Document Viewer", &[], &[], "");
        assert_eq!(score_prepared(&short, &query), None);
    }

    #[test]
    fn long_query_ignores_commands_aliases_and_empty_normalized_input() {
        let text = "x".repeat(81);
        let query = PreparedQuery::new(&text).unwrap();
        let entry = PreparedEntry::new("Viewer", &[text.clone()], &[text], "");
        assert_eq!(score_prepared(&entry, &query), None);
        let punctuation = PreparedQuery::new(&"!".repeat(81)).unwrap();
        assert_eq!(score_prepared(&entry, &punctuation), None);
    }

    #[test]
    fn long_query_threshold_preserves_normal_search_at_eighty_chars() {
        let text = "a".repeat(81);
        let entries = [Entry { name: text.clone(), aliases: vec![] }];
        assert_eq!(search(&entries, &text).len(), 1);
        let entry = PreparedEntry::new("Tool", &[], &[text.clone()], "");
        assert!(score_prepared(&entry, &PreparedQuery::new(&text[..80]).unwrap()).is_some());
        assert_eq!(score_prepared(&entry, &PreparedQuery::new(&text).unwrap()), None);
    }

    #[test]
    fn polyphonic_phrases_use_contextual_readings() {
        for (word, expected) in [
            ("长大", "zhangda"),
            ("生长", "shengzhang"),
            ("乐器", "yueqi"),
            ("归还", "guihuan"),
            ("为了", "weile"),
            ("和面", "huomian"),
            ("出差", "chuchai"),
            ("传记", "zhuanji"),
            ("首都", "shoudu"),
            ("投降", "touxiang"),
            ("落枕", "laozhen"),
            ("淹没", "yanmo"),
            ("掉色", "diaoshai"),
            ("反省", "fanxing"),
            ("似的", "shide"),
            ("提防", "difang"),
            ("系鞋带", "jixiedai"),
            ("着急", "zhaoji"),
            ("行业", "hangye"),
            ("换行", "huanhang"),
            ("行距", "hangju"),
            ("行号", "hanghao"),
            ("成长", "chengzhang"),
            ("增长", "zengzhang"),
            ("重试", "chongshi"),
            ("重连", "chonglian"),
            ("重建", "chongjian"),
            ("重装", "chongzhuang"),
            ("重做", "chongzuo"),
            ("重定向", "chongdingxiang"),
            ("调用", "diaoyong"),
            ("调取", "diaoqu"),
            ("乐队", "yuedui"),
            ("乐谱", "yuepu"),
            ("还款", "huankuan"),
            ("返还", "fanhuan"),
            ("着色", "zhuose"),
        ] {
            assert_eq!(LabelKey::new(word).py_camel_lower, expected, "{word}");
        }
    }

    #[test]
    fn polyphonic_defaults_still_work_without_overrides() {
        for (word, expected) in [
            ("行走", "xingzou"),
            ("长城", "changcheng"),
            ("重要", "zhongyao"),
            ("快乐", "kuaile"),
            ("还有", "haiyou"),
            ("调整", "tiaozheng"),
            ("看着", "kanzhe"),
        ] {
            assert_eq!(LabelKey::new(word).py_camel_lower, expected, "{word}");
        }
        assert_eq!(LabelKey::new("行走").py_first, "xz");
        assert_eq!(LabelKey::new("系鞋带").py_first, "jxd");
    }
}
