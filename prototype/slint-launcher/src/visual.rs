use super::*;
use serde_json::Value;
use webtools_ipc::projection::FeatureRow;

#[derive(Clone)]
pub(crate) enum Target {
    Application(std::sync::Arc<index::Index>, usize),
    SavedWebsite { url: String, recent_key: String },
    Website(String),
    Feature {
        plugin: String,
        feature: String,
        launcher_text: Option<String>,
    },
    FeatureWithSelection {
        plugin: String,
        feature: String,
        selection: webtools_ipc::projection::Selection,
    },
    Translation(String),
    WebSearch(String),
    SearchFiles(String),
    FilePath(String),
    RevealFile(String),
}

pub(crate) fn website_recent_key(site: &Value) -> String {
    let id = site["id"].as_str().unwrap_or_default();
    let name = site["name"].as_str().unwrap_or_default();
    format!("webtools.websites/{id}/{name}")
}

// 内置动作需要原始输入，不能当作 Windows 可执行文件启动。
struct BuiltinCommand {
    entry: crate::search::PreparedEntry,
    subtitle: &'static str,
    badge: &'static str,
    icon: &'static str,
    target: fn(String) -> Target,
}

fn builtin_commands() -> &'static [BuiltinCommand] {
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
fn local_rank(score: i32, application: bool, remembered: bool) -> i32 {
    local_rank_with_recency(score, application, remembered, None)
}

fn local_rank_with_recency(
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

std::thread_local! {
    static SURFACE_CREATE_HOOK: std::cell::Cell<windows_sys::Win32::UI::WindowsAndMessaging::HHOOK> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
    static SURFACE_SHOW_HOOK: std::cell::Cell<windows_sys::Win32::UI::WindowsAndMessaging::HHOOK> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
}

pub(crate) fn resolve_web_engine(
    settings: &Value,
    override_id: Option<&str>,
) -> (String, String, String, Vec<crate::WebEngineOption>) {
    let preferred = override_id
        .filter(|id| !id.is_empty())
        .or_else(|| settings["defaultSearchEngineId"].as_str())
        .unwrap_or("google");
    let enabled: Vec<(String, String, String)> = settings["searchEngines"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| row["enabled"] == true)
                .filter_map(|row| {
                    let id = row["id"].as_str()?.trim();
                    let name = row["name"].as_str()?.trim();
                    let template = row["template"].as_str()?.trim();
                    if id.is_empty() || name.is_empty() || template.is_empty() {
                        None
                    } else {
                        Some((id.to_string(), name.to_string(), template.to_string()))
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let active = enabled
        .iter()
        .find(|(id, _, _)| id == preferred)
        .or_else(|| enabled.first())
        .cloned()
        .unwrap_or_else(|| {
            (
                "google".to_string(),
                "Google".to_string(),
                "https://www.google.com/search?q=%s".to_string(),
            )
        });

    let options = enabled
        .into_iter()
        .map(|(id, name, _)| crate::WebEngineOption {
            active: id == active.0,
            id: id.into(),
            name: name.into(),
        })
        .collect();

    (active.0, active.1, active.2, options)
}

#[cfg(test)]
pub(crate) fn build(
    raw_query: &str,
    websites: &Value,
    features: &[FeatureRow],
    settings: &Value,
    saved_icons: &std::collections::HashMap<String, slint::Image>,
    remembered_app_id: Option<&str>,
) -> (Vec<VisualRow>, Vec<Target>) {
    build_with_engine(raw_query, websites, features, settings, saved_icons, remembered_app_id, None)
}

#[cfg(test)]
pub(crate) fn build_with_engine(
    raw_query: &str,
    websites: &Value,
    features: &[FeatureRow],
    settings: &Value,
    saved_icons: &std::collections::HashMap<String, slint::Image>,
    remembered_app_id: Option<&str>,
    engine_override: Option<&str>,
) -> (Vec<VisualRow>, Vec<Target>) {
    build_with_memory(
        raw_query,
        None,
        websites,
        features,
        settings,
        saved_icons,
        remembered_app_id,
        &[],
        &[],
        engine_override,
    )
}

pub(crate) fn build_with_memory(
    raw_query: &str,
    index: Option<std::sync::Arc<index::Index>>,
    websites: &Value,
    features: &[FeatureRow],
    settings: &Value,
    saved_icons: &std::collections::HashMap<String, slint::Image>,
    remembered_app_id: Option<&str>,
    recent_app_ids: &[String],
    recent_cmd_keys: &[String],
    engine_override: Option<&str>,
) -> (Vec<VisualRow>, Vec<Target>) {
    let raw_query = raw_query.trim();
    if raw_query.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if raw_query
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        return (Vec::new(), Vec::new());
    }
    if let Some(query) = raw_query.strip_prefix('?') {
        let query = query.trim();
        if query.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let (_, engine_name, template, _) = resolve_web_engine(settings, engine_override);
        let title = format!("搜索网页：{query}");
        return (
            vec![VisualRow {
                title: title.as_str().into(),
                title_parts: highlight_parts(&title, query),
                subtitle: format!("使用 {engine_name} 在默认浏览器中搜索").into(),
                badge: engine_name.into(),
                icon_index: -1,
                icon_token: "search".into(),
                ..Default::default()
            }],
            vec![Target::WebSearch(
                template.replace("%s", &percent_encode(query)),
            )],
        );
    }

    let saved_only = raw_query.starts_with('/');
    let query = if saved_only {
        raw_query[1..].trim()
    } else {
        raw_query
    };
    let Some(prepared_query) = crate::search::PreparedQuery::new(query) else {
        return (Vec::new(), Vec::new());
    };
    const LOCAL_LIMIT: usize = 8;
    const FEATURE_LIMIT: usize = 6;
    let mut local = Vec::new();
    let mut over_apps = Vec::new();
    // 长查询只匹配归一化子串。纯标点等输入仍保留下方的兜底动作。
    let can_match = !prepared_query.is_long || !prepared_query.normalized.is_empty();
    if let Some(index) = index.as_ref().filter(|_| !saved_only) {
        for hit in index.search_prepared(&prepared_query, index.apps.len(), recent_cmd_keys) {
            let app = &index.apps[hit.index];
            let rank = local_rank_with_recency(
                hit.score,
                true,
                remembered_app_id == Some(app.id.as_str()),
                recent_app_ids.iter().position(|id| id == &app.id),
            );
            let item = (
                hit.recent_rank,
                rank,
                app.name.clone(),
                Target::Application(index.clone(), hit.index),
                String::new(),
            );
            if app.is_over() {
                over_apps.push(item);
            } else {
                local.push(item);
            }
        }
    }
    if can_match {
        if let Some(items) = websites.as_array() {
            for site in items {
                let name = site["name"].as_str().unwrap_or_default();
                let url = site["url"].as_str().unwrap_or_default();
                let description = site["description"].as_str().unwrap_or_default();
                let aliases = vec![url.to_string()];
                // Preserve full URL substring matches without generating unbounded pinyin keys.
                let Some(score) = index::score_entry_prepared(name, &[], &aliases, description, &prepared_query)
                    .or_else(|| {
                        let needle = &prepared_query.normalized;
                        (!needle.is_empty() && (prepared_query.is_long || url.len() > 128)
                            && webtools_ipc::state::normalize_query(url).contains(needle))
                            .then_some(10)
                    })
                else {
                    continue;
                };
                let recent_key = website_recent_key(site);
                local.push((
                    index::recent_rank(recent_cmd_keys, &recent_key),
                    score,
                    name.to_string(),
                    Target::SavedWebsite { url: url.into(), recent_key },
                    site["id"].as_str().unwrap_or_default().to_string(),
                ));
            }
        }
        local.sort_by(|left, right| {
            left.0.cmp(&right.0)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| {
                    matches!(right.3, Target::Application(..))
                        .cmp(&matches!(left.3, Target::Application(..)))
                })
                .then_with(|| index::compare_names_zh(&left.2, &right.2))
        });
        local.truncate(LOCAL_LIMIT);
    }

    let mut normal = Vec::new();
    let mut over = Vec::new();
    let remaining = LOCAL_LIMIT.saturating_sub(local.len());
    for (recent, _, name, target, icon_key) in local.into_iter().chain(over_apps.into_iter().take(remaining)) {
        let (subtitle, badge, glyph, icon_token, icon) = match &target {
            Target::Application(index, position) => {
                let app = &index.apps[*position];
                (
                    "本地应用".to_string(),
                    "应用".to_string(),
                    "⌘".to_string(),
                    String::new(),
                    icons::for_entry(&app.launch),
                )
            }
            Target::SavedWebsite { url, .. } => (
                url.clone(),
                "网址".to_string(),
                crate::launcher_shortcuts::website_initial(url),
                "link".to_string(),
                saved_icons.get(&icon_key).cloned(),
            ),
            _ => unreachable!(),
        };
        let row = VisualRow {
            title: name.into(),
            subtitle: subtitle.into(),
            badge: badge.into(),
            glyph: glyph.into(),
            icon_token: icon_token.into(),
            icon_index: -1,
            has_icon: icon.is_some(),
            icon: icon.unwrap_or_default(),
            ..Default::default()
        };
        if matches!(&target, Target::Application(index, pos) if index.apps[*pos].is_over()) {
            over.push((row, target));
        } else {
            normal.push((recent, row, target));
        }
    }

    if !saved_only {
        let is_translation = |feature: &FeatureRow| {
            feature.plugin_id == "webtools.translation" && feature.feature_id == "translate-text"
        };
        let mut feature_hits = Vec::new();
        let mut over_features = Vec::new();
        for feature in features {
            // Older projection caches omit 'over'. Always hand translation the exact query.
            if feature.feature_kind == "declarative-compatibility" || is_translation(feature) {
                continue;
            }
            let accepts_text = feature.accepted_contexts.iter().any(|context| {
                context.kind == webtools_ipc::projection::ContextKind::Text
                    && context.sources.iter().any(|source| source == "launcher-input")
            });
            if feature.over {
                // 翻译使用专用文本交接；只有可从启动器调用的插件才能作为兜底。
                let send_text = accepts_text && query.len() <= webtools_ipc::contract::MAX_TEXT_LAUNCHER;
                if send_text || feature.is_general() {
                    over_features.push((usize::MAX, 0, feature, send_text));
                }
                continue;
            }
            if !can_match {
                continue;
            }
            let extra = feature.accepted_contexts.iter()
                .flat_map(|context| context.sources.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(score) = index::score_entry_prepared(
                &feature.title,
                &feature.commands,
                std::slice::from_ref(&feature.plugin_name),
                &extra,
                &prepared_query,
            ) {
                let recent = if recent_cmd_keys.is_empty() {
                    usize::MAX
                } else {
                    index::recent_rank(recent_cmd_keys, &feature.recent_key())
                };
                feature_hits.push((recent, score, feature, accepts_text));
            }
        }
        feature_hits.sort_by(|left, right| {
            left.0.cmp(&right.0)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| index::compare_names_zh(&left.2.title, &right.2.title))
        });
        feature_hits.truncate(FEATURE_LIMIT);
        let remaining = FEATURE_LIMIT.saturating_sub(feature_hits.len());
        for (recent, _, feature, accepts_text) in feature_hits.into_iter().chain(over_features.into_iter().take(remaining)) {
            let icon = saved_icons
                .get(&format!("{}/{}", feature.plugin_id, feature.feature_id))
                .cloned()
                .or_else(|| {
                    feature
                        .icon_data_url
                        .as_deref()
                        .and_then(icons::from_data_url)
                });
            let row = VisualRow {
                title: feature.title.as_str().into(),
                subtitle: feature.plugin_name.as_str().into(),
                badge: "插件".into(),
                icon_index: -1,
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                icon_token: feature.icon_token.as_str().into(),
                ..Default::default()
            };
            let target = Target::Feature {
                plugin: feature.plugin_id.clone(),
                feature: feature.feature_id.clone(),
                launcher_text: accepts_text.then(|| query.to_string()),
            };
            if feature.over {
                over.push((row, target));
            } else {
                normal.push((recent, row, target));
            }
        }
        // 先按各组上限取候选，再跨组稳定置顶。行和动作始终一起移动。
        if !recent_cmd_keys.is_empty() {
            normal.sort_by_key(|(recent, _, _)| *recent);
        }
        for command in builtin_commands() {
            let target = (command.target)(query.to_string());
            if !crate::search::is_over(&command.entry)
                || !crate::search::over_allowed(&command.entry, &prepared_query)
                || (matches!(target, Target::Translation(_)) && query.chars().count() > 20_000)
            {
                continue;
            }
            let row = VisualRow {
                title: command.entry.primary.raw.as_str().into(),
                subtitle: format!("{}“{query}”", command.subtitle).into(),
                badge: command.badge.into(),
                icon_index: -1,
                icon_token: command.icon.into(),
                ..Default::default()
            };
            normal.push((usize::MAX, row, target));
        }
    }
    normal.into_iter()
        .map(|(_, row, target)| (row, target))
        .chain(over)
        .map(|(mut row, target)| {
            row.title_parts = highlight_parts(row.title.as_str(), query);
            (row, target)
        })
        .unzip()
}

fn is_http_url_candidate(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

fn default_search_engine(settings: &Value) -> (&str, &str) {
    let engine_id = settings["defaultSearchEngineId"]
        .as_str()
        .unwrap_or("google");
    let engine = settings["searchEngines"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["id"] == engine_id && row["enabled"] == true)
        })
        .or_else(|| {
            settings["searchEngines"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["enabled"] == true))
        });
    let template = engine
        .and_then(|row| row["template"].as_str())
        .unwrap_or("https://www.google.com/search?q=%s");
    let name = engine
        .and_then(|row| row["name"].as_str())
        .unwrap_or("网页搜索");
    (template, name)
}

