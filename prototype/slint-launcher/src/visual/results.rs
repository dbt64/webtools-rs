//! 搜索结果构建、剪贴板结果展示模型与高亮渲染辅助。

use super::*;
use serde_json::Value;
use webtools_ipc::projection::FeatureRow;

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
