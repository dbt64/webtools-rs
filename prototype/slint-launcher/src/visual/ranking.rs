//! 查询结果排序权重、内置动作条目与网址记忆键辅助函数。

use super::*;
use serde_json::Value;

pub(crate) fn website_recent_key(site: &Value) -> String {
    let id = site["id"].as_str().unwrap_or_default();
    let name = site["name"].as_str().unwrap_or_default();
    format!("webtools.websites/{id}/{name}")
}

// 内置动作需要原始输入，不能当作 Windows 可执行文件启动。
pub(super) struct BuiltinCommand {
    pub(super) entry: crate::search::PreparedEntry,
    pub(super) subtitle: &'static str,
    pub(super) badge: &'static str,
    pub(super) icon: &'static str,
    pub(super) target: fn(String) -> Target,
}

pub(super) fn builtin_commands() -> &'static [BuiltinCommand] {
    use crate::search::PreparedEntry;
    static COMMANDS: std::sync::OnceLock<[BuiltinCommand; 2]> = std::sync::OnceLock::new();
    COMMANDS.get_or_init(|| [
        BuiltinCommand {
            entry: PreparedEntry::new("翻译", &[], &[], "").with_over(true),
            subtitle: "使用 Translation 2.0 翻译",
            badge: "Ctrl+↵",
            icon: "translate",
            target: Target::Translation,
        },
        BuiltinCommand {
            entry: PreparedEntry::new("文件搜索", &[], &[], "").with_over(true),
            subtitle: "使用 Everything 搜索",
            badge: "file:",
            icon: "folder",
            target: Target::SearchFiles,
        },
    ])
}

// Strong application matches should compete with direct website-name matches in
// the general launcher, including Chinese pinyin initials such as "wx".
#[cfg(test)]
pub(super) fn local_rank(score: i32, application: bool, remembered: bool) -> i32 {
    local_rank_with_recency(score, application, remembered, None)
}

pub(super) fn local_rank_with_recency(
    score: i32,
    application: bool,
    remembered: bool,
    recent_position: Option<usize>,
) -> i32 {
    let source_bonus = if application {
        if score >= 6000 { 4000 } else { 1000 }
    } else {
        0
    };
    // 精确查询记忆可跨越相邻主名/前缀档位；最近使用列表提供最多 +50 的轻量同档近因加权，
    // 既让常用应用在同分候选中自然置顶，又不会让弱匹配反超直接命中。
    let recency_bonus = if application {
        recent_position
            .and_then(|pos| 50usize.checked_sub(pos))
            .unwrap_or(0) as i32
    } else {
        0
    };
    score + source_bonus + if remembered { 750 } else { 0 } + recency_bonus
}

#[cfg(test)]
mod ranking_tests {
    use super::{index, local_rank};

    #[test]
    fn a_query_selection_can_beat_a_neighboring_exact_name_match() {
        for (name, preferred) in [("Clash", "Clash Verge"), ("Editor", "Editor Pro"), ("终端", "终端工具")] {
            let exact = index::score_entry(name, &[], "", name).unwrap();
            let prefix = index::score_entry(preferred, &[], "", name).unwrap();
            assert!(local_rank(prefix, true, true) > local_rank(exact, true, false), "{preferred}");
            assert!(local_rank(prefix, true, false) < local_rank(exact, true, false));
        }
    }

    #[test]
    fn application_initials_beat_website_prefix_for_normal_search() {
        let app = index::score_entry("微信", &[], "", "wx").unwrap();
        let website = index::score_entry("wx.mail.qq.com", &[], "", "wx").unwrap();
        assert!(local_rank(app, true, false) > local_rank(website, false, false));
    }

    #[test]
    fn old_selection_is_a_small_bonus_not_an_unconditional_first_place() {
        let weak = index::score_entry("微信开发者工具", &[], "", "wx").unwrap();
        let exact = index::score_entry("wx", &[], "", "wx").unwrap();
        assert!(local_rank(weak, true, true) < local_rank(exact, true, false));
        assert!(local_rank(weak, true, true) > local_rank(weak, true, false));
    }

    #[test]
    fn direct_website_match_beats_weak_application_metadata_match() {
        let website = index::score_entry("wx.mail.qq.com", &[], "", "wx.mail.qq.com").unwrap();
        let app = index::score_entry("工具", &[], "wx.mail.qq.com", "wx.mail.qq.com").unwrap();
        assert!(local_rank(website, false, false) > local_rank(app, true, false));
    }