/// 为剪贴板胶囊载荷（文本/网址/文件/图像）构建“处理功能”候选列表，并支持二级关键词过滤
pub(crate) fn build_for_clipboard(
    payload: &crate::clipboard::ClipboardPayload,
    filter_query: &str,
    features: &[FeatureRow],
    settings: &Value,
    saved_icons: &std::collections::HashMap<String, slint::Image>,
) -> (Vec<VisualRow>, Vec<Target>) {
    let filter = filter_query.trim();
    let prepared_filter = crate::search::PreparedQuery::new(filter);
    let mut candidates: Vec<(i32, VisualRow, Target)> = Vec::new();

    let push_candidate = |list: &mut Vec<(i32, VisualRow, Target)>,
                          base_priority: i32,
                          aliases: &[String],
                          row: VisualRow,
                          target: Target| {
        if let Some(ref query) = prepared_filter {
            if let Some(score) = index::score_entry_prepared(
                row.title.as_str(),
                &[],
                aliases,
                row.subtitle.as_str(),
                query,
            ) {
                list.push((score + base_priority, row, target));
            }
        } else {
            list.push((base_priority, row, target));
        }
    };

    let feature_icon = |feature: &FeatureRow| -> Option<slint::Image> {
        saved_icons
            .get(&format!("{}/{}", feature.plugin_id, feature.feature_id))
            .cloned()
            .or_else(|| {
                feature
                    .icon_data_url
                    .as_deref()
                    .and_then(icons::from_data_url)
            })
    };

    match payload {
        crate::clipboard::ClipboardPayload::Text(text) => {
            let trimmed = text.trim();
            let preview = payload.capsule_label();
            let is_url = is_http_url_candidate(trimmed);
            if is_url {
                push_candidate(
                    &mut candidates,
                    1200,
                    &["url".into(), "open".into(), "打开网址".into(), "网页".into()],
                    VisualRow {
                        title: "打开网址".into(),
                        subtitle: trimmed.into(),
                        badge: "网址".into(),
                        icon_token: "link".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::Website(trimmed.to_owned()),
                );
            }
            if trimmed.chars().count() <= 20_000 {
                push_candidate(
                    &mut candidates,
                    1100,
                    &["translate".into(), "fanyi".into(), "翻译".into()],
                    VisualRow {
                        title: "翻译".into(),
                        subtitle: format!("使用 Translation 2.0 翻译“{preview}”").into(),
                        badge: "Ctrl+↵".into(),
                        icon_index: -1,
                        icon_token: "translate".into(),
                        ..Default::default()
                    },
                    Target::Translation(text.clone()),
                );
            }
            if !text.contains('\n') && trimmed.chars().count() <= 120 {
                push_candidate(
                    &mut candidates,
                    1000,
                    &["file".into(), "search".into(), "文件搜索".into()],
                    VisualRow {
                        title: "搜索文件".into(),
                        subtitle: format!("使用 Everything 搜索“{preview}”").into(),
                        badge: "file:".into(),
                        icon_token: "folder".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::SearchFiles(trimmed.to_owned()),
                );
            }
            let (template, engine_name) = default_search_engine(settings);
            let encoded = percent_encode(trimmed);
            let search_url = if template.contains("%s") {
                template.replace("%s", &encoded)
            } else {
                format!("{template}{encoded}")
            };
            push_candidate(
                &mut candidates,
                900,
                &["web".into(), "search".into(), "网页搜索".into(), engine_name.to_owned()],
                VisualRow {
                    title: format!("使用 {engine_name} 搜索").into(),
                    subtitle: format!("搜索“{preview}”").into(),
                    badge: "网页".into(),
                    icon_token: "search".into(),
                    icon_index: -1,
                    ..Default::default()
                },
                Target::WebSearch(search_url),
            );

            for feature in features {
                if feature.feature_kind == "declarative-compatibility"
                    || (feature.plugin_id == "webtools.translation"
                        && feature.feature_id == "translate-text")
                {
                    continue;
                }
                let matched_source = ["clipboard", "launcher-input"]
                    .into_iter()
                    .find(|candidate_source| {
                        let within_limit = if *candidate_source == "launcher-input" {
                            text.len() <= webtools_ipc::contract::MAX_TEXT_LAUNCHER
                        } else {
                            text.len() <= webtools_ipc::contract::MAX_TEXT_SUPER_PANEL
                        };
                        within_limit
                            && feature.accepted_contexts.iter().any(|rule| {
                                rule.kind == webtools_ipc::projection::ContextKind::Text
                                    && rule.sources.iter().any(|s| s == candidate_source)
                                    && match rule.text_match.as_deref() {
                                        None => true,
                                        Some("http-url") => is_url,
                                        Some(_) => false,
                                    }
                            })
                    });
                let Some(matched_source) = matched_source else {
                    continue;
                };
                let icon = feature_icon(feature);
                let mut aliases = vec![feature.plugin_name.clone()];
                aliases.extend(feature.commands.iter().cloned());
                let target = if matched_source == "launcher-input" {
                    Target::Feature {
                        plugin: feature.plugin_id.clone(),
                        feature: feature.feature_id.clone(),
                        launcher_text: Some(text.clone()),
                    }
                } else {
                    Target::FeatureWithSelection {
                        plugin: feature.plugin_id.clone(),
                        feature: feature.feature_id.clone(),
                        selection: webtools_ipc::projection::Selection {
                            kind: webtools_ipc::projection::ContextKind::Text,
                            source: matched_source.into(),
                            text: Some(text.clone()),
                            items: Vec::new(),
                        },
                    }
                };
                push_candidate(
                    &mut candidates,
                    950,
                    &aliases,
                    VisualRow {
                        title: feature.title.as_str().into(),
                        subtitle: feature.plugin_name.as_str().into(),
                        badge: "插件".into(),
                        icon_index: -1,
                        has_icon: icon.is_some(),
                        icon: icon.unwrap_or_default(),
                        icon_token: feature.icon_token.as_str().into(),
                        ..Default::default()
                    },
                    target,
                );
            }
        }
        crate::clipboard::ClipboardPayload::Files(paths) => {
            let selection_items: Vec<(webtools_ipc::projection::ContextKind, String)> = paths
                .iter()
                .map(|p| {
                    let kind = if std::path::Path::new(p).is_dir() {
                        webtools_ipc::projection::ContextKind::Directories
                    } else {
                        webtools_ipc::projection::ContextKind::Files
                    };
                    (kind, p.clone())
                })
                .collect();
            let first_kind = selection_items
                .first()
                .map(|(k, _)| *k)
                .unwrap_or(webtools_ipc::projection::ContextKind::Files);
            let selection = webtools_ipc::projection::Selection {
                kind: first_kind,
                source: "explorer-selection".into(),
                text: None,
                items: selection_items,
            };

            if let Some(first) = paths.first() {
                push_candidate(
                    &mut candidates,
                    1150,
                    &["open".into(), "打开".into()],
                    VisualRow {
                        title: if paths.len() == 1 {
                            "打开文件或文件夹".into()
                        } else {
                            format!("打开首个项目（共 {} 项）", paths.len()).into()
                        },
                        subtitle: first.as_str().into(),
                        badge: "文件".into(),
                        icon_token: "folder".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::FilePath(first.clone()),
                );
                push_candidate(
                    &mut candidates,
                    1050,
                    &["reveal".into(), "explorer".into(), "所在文件夹".into()],
                    VisualRow {
                        title: "在文件夹中显示".into(),
                        subtitle: first.as_str().into(),
                        badge: "资源管理器".into(),
                        icon_token: "folder".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::RevealFile(first.clone()),
                );
            }

            for feature in features {
                if feature.feature_kind == "declarative-compatibility" {
                    continue;
                }
                if !webtools_ipc::projection::matches_selection(feature, &selection) {
                    continue;
                }
                let icon = feature_icon(feature);
                let mut aliases = vec![feature.plugin_name.clone()];
                aliases.extend(feature.commands.iter().cloned());
                push_candidate(
                    &mut candidates,
                    1100,
                    &aliases,
                    VisualRow {
                        title: feature.title.as_str().into(),
                        subtitle: feature.plugin_name.as_str().into(),
                        badge: "插件".into(),
                        icon_index: -1,
                        has_icon: icon.is_some(),
                        icon: icon.unwrap_or_default(),
                        icon_token: feature.icon_token.as_str().into(),
                        ..Default::default()
                    },
                    Target::FeatureWithSelection {
                        plugin: feature.plugin_id.clone(),
                        feature: feature.feature_id.clone(),
                        selection: selection.clone(),
                    },
                );
            }
        }
        crate::clipboard::ClipboardPayload::Image {
            width,
            height,
            png_path,
        } => {
            let mut matched_features = std::collections::HashSet::<(String, String)>::new();
            if let Some(path) = png_path.as_deref().filter(|p| !p.trim().is_empty()) {
                let selection = webtools_ipc::projection::Selection::items(vec![(
                    webtools_ipc::projection::ContextKind::Files,
                    path.to_owned(),
                )]);
                for feature in features {
                    if feature.feature_kind == "declarative-compatibility"
                        || !webtools_ipc::projection::matches_selection(feature, &selection)
                    {
                        continue;
                    }
                    matched_features.insert((feature.plugin_id.clone(), feature.feature_id.clone()));
                    let icon = feature_icon(feature);
                    let mut aliases = vec![feature.plugin_name.clone()];
                    aliases.extend(feature.commands.iter().cloned());
                    push_candidate(
                        &mut candidates,
                        1200,
                        &aliases,
                        VisualRow {
                            title: feature.title.as_str().into(),
                            subtitle: format!("{} · 图像 {}×{}", feature.plugin_name, width, height)
                                .into(),
                            badge: "插件".into(),
                            icon_index: -1,
                            has_icon: icon.is_some(),
                            icon: icon.unwrap_or_default(),
                            icon_token: feature.icon_token.as_str().into(),
                            ..Default::default()
                        },
                        Target::FeatureWithSelection {
                            plugin: feature.plugin_id.clone(),
                            feature: feature.feature_id.clone(),
                            selection: selection.clone(),
                        },
                    );
                }
                push_candidate(
                    &mut candidates,
                    900,
                    &["open".into(), "view".into(), "打开".into(), "查看原图".into()],
                    VisualRow {
                        title: "查看原图".into(),
                        subtitle: format!("图像 {width}×{height} · PNG").into(),
                        badge: "图像".into(),
                        icon_token: "image".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::FilePath(path.to_owned()),
                );
                push_candidate(
                    &mut candidates,
                    800,
                    &["reveal".into(), "folder".into(), "在文件夹中显示".into()],
                    VisualRow {
                        title: "在文件夹中显示".into(),
                        subtitle: path.into(),
                        badge: "资源管理器".into(),
                        icon_token: "folder".into(),
                        icon_index: -1,
                        ..Default::default()
                    },
                    Target::RevealFile(path.to_owned()),
                );
            }
            for feature in features {
                if feature.feature_kind == "declarative-compatibility"
                    || matched_features
                        .contains(&(feature.plugin_id.clone(), feature.feature_id.clone()))
                {
                    continue;
                }
                let is_clipboard_or_image = feature.plugin_id.contains("clipboard")
                    || feature
                        .commands
                        .iter()
                        .any(|c| c.contains("剪贴板") || c.contains("图"));
                if !is_clipboard_or_image {
                    continue;
                }
                let icon = feature_icon(feature);
                let mut aliases = vec![feature.plugin_name.clone()];
                aliases.extend(feature.commands.iter().cloned());
                push_candidate(
                    &mut candidates,
                    1000,
                    &aliases,
                    VisualRow {
                        title: feature.title.as_str().into(),
                        subtitle: format!("{} · 图像 {}×{}", feature.plugin_name, width, height)
                            .into(),
                        badge: "插件".into(),
                        icon_index: -1,
                        has_icon: icon.is_some(),
                        icon: icon.unwrap_or_default(),
                        icon_token: feature.icon_token.as_str().into(),
                        ..Default::default()
                    },
                    Target::Feature {
                        plugin: feature.plugin_id.clone(),
                        feature: feature.feature_id.clone(),
                        launcher_text: None,
                    },
                );
            }
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let mut rows = Vec::with_capacity(candidates.len());
    let mut targets = Vec::with_capacity(candidates.len());
    for (_, mut row, target) in candidates {
        if !filter.is_empty() {
            row.title_parts = highlight_parts(row.title.as_str(), filter);
        }
        rows.push(row);
        targets.push(target);
    }
    (rows, targets)
}

pub(crate) fn highlight_parts(title: &str, query: &str) -> ModelRc<HighlightPart> {
    let ranges = index::match_highlight_ranges(title, query);
    if ranges.is_empty() {
        return ModelRc::default();
    }
    let mut parts = Vec::new();
    let mut offset = 0;
    for range in ranges {
        if offset < range.start {
            parts.push(HighlightPart {
                text: title[offset..range.start].into(),
                highlighted: false,
            });
        }
        parts.push(HighlightPart {
            text: title[range.clone()].into(),
            highlighted: true,
        });
        offset = range.end;
    }
    if offset < title.len() {
        parts.push(HighlightPart {
            text: title[offset..].into(),
            highlighted: false,
        });
    }
    ModelRc::new(VecModel::from(parts))
}

#[cfg(test)]
mod highlight_visual_tests {
    #[test]
    fn website_title_highlighting_does_not_fabricate_an_alias_match() {
        use slint::Model;
        let websites = serde_json::json!([{
            "id": "site", "name": "Visual Studio Code", "url": "https://example.test/"
        }]);
        let icons = std::collections::HashMap::new();
        let (rows, targets) =
            super::build("vs", &websites, &[], &serde_json::json!({}), &icons, None);
        let position = targets.iter().position(|target| matches!(target, super::Target::SavedWebsite { url, .. } if url == "https://example.test/")).unwrap();
        let parts = &rows[position].title_parts;
        assert_eq!(parts.row_data(0).unwrap().text.as_str(), "V");
        assert!(parts.row_data(0).unwrap().highlighted);
        assert_eq!(parts.row_data(2).unwrap().text.as_str(), "S");
        assert!(parts.row_data(2).unwrap().highlighted);

        let (rows, targets) = super::build(
            "example",
            &websites,
            &[],
            &serde_json::json!({}),
            &icons,
            None,
        );
        let position = targets.iter().position(|target| matches!(target, super::Target::SavedWebsite { url, .. } if url == "https://example.test/")).unwrap();
        assert_eq!(rows[position].title.as_str(), "Visual Studio Code");
        assert_eq!(rows[position].title_parts.row_count(), 0);

        let (rows, _) = super::build(
            "?example",
            &websites,
            &[],
            &serde_json::json!({}),
            &icons,
            None,
        );
        assert!(rows[0].title_parts.row_data(1).unwrap().highlighted);
        assert_eq!(
            rows[0].title_parts.row_data(1).unwrap().text.as_str(),
            "example"
        );
    }

    #[test]
    fn web_engine_override_and_result_badges_follow_redesign() {
        let settings = serde_json::json!({
            "defaultSearchEngineId": "google",
            "searchEngines": [
                { "id": "google", "name": "Google", "template": "https://www.google.com/search?q=%s", "enabled": true },
                { "id": "bing", "name": "Bing", "template": "https://www.bing.com/search?q=%s", "enabled": true },
                { "id": "disabled", "name": "Disabled", "template": "https://example.test/?q=%s", "enabled": false }
            ]
        });
        let (id, name, _, options) = super::resolve_web_engine(&settings, Some("bing"));
        assert_eq!(id, "bing");
        assert_eq!(name, "Bing");
        assert_eq!(options.len(), 2);
        assert!(options.iter().any(|o| o.id.as_str() == "bing" && o.active));
        assert!(options.iter().any(|o| o.id.as_str() == "google" && !o.active));

        let (rows, targets) = super::build_with_engine(
            "?rust async",
            &serde_json::json!([]),
            &[],
            &settings,
            &std::collections::HashMap::new(),
            None,
            Some("bing"),
        );
        assert_eq!(rows[0].badge.as_str(), "Bing");
        assert_eq!(rows[0].icon_token.as_str(), "search");
        assert!(matches!(&targets[0], super::Target::WebSearch(url) if url.starts_with("https://www.bing.com/search?q=")));

        let websites = serde_json::json!([{"id":"gh","name":"GitHub","url":"https://github.com/"}]);
        let (rows, _) = super::build("github", &websites, &[], &settings, &std::collections::HashMap::new(), None);
        assert_eq!(rows[0].badge.as_str(), "网址");
        assert_eq!(rows[0].icon_token.as_str(), "link");
        assert_eq!(rows[1].badge.as_str(), "Ctrl+↵");
        assert_eq!(rows[1].icon_token.as_str(), "translate");
        assert_eq!(rows[2].badge.as_str(), "file:");
        assert_eq!(rows[2].icon_token.as_str(), "folder");
    }

    #[test]
    #[ignore = "opens a software-rendered fixture window"]
    fn highlight_is_visible_in_software_renderer() {
        use slint::{ComponentHandle, ModelRc, VecModel};
        use std::{cell::RefCell, rc::Rc, time::Duration};

        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()
            .unwrap();
        let ui = crate::Baseline::new().unwrap();
        ui.set_query("vs".into());
        ui.set_selected(0);
        ui.set_fixture_icons(false);
        ui.set_rows(ModelRc::new(VecModel::from(vec![
            crate::VisualRow {
                title: "Visual Studio Code".into(),
                title_parts: super::highlight_parts("Visual Studio Code", "vs"),
                subtitle: "本地应用".into(),
                ..Default::default()
            },
            crate::VisualRow {
                title: "系统恢复设置".into(),
                title_parts: super::highlight_parts("系统恢复设置", "hui"),
                subtitle: "本地应用".into(),
                ..Default::default()
            },
            crate::VisualRow {
                title: "Visual Studio Code — 一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称".into(),
                title_parts: super::highlight_parts("Visual Studio Code — 一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称，一个非常长的结果名称", "vs"),
                subtitle: "长标题截断示例".into(),
                ..Default::default()
            },
        ])));
        ui.show().unwrap();
        let result = Rc::new(RefCell::new(None));
        let capture = result.clone();
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            let ui = weak.unwrap();
            *capture.borrow_mut() = Some((
                ui.window().take_snapshot().unwrap(),
                ui.window().scale_factor(),
            ));
            let _ = slint::quit_event_loop();
        });
        slint::run_event_loop().unwrap();
        let result = result.borrow();
        let (image, scale) = result.as_ref().unwrap();
        let width = image.width() as usize;
        let count_orange = |top: f32| {
            let mut count = 0;
            for y in (top * scale) as usize..((top + 22.0) * scale) as usize {
                for x in (73.0 * scale) as usize..(360.0 * scale) as usize {
                    let pixel = image.as_slice()[y * width + x];
                    if pixel.r > 180 && pixel.g > 60 && pixel.g < 180 && pixel.b < 100 {
                        count += 1;
                    }
                }
            }
            count
        };
        if let Some(path) = std::env::var_os("WT_HIGHLIGHT_SNAPSHOT") {
            use std::io::Write;
            let mut header = [0u8; 54];
            header[..2].copy_from_slice(b"BM");
            header[2..6].copy_from_slice(&(54 + image.width() * image.height() * 4).to_le_bytes());
            header[10..14].copy_from_slice(&54u32.to_le_bytes());
            header[14..18].copy_from_slice(&40u32.to_le_bytes());
            header[18..22].copy_from_slice(&image.width().to_le_bytes());
            header[22..26].copy_from_slice(&image.height().to_le_bytes());
            header[26..28].copy_from_slice(&1u16.to_le_bytes());
            header[28..30].copy_from_slice(&32u16.to_le_bytes());
            let mut file = std::fs::File::create(path).unwrap();
            file.write_all(&header).unwrap();
            for row in image.as_slice().chunks(width).rev() {
                for pixel in row {
                    file.write_all(&[pixel.b, pixel.g, pixel.r, pixel.a])
                        .unwrap();
                }
            }
        }
        let english = count_orange(101.0);
        let chinese = count_orange(153.0);
        eprintln!(
            "highlight fixture: scale={scale} size={}x{} english={english} chinese={chinese}",
            image.width(),
            image.height()
        );
        assert!(english > 5, "English initials should render in orange");
        assert!(chinese > 5, "Pinyin match should render in orange");
    }
}

fn percent_encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Centre horizontally on the monitor under the cursor, a fifth of the way down.
pub fn place_launcher_now() {
    place_launcher();
}

/// 触发整窗 Win32 WM_PAINT 失效，避免 Slint software 渲染器在窗口高度变化后出现局部脏区透明缺口
pub fn invalidate_launcher_window() {
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
        let hwnd = window_by_title("WebTools Launcher");
        if hwnd != 0 {
            InvalidateRect(hwnd as _, std::ptr::null(), 0);
        }
    }
}

/// Disable per-window DWM transitions so showing and hiding the launcher surfaces is immediate.
pub fn disable_window_transitions(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
        };
        let disabled: i32 = 1;
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
            (&disabled as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        ) >= 0
    }
}

/// Reveal the authenticated Electron target and hide the current Slint surface
/// in one Win32 batch, matching the WPF window handoff path.
pub fn show_target_and_hide_surface(target: u64, expected_process_id: u32, source: isize) -> bool {
    if target == 0 {
        return false;
    }
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetWindowLongPtrW,
            GetWindowThreadProcessId, IsIconic, IsWindow, SetForegroundWindow,
            SetLayeredWindowAttributes, ShowWindow, GWL_EXSTYLE, LWA_ALPHA, SWP_HIDEWINDOW,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
        };

        let target = target as usize as windows_sys::Win32::Foundation::HWND;
        if IsWindow(target) == 0 {
            return false;
        }
        let mut process_id = 0;
        GetWindowThreadProcessId(target, &mut process_id);
        if process_id != expected_process_id {
            return false;
        }
        const WS_EX_LAYERED_STYLE: isize = 0x0008_0000;
        const WS_EX_NOACTIVATE_STYLE: isize = 0x0800_0000;
        let ex_style = GetWindowLongPtrW(target, GWL_EXSTYLE);
        // 非 layered 窗口（如无壳直开悬浮窗）本身即为不透明，调用 SetLayeredWindowAttributes 会返回 0 导致交接误判失败。
        if (ex_style & WS_EX_LAYERED_STYLE) != 0
            && SetLayeredWindowAttributes(target, 0, u8::MAX, LWA_ALPHA) == 0
        {
            return false;
        }
        let _ = disable_window_transitions(target as isize);
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_SHOWNOACTIVATE);
        }

        let hide_source = source != 0 && source != target as isize;
        let mut batch = BeginDeferWindowPos(if hide_source { 2 } else { 1 });
        if batch.is_null() {
            return false;
        }
        batch = DeferWindowPos(
            batch,
            target,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
        );
        if batch.is_null() {
            return false;
        }
        if hide_source {
            let source = source as usize as windows_sys::Win32::Foundation::HWND;
            if IsWindow(source) == 0 {
                return false;
            }
            batch = DeferWindowPos(
                batch,
                source,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_HIDEWINDOW,
            );
            if batch.is_null() {
                return false;
            }
        }
        if EndDeferWindowPos(batch) == 0 {
            return false;
        }
        // Keep the batched reveal non-activating, then explicitly focus the
        // target after the source surface is hidden. This mirrors WPF's
        // NativeWindowHandoff.Focus(target) and avoids leaving Electron only
        // reachable from its taskbar button.
        if (ex_style & WS_EX_NOACTIVATE_STYLE) == 0 {
            SetForegroundWindow(target);
        }
        true
    }
}

#[test]
fn floating_handoff_shows_real_noactivate_hwnd_without_taking_foreground() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetForegroundWindow, IsWindowVisible,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    unsafe {
        let target = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, windows_sys::w!("STATIC"), std::ptr::null(),
            WS_POPUP, 0, 0, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null(),
        );
        assert!(!target.is_null());
        let shown = show_target_and_hide_surface(target as u64, std::process::id(), 0);
        let visible = IsWindowVisible(target) != 0;
        let took_focus = GetForegroundWindow() == target;
        DestroyWindow(target);
        assert!(shown && visible);
        assert!(!took_focus);
    }
}

/// Keep the flag in winit's own window state, before HWND creation. Patching
/// GWL_EXSTYLE alone is overwritten when winit later updates its window flags.
pub fn native_backend(renderer: &str) -> slint::BackendSelector {
    use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer.into())
        // Slint assigns component titles after this hook. All windows in this
        // native shell are resident surfaces; Electron runs in another process.
        .with_winit_window_attributes_hook(|attributes| attributes.with_skip_taskbar(true))
}

/// Apply the panel's native semantics while its HWND is still hidden.
pub fn prepare_panel_window_before_show(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let disabled = disable_window_transitions(hwnd);
    unsafe { apply_panel_noactivate_style(hwnd as _) };
    position_panel_hwnd(hwnd);
    disabled
}