    #[test]
    fn recency_breaks_equal_tier_ties_without_overriding_stronger_matches() {
        let vs_code = index::score_entry("Visual Studio Code", &[], "", "vs").unwrap();
        let vs_2022 = index::score_entry("Visual Studio 2022", &[], "", "vs").unwrap();
        assert_eq!(vs_code, vs_2022);
        assert!(
            super::local_rank_with_recency(vs_code, true, false, Some(0))
                > super::local_rank_with_recency(vs_2022, true, false, None)
        );
        // 近因加权不能让弱子串反超前缀命中
        let infix = index::score_entry("Spreadsheet Compare 2013", &[], "", "dsh").unwrap();
        let camel = index::score_entry("DeepSeek Harness", &[], "", "dsh").unwrap();
        assert!(
            super::local_rank_with_recency(camel, true, false, None)
                > super::local_rank_with_recency(infix, true, false, Some(0))
        );
    }

    #[test]
    fn over_search_builtin_actions_preserve_query_and_prefix_modes() {
        let empty = serde_json::json!([]);
        let settings = serde_json::json!({});
        let icons = std::collections::HashMap::new();
        let build = |query: &str| super::build(query, &empty, &[], &settings, &icons, None);
        for input in ["zzzz", "翻译", "文件搜索", &"!".repeat(81)] {
            let (rows, targets) = build(input);
            assert_eq!(rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["翻译", "文件搜索"]);
            assert!(matches!(
                targets.as_slice(),
                [super::Target::Translation(t), super::Target::SearchFiles(f)] if t == input && f == input
            ));
        }
        for input in ["", " ", "/zzzz", "file:zzzz"] {
            assert!(build(input).1.is_empty());
        }
        assert!(matches!(build("?zzzz").1.as_slice(), [super::Target::WebSearch(_)]));
    }

    #[test]
    fn saved_url_matches_long_queries_and_tail_after_alias_cutoff() {
        let prefix = "https://example.org/";
        let suffix = "/unique-tail";
        for len in [128, 129, 180] {
            let url = format!("{prefix}{}{suffix}", "a".repeat(len - prefix.len() - suffix.len()));
            let sites = serde_json::json!([{"id":"s","name":"Docs","url":url}]);
            for term in [&url[..80], &url[..81], "unique-tail", &url] {
                let (_, targets) = super::build(&format!("/{term}"), &sites, &[], &serde_json::json!({}),
                    &std::collections::HashMap::new(), None);
                assert!(matches!(targets.as_slice(), [super::Target::SavedWebsite { .. }]), "{len}: {term}");
            }
        }
    }

    #[test]
    fn legacy_translation_projection_uses_native_text_handoff() {
        let projection = webtools_ipc::projection::parse_projection(&serde_json::json!({
            "projectionVersion": 2, "hostSessionId": "test", "revision": 1,
            "features": [{ "ref": {"pluginId":"webtools.translation", "featureId":"translate-text"},
                "pluginName":"翻译", "title":"翻译", "commands":["Translate"],
                "acceptedContexts":[], "featureKind":"built-in", "iconToken":"translate" }]
        })).unwrap();
        let (_, targets) = super::build("Translate", &serde_json::json!([]), &projection.features,
            &serde_json::json!({}), &std::collections::HashMap::new(), None);
        assert!(matches!(targets.as_slice(), [super::Target::Translation(t), super::Target::SearchFiles(_)] if t == "Translate"));
    }