/// Position a newly-created panel HWND before it becomes visible. Winit creates
/// the window at its default origin; moving it only after `show()` produces a
/// visible top-left flash on the first invocation.
fn position_panel_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
            UI::WindowsAndMessaging::{
                GetCursorPos, GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
            },
        };
        let mut cursor = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let mut rect = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut rect) == 0 {
            return;
        }
        let work = info.rcWork;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return;
        }
        let gap = 12;
        let x = (cursor.x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        let y = if cursor.y + gap + height <= work.bottom {
            cursor.y + gap
        } else {
            cursor.y - gap - height
        }
        .clamp(work.top, (work.bottom - height).max(work.top));
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Keep panel activation styles from the pre-create callback, and set DWM
/// transitions after HWND creation but before Windows processes the first show.
pub fn arm_surface_window_show_hook() -> bool {
    unsafe {
        use windows_sys::Win32::{
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{SetWindowsHookExW, WH_CALLWNDPROC, WH_CBT},
        };
        let thread_id = GetCurrentThreadId();
        let create_hook = SetWindowsHookExW(
            WH_CBT,
            Some(surface_window_create_hook),
            std::ptr::null_mut(),
            thread_id,
        );
        let show_hook = SetWindowsHookExW(
            WH_CALLWNDPROC,
            Some(surface_window_show_hook),
            std::ptr::null_mut(),
            thread_id,
        );
        if create_hook.is_null() || show_hook.is_null() {
            if !create_hook.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(create_hook);
            }
            if !show_hook.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(show_hook);
            }
            return false;
        }
        SURFACE_CREATE_HOOK.with(|slot| {
            let previous = slot.replace(create_hook);
            if !previous.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(previous);
            }
        });
        SURFACE_SHOW_HOOK.with(|slot| {
            let previous = slot.replace(show_hook);
            if !previous.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(previous);
            }
        });
        true
    }
}

/// Cancel a pending hook if surface creation or presentation is abandoned.
pub fn cancel_surface_window_show_hook() {
    SURFACE_CREATE_HOOK.with(|slot| {
        let hook = slot.replace(std::ptr::null_mut());
        if !hook.is_null() {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook) };
        }
    });
    SURFACE_SHOW_HOOK.with(|slot| {
        let hook = slot.replace(std::ptr::null_mut());
        if !hook.is_null() {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook) };
        }
    });
}

unsafe extern "system" fn surface_window_create_hook(
    code: i32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, UnhookWindowsHookEx, CBT_CREATEWNDW, HCBT_CREATEWND,
    };

    let hook = SURFACE_CREATE_HOOK.with(|slot| slot.get());
    let mut matched_surface = false;
    if code == HCBT_CREATEWND as i32 && lparam != 0 {
        let create = &*(lparam as *const CBT_CREATEWNDW);
        if !create.lpcs.is_null() && (*create.lpcs).hwndParent.is_null() {
            let title = (*create.lpcs).lpszName;
            let matched_panel = wide_string_equals(title, "WebTools Super Panel");
            let matched_launcher = wide_string_equals(title, "WebTools Launcher");
            matched_surface = matched_panel || matched_launcher;
            if matched_panel {
                apply_panel_noactivate_style(wparam as _);
            }
        }
    }

    let result = CallNextHookEx(hook, code, wparam, lparam);
    if matched_surface && !hook.is_null() {
        SURFACE_CREATE_HOOK.with(|slot| slot.set(std::ptr::null_mut()));
        UnhookWindowsHookEx(hook);
    }
    result
}

unsafe extern "system" fn surface_window_show_hook(
    code: i32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, UnhookWindowsHookEx, CWPSTRUCT, WM_SHOWWINDOW,
    };

    let hook = SURFACE_SHOW_HOOK.with(|slot| slot.get());
    let mut matched_surface = false;
    if code >= 0 && lparam != 0 {
        let message = &*(lparam as *const CWPSTRUCT);
        if message.message == WM_SHOWWINDOW && message.wParam != 0 {
            let title = window_title(message.hwnd);
            let matched_panel = title == "WebTools Super Panel";
            let matched_launcher = title == "WebTools Launcher";
            matched_surface = matched_panel || matched_launcher;
            if matched_panel {
                prepare_panel_window_before_show(message.hwnd as isize);
            } else if matched_launcher {
                disable_window_transitions(message.hwnd as isize);
            }
        }
    }

    let result = CallNextHookEx(hook, code, wparam, lparam);
    if matched_surface && !hook.is_null() {
        SURFACE_SHOW_HOOK.with(|slot| slot.set(std::ptr::null_mut()));
        UnhookWindowsHookEx(hook);
    }
    result
}