    #[test]
    fn over_search_projection_keeps_normal_hits_first_and_translation_unique() {
        let projection = webtools_ipc::projection::parse_projection(&serde_json::json!({
            "projectionVersion": 2, "hostSessionId": "test", "revision": 1,
            "features": [
                { "ref": {"pluginId":"webtools.translation", "featureId":"translate-text"},
                  "pluginName":"翻译", "title":"翻译", "commands":["dsh"], "over":true,
                  "acceptedContexts":[], "featureKind":"built-in", "iconToken":"translate" },
                { "ref": {"pluginId":"org.example.tools", "featureId":"send"},
                  "pluginName":"工具", "title":"发送文本", "commands":["dsh"], "over":true,
                  "acceptedContexts":[{"type":"text","sources":["launcher-input"]}],
                  "featureKind":"runtime-v3", "iconToken":"plugin" },
                { "ref": {"pluginId":"org.example.tools", "featureId":"open"},
                  "pluginName":"工具", "title":"DeepSeek Harness", "commands":[],
                  "acceptedContexts":[], "featureKind":"runtime-v3", "iconToken":"plugin" }
            ]
        })).unwrap();
        let (rows, targets) = super::build(
            "dsh", &serde_json::json!([]), &projection.features, &serde_json::json!({}),
            &std::collections::HashMap::new(), None,
        );
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
                   ["DeepSeek Harness", "翻译", "文件搜索", "发送文本"]);
        assert!(matches!(
            targets.as_slice(),
            [super::Target::Feature { .. }, super::Target::Translation(_), super::Target::SearchFiles(_),
             super::Target::Feature { launcher_text: Some(text), .. }] if text == "dsh"
        ));
    }

    #[test]
    fn recent_search_promotes_plugin_before_group_limits_and_keeps_actions_aligned() {
        let mut features: Vec<_> = (0..6).map(|i| serde_json::json!({
            "ref": {"pluginId":"plugin", "featureId":format!("other-{i}")},
            "pluginName":"Tools", "title":format!("Trans{i}"), "commands":[],
            "acceptedContexts":[], "featureKind":"runtime-v3", "iconToken":"plugin"
        })).collect();
        features.push(serde_json::json!({
            "ref": {"pluginId":"plugin","featureId":"feature"},
            "pluginName":"Tools", "title":"Translate", "commands":[],
            "acceptedContexts":[], "featureKind":"runtime-v3", "iconToken":"plugin"
        }));
        let projection = webtools_ipc::projection::parse_projection(&serde_json::json!({
            "projectionVersion":2,"hostSessionId":"test","revision":1,"features":features
        })).unwrap();
        let sites = serde_json::json!([{"id":"s","name":"Trans","url":"https://example.test/"}]);
        let build = |keys: &[String]| super::build_with_memory(
            "trans", None, &sites, &projection.features, &serde_json::json!({}),
            &std::collections::HashMap::new(), None, &[], keys, None,
        );
        let (before, _) = build(&[]);
        assert_eq!(before[0].title.as_str(), "Trans");
        assert!(!before.iter().any(|row| row.title.as_str() == "Translate"));
        let mut store = webtools_ipc::state::LauncherStateStore::memory();
        store.record_recent("plugin/feature/Translate".into()).unwrap();
        let (rows, targets) = build(store.recent_cmd_keys());
        assert_eq!(rows[0].title.as_str(), "Translate");
        assert!(matches!(&targets[0], super::Target::Feature { feature, .. } if feature == "feature"));
        assert_eq!(rows[1].title.as_str(), "Trans");
        assert!(matches!(&targets[1], super::Target::SavedWebsite { .. }));
        assert_eq!(rows.len(), before.len());
        assert!(matches!(targets.last(), Some(super::Target::SearchFiles(_))));
    }

    #[test]
    fn recent_website_wins_before_truncation_and_does_not_store_url() {
        let mut sites: Vec<_> = (0..8).map(|i| serde_json::json!({
            "id":format!("s{i}"),"name":format!("Trans{i}"),"url":"https://example.test/"
        })).collect();
        sites.push(serde_json::json!({"id":"saved","name":"MyTranslator","url":"https://example.test/private"}));
        let recent_key = super::website_recent_key(&sites[8]);
        assert_eq!(recent_key, "webtools.websites/saved/MyTranslator");
        let (rows, targets) = super::build_with_memory(
            "trans", None, &serde_json::Value::Array(sites), &[], &serde_json::json!({}),
            &std::collections::HashMap::new(), None, &[], &[recent_key], None,
        );
        assert_eq!(rows[0].title.as_str(), "MyTranslator");
        assert!(matches!(&targets[0], super::Target::SavedWebsite { url, .. } if url.ends_with("/private")));
        assert_eq!(rows.len(), 10);
    }

    #[test]
    fn long_search_queries_keep_substrings_and_fallback_actions() {
        let websites = serde_json::json!([
            {"id":"long","name":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","url":"https://example.test/"}
        ]);
        let long_query = "a".repeat(81);
        let (rows, targets) = super::build(
            &long_query,
            &websites,
            &[],
            &serde_json::json!({}),
            &std::collections::HashMap::new(),
            None,
        );
        assert!(matches!(
            targets.as_slice(),
            [super::Target::SavedWebsite { .. }, super::Target::Translation(_), super::Target::SearchFiles(_)]
        ));
        assert_eq!(rows[1].title.as_str(), "翻译");
    }
}