unsafe fn window_title(hwnd: windows_sys::Win32::Foundation::HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buffer = [0u16; 128];
    let length = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

unsafe fn wide_string_equals(value: windows_sys::core::PCWSTR, expected: &str) -> bool {
    if value.is_null() || (value as usize) <= u16::MAX as usize {
        return false;
    }
    for (index, unit) in expected.encode_utf16().enumerate() {
        if *value.add(index) != unit {
            return false;
        }
    }
    *value.add(expected.encode_utf16().count()) == 0
}

unsafe fn apply_panel_noactivate_style(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE,
    };
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_TOPMOST: isize = 0x0000_0008;
    let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(
        hwnd,
        GWL_EXSTYLE,
        current | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
    );
}

fn place_launcher() {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
        };
        let hwnd = window_by_title("WebTools Launcher");
        if hwnd == 0 {
            return;
        }
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let (width, height) = window_size(hwnd);
        let work = info.rcWork;
        let work_width = work.right - work.left;
        let work_height = work.bottom - work.top;
        let x = work.left + (work_width - width) / 2;
        let y = work.top + (work_height - height) * 22 / 100;
        // Match WPF MainWindow.Topmost=true on every show. Keeping NOACTIVATE here
        // preserves the separate foreground activation performed by the controller.
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        if std::env::var("WT_PLACE_DEBUG").is_ok() {
            eprintln!("place: work={work_width}x{work_height} at ({},{}) window={width}x{height} -> ({x},{y})", work.left, work.top);
        }
    }
}

/// Re-apply the borderless tool-window styles after every show: winit resets
/// the extended style when the window is mapped, so this must run late.
/// Largest visible top-level window owned by this process.
// ---------------------------------------------------------------------------
// Selection capture: wait for the hotkey modifiers to be released, snapshot the
// clipboard, emulate Ctrl+C, read the new text, then put the clipboard back.
// This is the least invasive way to read a selection from a foreign process.
// ---------------------------------------------------------------------------
/// 通用第三方窗口结构化描述（对照 uTools nativeWorkWindowInfo）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkWindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub class_name: String,
    pub title: String,
    pub process_name: String,
    pub rect: (i32, i32, i32, i32),
    pub current_folder: Option<String>,
    pub current_browser_url: Option<String>,
}

impl WorkWindowInfo {
    /// 转换为脱敏有界的 `activeWindow` IPC 快照 JSON。
    pub fn to_active_window_json(&self) -> serde_json::Value {
        let clean = |raw: &str, max: usize| -> String {
            raw.chars()
                .filter(|c| *c >= ' ')
                .take(max)
                .collect()
        };
        let (left, top, right, bottom) = self.rect;
        let width = right.saturating_sub(left).max(0);
        let height = bottom.saturating_sub(top).max(0);
        let mut obj = serde_json::json!({
            "processName": clean(&self.process_name, 128),
            "className": clean(&self.class_name, 128),
            "title": clean(&self.title, 512),
            "pid": self.pid,
            "rect": {
                "x": left.clamp(-65536, 65536),
                "y": top.clamp(-65536, 65536),
                "width": width.min(65536),
                "height": height.min(65536),
            }
        });
        if let Some(map) = obj.as_object_mut() {
            if let Some(folder) = self.current_folder.as_deref().map(|s| clean(s, 1024)).filter(|s| !s.is_empty()) {
                map.insert("currentFolder".into(), serde_json::Value::String(folder));
            }
            if let Some(url) = self.current_browser_url.as_deref().and_then(sanitize_browser_url) {
                map.insert("currentBrowserUrl".into(), serde_json::Value::String(url));
            }
        }
        obj
    }
}

fn last_active_window_slot() -> &'static std::sync::Mutex<Option<WorkWindowInfo>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<WorkWindowInfo>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

fn is_window_handle_alive(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as _) != 0 }
}

/// 显式清空最近外部活动窗口槽位（如切到桌面或外部窗口已销毁）。
pub fn clear_last_active_window() {
    if let Ok(mut slot) = last_active_window_slot().lock() {
        *slot = None;
    }
}

/// 记录最近一次外部活动窗口，供 Launcher / Super Panel / Hotkey 唤起插件时透传。
/// 若传入窗口句柄无效、无法解析或属于桌面壳层，则清空槽位，避免返回过时窗口信息。
pub fn record_last_active_window(hwnd: isize) {
    let next = if hwnd == 0 {
        None
    } else {
        window_info(hwnd).filter(|info| !is_desktop_window_class(&info.class_name))
    };
    let probe_meta = next
        .as_ref()
        .map(|info| (info.hwnd, info.process_name.clone(), info.class_name.clone()));
    if let Ok(mut slot) = last_active_window_slot().lock() {
        *slot = next;
    }
    if let Some((target_hwnd, process_name, class_name)) = probe_meta {
        spawn_active_window_context_probe(target_hwnd, process_name, class_name);
    }
}

/// 剥离浏览器 URL 的 query 与 hash，只保留 origin + pathname（防泄露 token/搜索词）。
pub fn sanitize_browser_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c < ' ') {
        return None;
    }
    let candidate = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        return None;
    };
    let no_hash = candidate.split('#').next().unwrap_or(&candidate);
    let no_query = no_hash.split('?').next().unwrap_or(no_hash);
    if no_query.len() > 2048 || no_query.len() <= "https://".len() {
        return None;
    }
    Some(no_query.to_owned())
}

fn is_explorer_window(process_name: &str, class_name: &str) -> bool {
    let proc_lower = process_name.trim_end_matches(".exe").to_ascii_lowercase();
    proc_lower == "explorer" && matches!(class_name, "CabinetWClass" | "ExploreWClass")
}

fn is_browser_window(process_name: &str) -> bool {
    let proc_lower = process_name.trim_end_matches(".exe").to_ascii_lowercase();
    matches!(
        proc_lower.as_str(),
        "msedge" | "chrome" | "firefox" | "brave" | "opera" | "vivaldi" | "arc"
    )
}

fn active_window_probe_seq() -> &'static std::sync::atomic::AtomicU64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    &SEQ
}

fn probe_with_timeout<F>(
    timeout: std::time::Duration,
    seq: u64,
    work: F,
) -> Option<(Option<String>, Option<String>)>
where
    F: FnOnce() -> (Option<String>, Option<String>) + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // 独立 STA 工作线程，避免阻塞 Slint 主 UI 线程
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or((None, None));
        let _ = tx.send(result);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) if active_window_probe_seq().load(std::sync::atomic::Ordering::SeqCst) == seq => Some(res),
        _ => None,
    }
}

fn spawn_active_window_context_probe(hwnd: isize, process_name: String, class_name: String) {
    let is_explorer = is_explorer_window(&process_name, &class_name);
    let is_browser = !is_explorer && is_browser_window(&process_name);
    if !is_explorer && !is_browser {
        return;
    }
    let seq = active_window_probe_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let result = probe_with_timeout(
            std::time::Duration::from_millis(500),
            seq,
            move || {
                if is_explorer {
                    (probe_explorer_folder_sta(hwnd), None)
                } else {
                    (None, probe_browser_url_sta(hwnd))
                }
            },
        );
        let Some((folder, url)) = result else {
            return;
        };
        if active_window_probe_seq().load(std::sync::atomic::Ordering::SeqCst) != seq {
            return;
        }
        if let Ok(mut slot) = last_active_window_slot().lock() {
            if let Some(info) = slot.as_mut() {
                if info.hwnd == hwnd {
                    info.current_folder = folder;
                    info.current_browser_url = url;
                }
            }
        }
    });
}

fn decode_file_url_to_windows_path(url: &str) -> Option<String> {
    let raw = url.strip_prefix("file:///")?;
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    decoded.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8(decoded).ok()?.replace('/', "\\");
    if path.trim().is_empty() { None } else { Some(path) }
}

fn probe_explorer_folder_sta(hwnd: isize) -> Option<String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellWindows, IWebBrowserApp, ShellWindows};
    use windows::core::Interface;

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let res = (|| -> Option<String> {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
            let count = windows.Count().ok()?;
            for idx in 0..count {
                let item = windows.Item(&VARIANT::from(idx)).ok()?;
                let Ok(browser) = item.cast::<IWebBrowserApp>() else {
                    continue;
                };
                let Ok(win_hwnd) = browser.HWND() else {
                    continue;
                };
                if win_hwnd.0 != hwnd {
                    continue;
                }
                let url = browser.LocationURL().ok()?.to_string();
                if let Some(path) = decode_file_url_to_windows_path(&url) {
                    return Some(path);
                }
            }
            None
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    }
}

fn probe_browser_url_sta(hwnd: isize) -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants,
        UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_ValuePatternId,
    };
    use windows::core::Interface;

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let res = (|| -> Option<String> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
            let root = uia.ElementFromHandle(HWND(hwnd as _)).ok()?;
            let condition = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0))
                .ok()?;
            let edits = root.FindAll(TreeScope_Descendants, &condition).ok()?;
            let len = edits.Length().ok()?.min(16);
            for i in 0..len {
                let Ok(elem) = edits.GetElement(i) else {
                    continue;
                };
                let Ok(pattern_obj) = elem.GetCurrentPattern(UIA_ValuePatternId) else {
                    continue;
                };
                let Ok(value_pattern) = pattern_obj.cast::<IUIAutomationValuePattern>() else {
                    continue;
                };
                let Ok(raw_bstr) = value_pattern.CurrentValue() else {
                    continue;
                };
                if let Some(url) = sanitize_browser_url(&raw_bstr.to_string()) {
                    return Some(url);
                }
            }
            None
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    }
}

fn read_or_clear_last_active_window_with<F>(is_alive: F) -> Option<serde_json::Value>
where
    F: FnOnce(isize) -> bool,
{
    let mut slot = last_active_window_slot().lock().ok()?;
    let info = slot.as_ref()?;
    if !is_alive(info.hwnd) {
        *slot = None;
        return None;
    }
    Some(info.to_active_window_json())
}

pub fn last_active_window_json() -> Option<serde_json::Value> {
    read_or_clear_last_active_window_with(is_window_handle_alive)
}

/// 模拟 Ctrl+C 捕获到的多态选区内容（文本 / 图像 / 文件列表）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedSelection {
    Text(String),
    Image(crate::clipboard::CapturedImage),
    Files(Vec<String>),
}

/// 判断类名是否属于 Windows 桌面或桌面图标视图
pub fn is_desktop_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
    )
}

/// 判断光标命中的窗口是否适合作为捕获目标（排除自身及系统任务栏托盘）
pub fn is_capturable_point_window(info: &WorkWindowInfo) -> bool {
    info.hwnd != 0
        && info.pid != std::process::id()
        && !matches!(
            info.class_name.as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "TaskListThumbnailWnd"
        )
}

/// 采集指定 HWND 的窗口类名、标题、矩形与所属进程名
pub fn window_info(hwnd: isize) -> Option<WorkWindowInfo> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, RECT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
        };
        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd as _, class_buf.as_mut_ptr(), class_buf.len() as i32);
        let class_name = String::from_utf16_lossy(&class_buf[..class_len.max(0) as usize]);

        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd as _, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = String::from_utf16_lossy(&title_buf[..title_len.max(0) as usize]);

        let mut rc: RECT = std::mem::zeroed();
        let rect = if GetWindowRect(hwnd as _, &mut rc) != 0 {
            (rc.left, rc.top, rc.right, rc.bottom)
        } else {
            (0, 0, 0, 0)
        };

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd as _, &mut pid);
        let mut process_name = String::new();
        if pid != 0 {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !handle.is_null() {
                let mut exe_buf = [0u16; 512];
                let mut exe_len = exe_buf.len() as u32;
                if QueryFullProcessImageNameW(handle, 0, exe_buf.as_mut_ptr(), &mut exe_len) != 0 {
                    let full = String::from_utf16_lossy(&exe_buf[..exe_len as usize]);
                    let file = std::path::Path::new(&full)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    process_name = file.to_owned();
                }
                CloseHandle(handle);
            }
        }

        Some(WorkWindowInfo {
            hwnd,
            pid,
            class_name,
            title,
            process_name,
            rect,
            current_folder: None,
            current_browser_url: None,
        })
    }
}

/// 探测鼠标指针当前所在顶层窗口信息（WindowFromPoint + GA_ROOT）
pub fn work_window_at(point: Option<(i32, i32)>) -> Option<WorkWindowInfo> {
    let (x, y) = point?;
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetAncestor, WindowFromPoint, GA_ROOT,
        };
        let hit = WindowFromPoint(POINT { x, y });
        if hit.is_null() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let target = if root.is_null() { hit } else { root };
        window_info(target as isize)
    }
}

/// 在模拟 Ctrl+C 前安全激活鼠标指针命中的目标窗口（例如置顶的 Snipaste 贴图窗）
pub fn focus_window_for_capture(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    if current_foreground() == hwnd {
        return true;
    }
    unsafe {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetWindowThreadProcessId, SetForegroundWindow,
        };
        let _ = SetForegroundWindow(hwnd as _);
        if current_foreground() != hwnd {
            let cur_tid = GetCurrentThreadId();
            let fg_hwnd = current_foreground();
            let fg_tid = if fg_hwnd != 0 {
                GetWindowThreadProcessId(fg_hwnd as _, std::ptr::null_mut())
            } else {
                0
            };
            if fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0 {
                let _ = BringWindowToTop(hwnd as _);
                let _ = SetForegroundWindow(hwnd as _);
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }
    for _ in 0..5 {
        if current_foreground() == hwnd {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    current_foreground() == hwnd
}

/// 强制通知任意顶层 HWND 整窗重绘（用于软件渲染器高度变换后消除局部残缺）
pub fn invalidate_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd as _, std::ptr::null(), 0);
        }
    }
}

fn read_clipboard_text() -> Option<String> {
    crate::clipboard::read_raw_text()
}

fn restore_clipboard_text_if_sequence_matches(text: &str, expected_sequence: u32) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        if handle.is_null() {
            return false;
        }
        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(handle);
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(handle);

        if OpenClipboard(std::ptr::null_mut()) == 0 {
            let _ = GlobalFree(handle);
            return false;
        }
        if GetClipboardSequenceNumber() != expected_sequence {
            CloseClipboard();
            let _ = GlobalFree(handle);
            return false;
        }
        crate::clipboard::mute_self_write();
        EmptyClipboard();
        let restored = !SetClipboardData(CF_UNICODETEXT as u32, handle).is_null();
        if !restored {
            let _ = GlobalFree(handle);
        }
        CloseClipboard();
        crate::clipboard::sync_after_self_write();
        restored
    }
}

fn send_copy() {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
        };
        let key_event = |vk: u16, flags: u32| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [
            key_event(VK_CONTROL, 0),
            key_event(0x43, 0),
            key_event(0x43, KEYEVENTF_KEYUP),
            key_event(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

pub fn capture_selection() -> Option<String> {
    capture_selection_while(|| true)
}

/// 兼容旧调用点：仅返回捕获到的文本内容
pub fn capture_selection_while(allowed: impl Fn() -> bool) -> Option<String> {
    match capture_selection_payload_while(allowed) {
        Some(CapturedSelection::Text(text)) => Some(text),
        _ => None,
    }
}

/// 通过「等待修饰键释放 → 记录剪贴板序列号 → SendInput 发送 Ctrl+C → 轮询序列号变化」
/// 通用于所有支持 Ctrl+C 的第三方窗口（如浏览器文本、Snipaste 贴图图像、复制文件等）。
pub fn capture_selection_payload_while(allowed: impl Fn() -> bool) -> Option<CapturedSelection> {
    if !allowed() {
        return None;
    }
    let started = std::time::Instant::now();
    unsafe {
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
        };
        // 等待用户松开热键修饰符，防止 Ctrl+C 变成 Ctrl+Alt+Shift+C（按真实时间截止，避免 Windows 15.6ms 定时器粒度放大）
        let modifiers = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
        let modifier_deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        while std::time::Instant::now() < modifier_deadline {
            if !allowed() {
                return None;
            }
            let held = modifiers
                .iter()
                .any(|key| GetAsyncKeyState(*key as i32) as u16 & 0x8000 != 0);
            if !held {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!("timing: modifier-wait={:?}", started.elapsed());
        }
        let _clipboard_mute = crate::clipboard::begin_internal_capture();
        let backup = read_clipboard_text();
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!("timing: backup-read={:?}", started.elapsed());
        }
        let before = GetClipboardSequenceNumber();
        if !allowed() {
            return None;
        }
        send_copy();
        let mut captured: Option<CapturedSelection> = None;
        let mut observed_sequence: Option<u32> = None;
        // 按真实时钟截止最多等待 160ms（避免固定次数 sleep 在 Windows 15.6ms tick 下膨胀到 ~400ms，同时兼容 Snipaste 大图写入）
        let copy_deadline = std::time::Instant::now() + std::time::Duration::from_millis(160);
        while std::time::Instant::now() < copy_deadline {
            if !allowed() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            if GetClipboardSequenceNumber() != before {
                // Qt / Snipaste 可能先 EmptyClipboard 再延迟提交图像数据，短重试最多 4 次
                for attempt in 0..4 {
                    let seq_before_read = GetClipboardSequenceNumber();
                    if let Some(paths) = crate::clipboard::read_files() {
                        if !paths.is_empty() {
                            if GetClipboardSequenceNumber() == seq_before_read {
                                observed_sequence = Some(seq_before_read);
                            }
                            captured = Some(CapturedSelection::Files(paths));
                            break;
                        }
                    }
                    if let Some(img) = crate::clipboard::capture_clipboard_image_to_temp() {
                        if GetClipboardSequenceNumber() == seq_before_read {
                            observed_sequence = Some(seq_before_read);
                        }
                        captured = Some(CapturedSelection::Image(img));
                        break;
                    }
                    if let Some(text) = read_clipboard_text() {
                        if !text.trim().is_empty() {
                            if GetClipboardSequenceNumber() == seq_before_read {
                                observed_sequence = Some(seq_before_read);
                            }
                            captured = Some(CapturedSelection::Text(text));
                            break;
                        }
                    }
                    if attempt < 3 && allowed() {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
                break;
            }
        }
        if captured.is_some() {
            if let (Some(old_text), Some(expected_seq)) = (&backup, observed_sequence) {
                restore_clipboard_text_if_sequence_matches(old_text, expected_seq);
            }
        }
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!(
                "timing: copy-total={:?} hit={}",
                started.elapsed(),
                captured.is_some()
            );
        }
        captured
    }
}

#[cfg(test)]
mod capture_tests {
    #[test]
    fn cancelled_capture_returns_before_any_native_copy_work() {
        assert_eq!(super::capture_selection_while(|| false), None);
        assert_eq!(super::capture_selection_payload_while(|| false), None);
    }
}

pub fn current_foreground() -> isize {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize }
}

pub fn allow_foreground_process(process_id: u32) -> bool {
    if process_id == 0 {
        return false;
    }
    let allowed = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(process_id) != 0
    };
    if std::env::var("WT_FOCUS_TRACE").is_ok() {
        eprintln!("focus: allow-process pid={process_id} allowed={allowed}");
    }
    allowed
}

pub fn restore_foreground(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let (requested, foreground) = unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, SetForegroundWindow,
        };
        let requested = SetForegroundWindow(hwnd as _) != 0;
        (requested, GetForegroundWindow() as isize)
    };
    let active = requested && foreground == hwnd;
    if std::env::var("WT_FOCUS_TRACE").is_ok() {
        eprintln!("focus: hwnd=0x{hwnd:x} requested={requested} foreground=0x{foreground:x} active={active}");
    }
    active
}

/// Launcher activation is not complete until its UI thread owns keyboard focus.
/// Foreground ownership alone can be true after startup/window handoff while
/// GetFocus() is null. Only operate on our own UI-thread HWND.
pub fn focus_launcher_window(hwnd: isize) -> bool {
    unsafe {
        use windows_sys::Win32::{
            System::Threading::{AttachThreadInput, GetCurrentThreadId},
            UI::{Input::KeyboardAndMouse::{GetFocus, SetFocus},
                WindowsAndMessaging::{GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow}},
        };
        let current_thread = GetCurrentThreadId();
        if hwnd == 0 || GetWindowThreadProcessId(hwnd as _, std::ptr::null_mut()) != current_thread
            || IsWindowVisible(hwnd as _) == 0 { return false; }
        if current_foreground() != hwnd {
            SetForegroundWindow(hwnd as _);
            if current_foreground() != hwnd {
                // A tray startup or asynchronous Manager roundtrip may not retain
                // the hotkey's foreground allowance. Pair this short attachment;
                // never keep another application's input queue attached.
                let foreground_thread = GetWindowThreadProcessId(current_foreground() as _, std::ptr::null_mut());
                if foreground_thread != 0 && foreground_thread != current_thread
                    && AttachThreadInput(current_thread, foreground_thread, 1) != 0 {
                    SetForegroundWindow(hwnd as _);
                    AttachThreadInput(current_thread, foreground_thread, 0);
                }
            }
        }
        if current_foreground() != hwnd { return false; }
        SetFocus(hwnd as _);
        current_foreground() == hwnd && GetFocus() as isize == hwnd
    }
}

pub fn panel_noactivate() {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        let current = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE);
        apply_panel_noactivate_style(hwnd as _);
        let wanted = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE);
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
        // NOTE: hide/show without activation blanks the software-rendered surface,
        // so we keep the window mapped and just refuse activation instead.
        if std::env::var("WT_PANEL_DEBUG").is_ok() {
            eprintln!("panel: exstyle {current:#x} -> {wanted:#x}");
        }
    }
}

/// Put the panel next to the cursor, flipping above it when there is no room below.
pub fn panel_place() {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
        };
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        let mut rect: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
        GetWindowRect(hwnd as _, &mut rect);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let mut cursor = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let gap = 16;
        let mut x = cursor.x + gap;
        let mut y = cursor.y + gap;
        if x + width > work.right {
            x = cursor.x - width - gap;
        }
        if y + height > work.bottom {
            y = cursor.y - height - gap;
        }
        x = x.max(work.left).min(work.right - width);
        y = y.max(work.top).min(work.bottom - height);
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        );
        if std::env::var("WT_PANEL_DEBUG").is_ok() {
            eprintln!(
                "panel: cursor=({},{}) size={width}x{height} -> ({x},{y}) work={}x{}",
                cursor.x,
                cursor.y,
                work.right - work.left,
                work.bottom - work.top
            );
        }
    }
}

/// Capture the cursor once when the panel trigger is handled. Later layout passes
/// must reuse this point instead of following subsequent pointer movement.
pub fn cursor_position() -> Option<(i32, i32)> {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut point = POINT { x: 0, y: 0 };
        (GetCursorPos(&mut point) != 0).then_some((point.x, point.y))
    }
}

/// Apply WPF work-area bounds and place the actual panel at the trigger position.
pub fn prepare_panel(panel: &SuperPanel, anchor: Option<(i32, i32)>) {
    unsafe {
        use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::*, UI::WindowsAndMessaging::*};
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        panel_noactivate();
        let Some((x, y)) = anchor else {
            return;
        };
        let point = POINT { x, y };
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let scale = panel.window().scale_factor().max(0.5);
        let work = info.rcWork;
        panel.set_available_width(
            ((work.right - work.left) as f32 / scale - 16.0).clamp(1.0, 330.0),
        );
        panel.set_available_height(
            ((work.bottom - work.top) as f32 / scale - 16.0).clamp(1.0, 560.0),
        );
        let mut rect = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut rect) == 0 {
            return;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let x = (point.x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        let gap = (12.0 * scale).round() as i32;
        let y = if point.y + gap + height <= work.bottom {
            point.y + gap
        } else {
            point.y - gap - height
        };
        let y = y.clamp(work.top, (work.bottom - height).max(work.top));
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod active_window_slot_tests {
    use super::*;

    #[test]
    fn last_active_window_clears_slot_when_window_becomes_invalid() {
        clear_last_active_window();
        {
            let mut slot = last_active_window_slot().lock().unwrap();
            *slot = Some(WorkWindowInfo {
                hwnd: 0x1234,
                pid: 4242,
                class_name: "Chrome_WidgetWin_1".into(),
                title: "Editor".into(),
                process_name: "Code.exe".into(),
                rect: (0, 0, 1280, 720),
                current_folder: None,
                current_browser_url: None,
            });
        }
        // 窗口有效时正常返回快照
        let alive = read_or_clear_last_active_window_with(|hwnd| hwnd == 0x1234);
        assert_eq!(alive.as_ref().and_then(|v| v["processName"].as_str()), Some("Code.exe"));

        // 模拟 IsWindow 返回 false：必须返回 None 且清空槽位
        assert!(read_or_clear_last_active_window_with(|_| false).is_none());
        // 槽位已清空，后续即使探针返回 true 也不得复现旧快照
        assert!(read_or_clear_last_active_window_with(|_| true).is_none());
    }

    #[test]
    fn sanitize_browser_url_strips_query_and_hash_and_rejects_non_http() {
        assert_eq!(
            sanitize_browser_url("https://example.com/search?q=secret_token#section1"),
            Some("https://example.com/search".to_owned())
        );
        assert_eq!(
            sanitize_browser_url("http://localhost:3000/docs/api?token=abc"),
            Some("http://localhost:3000/docs/api".to_owned())
        );
        assert_eq!(sanitize_browser_url("file:///C:/Windows/win.ini"), None);
        assert_eq!(sanitize_browser_url("javascript:alert(1)"), None);
    }

    #[test]
    fn context_probe_enforces_timeout_and_non_explorer_returns_none() {
        assert!(!is_explorer_window("notepad", "Notepad"));
        assert!(!is_explorer_window("explorer", "Progman"));
        assert!(is_explorer_window("explorer", "CabinetWClass"));

        let seq = active_window_probe_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        // 模拟超时超过 500ms（测试用 30ms 窗口等待 120ms 任务）
        let timed_out = probe_with_timeout(
            std::time::Duration::from_millis(30),
            seq,
            || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                (Some("D:\\Late".into()), None)
            },
        );
        assert_eq!(timed_out, None);

        // 正常快返回
        let ok = probe_with_timeout(
            std::time::Duration::from_millis(200),
            seq,
            || (Some("D:\\Workspace".into()), None),
        );
        assert_eq!(ok, Some((Some("D:\\Workspace".into()), None)));
    }
}
