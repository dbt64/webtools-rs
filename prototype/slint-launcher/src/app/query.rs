//! 搜索查询、选择状态恢复、剪贴板胶囊交互、文件搜索结果与目标激活。

use super::*;

/// 判断两个搜索目标是否指向同一业务条目，用于在后台数据刷新时保留当前高亮项。
fn target_identity_matches(left: &visual::Target, right: &visual::Target) -> bool {
    match (left, right) {
        (
            visual::Target::Application(left_catalog, left_idx),
            visual::Target::Application(right_catalog, right_idx),
        ) => left_catalog
            .apps
            .get(*left_idx)
            .zip(right_catalog.apps.get(*right_idx))
            .is_some_and(|(a, b)| a.id == b.id),
        (
            visual::Target::SavedWebsite { recent_key: a, .. },
            visual::Target::SavedWebsite { recent_key: b, .. },
        ) => a == b,
        (visual::Target::Website(a), visual::Target::Website(b))
        | (visual::Target::WebSearch(a), visual::Target::WebSearch(b))
        | (visual::Target::FilePath(a), visual::Target::FilePath(b))
        | (visual::Target::SearchFiles(a), visual::Target::SearchFiles(b)) => a == b,
        (
            visual::Target::Feature {
                plugin: lp,
                feature: lf,
                ..
            },
            visual::Target::Feature {
                plugin: rp,
                feature: rf,
                ..
            },
        ) => lp == rp && lf == rf,
        (visual::Target::Translation(_), visual::Target::Translation(_)) => true,
        _ => false,
    }
}

/// 后台刷新列表时计算应保留的高亮索引：优先追踪原选中目标，否则钳制旧索引。
pub(super) fn resolve_preserved_selection(
    previous_target: Option<&visual::Target>,
    previous_selected: i32,
    new_targets: &[visual::Target],
) -> i32 {
    if new_targets.is_empty() {
        return -1;
    }
    if let Some(previous) = previous_target {
        if let Some(position) = new_targets
            .iter()
            .position(|candidate| target_identity_matches(previous, candidate))
        {
            return position as i32;
        }
    }
    if previous_selected >= 0 {
        previous_selected.min((new_targets.len() - 1) as i32)
    } else {
        0
    }
}

/// 判断搜索目标是否需要 Electron 宿主执行（用于键盘移动与鼠标悬停预热）。
pub(super) fn target_needs_electron(target: &visual::Target) -> bool {
    matches!(
        target,
        visual::Target::Feature { .. } | visual::Target::Translation(_)
    )
}

/// 判断搜索输入期是否应自动触发 Electron 预热。
/// 仅当当前高亮项为真实命中的插件（`Target::Feature`）时触发，避免被尾部兜底翻译项误触发。
pub(super) fn targets_should_prewarm(targets: &[visual::Target], selected: i32) -> bool {
    selected >= 0
        && targets
            .get(selected as usize)
            .is_some_and(|target| matches!(target, visual::Target::Feature { .. }))
}

impl NativeApp {
    pub(super) fn record_recent(&self, key: String) {
        if let Err(error) = self.launcher_state.lock().unwrap().record_recent(key) {
            eprintln!("search memory: failed to save recent command: {error}");
        }
    }

    pub(super) fn open_launcher_url(&self, url: &str, recent_key: Option<String>) {
        if crate::shell::open_url(url) {
            if let Some(key) = recent_key {
                self.record_recent(key);
            }
            self.hide();
        } else {
            self.launcher.set_status_is_error(true);
            self.launcher.set_status("无法打开该网址".into());
        }
    }

    pub(super) fn activate_target(&self, target: Option<visual::Target>) {
        match target {
            Some(visual::Target::Application(catalog, index)) => {
                match catalog.launch(index) {
                    Ok(_) => {
                        let query = self.launcher.get_query().to_string();
                        let app = &catalog.apps[index];
                        if let Err(error) = self.launcher_state.lock().unwrap()
                            .record_app_launch(&query, &app.id, app.recent_key()) {
                            eprintln!("search memory: failed to record launch: {error}");
                        }
                        self.hide();
                    }
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher
                            .set_status(format!("启动失败：{error}").into());
                    }
                }
            }
            Some(visual::Target::SavedWebsite { url, recent_key }) => {
                self.open_launcher_url(&url, Some(recent_key));
            }
            Some(visual::Target::Website(url) | visual::Target::WebSearch(url)) => {
                self.open_launcher_url(&url, None);
            }
            Some(visual::Target::FilePath(path)) => {
                match crate::file_search::perform_file_operation(&path, 0) {
                    Ok(()) => self.hide(),
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_status(error.into());
                    }
                }
            }
            Some(visual::Target::RevealFile(path)) => {
                match crate::file_search::perform_file_operation(&path, 1) {
                    Ok(()) => self.hide(),
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_status(error.into());
                    }
                }
            }
            Some(visual::Target::Feature {
                plugin,
                feature,
                launcher_text,
            }) => {
                let command =
                    HostCommand::invoke_launcher(plugin.clone(), feature.clone(), launcher_text);
                if self.is_command_feature(&plugin, &feature) {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在执行插件功能…".into());
                    self.command(command);
                } else {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开插件功能…".into());
                    self.open_manager_target(command);
                }
            }
            Some(visual::Target::FeatureWithSelection {
                plugin,
                feature,
                selection,
            }) => {
                let command = HostCommand::invoke_launcher_with_selection(
                    plugin.clone(),
                    feature.clone(),
                    selection,
                );
                if self.is_command_feature(&plugin, &feature) {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在执行插件功能…".into());
                    self.command(command);
                } else {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开插件功能…".into());
                    self.open_manager_target(command);
                }
            }
            Some(visual::Target::Translation(text)) => self.open_translation(text),
            Some(visual::Target::SearchFiles(query)) => {
                self.record_recent("webtools.files/search/文件搜索".into());
                self.clear_clipboard_capsule(false);
                let file_query = format!("file:{query}");
                self.launcher.set_query(file_query.clone().into());
                self.query(&file_query);
                self.launcher.invoke_focus_input_at_end(file_query.len() as i32);
            }
            None => {}
        }
    }

    pub(super) fn refresh_shortcuts(&self) {
        if self.state.borrow().active != Surface::Launcher {
            return;
        }
        let websites = self.settings.borrow()["websites"].clone();
        let features = self.rows.borrow();
        let (sites, plugins) = crate::launcher_shortcuts::project(&websites, &features);
        let mut images =
            crate::icons::saved_website_icons(&crate::config::profile_root(), &websites);
        for shortcut in &plugins {
            if let Some(image) = shortcut
                .icon_reference
                .as_deref()
                .and_then(crate::icons::from_data_url)
            {
                images.insert(shortcut.id.clone(), image);
            }
        }
        let render = |items: &[crate::launcher_shortcuts::Shortcut]| {
            items
                .iter()
                .map(|item| item.visual(images.get(&item.id).cloned()))
                .collect::<Vec<_>>()
        };
        self.launcher
            .set_website_shortcuts(ModelRc::new(VecModel::from(render(&sites))));
        self.launcher
            .set_plugin_shortcuts(ModelRc::new(VecModel::from(render(&plugins))));
        *self.website_targets.borrow_mut() = sites.into_iter().map(|site| site.target).collect();
        *self.plugin_targets.borrow_mut() =
            plugins.into_iter().map(|plugin| plugin.target).collect();
        *self.launcher_icons.borrow_mut() = images;
        if self.launcher.get_website_shortcuts().row_count() <= 6 {
            self.launcher.set_websites_expanded(false);
        }
    }

    pub(super) fn query(&self, text: &str) {
        self.query_with_selection(text, false);
    }
    /// 后台刷新（如 Electron 启动同步插件/网址或应用目录就绪）时调用，保持用户当前选中的高亮项不回跳。
    pub(super) fn query_preserving_selection(&self, text: &str) {
        self.query_with_selection(text, true);
    }
    pub(super) fn request_full_launcher_repaint(&self) {
        self.launcher.window().request_redraw();
        visual::invalidate_launcher_window();
        let launcher = self.launcher.as_weak();
        slint::Timer::single_shot(Duration::from_millis(24), move || {
            if let Some(launcher) = launcher.upgrade() {
                if launcher.window().is_visible() {
                    launcher.window().request_redraw();
                    visual::invalidate_launcher_window();
                }
            }
        });
    }

    pub(super) fn apply_clipboard_capsule(&self, payload: crate::clipboard::ClipboardPayload) {
        let payload = match payload {
            crate::clipboard::ClipboardPayload::Image {
                width,
                height,
                png_path: None,
            } => {
                if let Some(captured) = crate::clipboard::capture_clipboard_image_to_temp() {
                    crate::clipboard::ClipboardPayload::Image {
                        width: captured.width,
                        height: captured.height,
                        png_path: Some(captured.png_path),
                    }
                } else {
                    crate::clipboard::ClipboardPayload::Image {
                        width,
                        height,
                        png_path: None,
                    }
                }
            }
            other => other,
        };
        self.launcher.set_search_mode("".into());
        self.launcher
            .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_has_clipboard_capsule(true);
        self.launcher
            .set_clipboard_capsule_kind(payload.kind().into());
        self.launcher
            .set_clipboard_capsule_label(payload.capsule_label().into());
        self.launcher.set_query("".into());
        *self.clipboard_capsule.borrow_mut() = Some(payload);
        self.query("");
        self.launcher.invoke_focus_input();
        self.request_full_launcher_repaint();
    }

    pub(super) fn paste_clipboard_into_capsule(&self) {
        // 手动 Ctrl+V 不受自动带入 TTL 限制，同时消费当前新鲜度避免关窗重开重复带入
        crate::clipboard::mark_consumed();
        if let Some(payload) = crate::clipboard::read_paste_payload() {
            self.apply_clipboard_capsule(payload);
        }
    }

    pub(super) fn clear_clipboard_capsule(&self, refresh_query: bool) {
        let had = self.clipboard_capsule.borrow_mut().take().is_some();
        self.launcher.set_has_clipboard_capsule(false);
        self.launcher.set_clipboard_capsule_label("".into());
        self.launcher.set_clipboard_capsule_kind("".into());
        if had && refresh_query {
            let current = self.launcher.get_query().to_string();
            self.query(&current);
            self.launcher.invoke_focus_input();
            self.request_full_launcher_repaint();
        }
    }

    pub(super) fn edit_clipboard_capsule(&self) {
        let existing = self.clipboard_capsule.borrow_mut().take();
        self.launcher.set_has_clipboard_capsule(false);
        self.launcher.set_clipboard_capsule_label("".into());
        self.launcher.set_clipboard_capsule_kind("".into());
        if let Some(crate::clipboard::ClipboardPayload::Text(text)) = existing {
            let single = text.replace(['\r', '\n'], " ");
            self.launcher.set_query(single.clone().into());
            self.query(&single);
            self.launcher.invoke_focus_input_at_end(single.len() as i32);
        } else {
            self.query("");
            self.launcher.invoke_focus_input();
        }
    }

    pub(super) fn query_with_selection(&self, text: &str, preserve_selection: bool) {
        let generation = self.search_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(payload) = self.clipboard_capsule.borrow().clone() {
            self.launcher.set_status_is_error(false);
            self.launcher.set_file_retry_visible(false);
            self.launcher.set_file_settings_visible(false);
            self.launcher.set_search_mode("".into());
            self.launcher.set_web_engines(ModelRc::new(VecModel::from(
                Vec::<crate::WebEngineOption>::new(),
            )));
            self.launcher.set_file_search_mode(false);
            self.launcher.set_file_menu_visible(false);
            self.launcher.set_file_category_focused(false);
            self.launcher.set_file_engine_source("".into());
            let settings = self.settings.borrow().clone();
            let features = self.rows.borrow().clone();
            let (rows, targets) = visual::build_for_clipboard(
                &payload,
                text,
                &features,
                &settings,
                &self.launcher_icons.borrow(),
            );
            let next_selected = if rows.is_empty() {
                -1
            } else if preserve_selection {
                self.launcher
                    .get_selected()
                    .clamp(0, (rows.len() as i32) - 1)
            } else {
                0
            };
            *self.targets.borrow_mut() = targets;
            self.launcher.set_selected(next_selected);
            self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
            self.launcher.set_status("".into());
            return;
        }
        let raw = text.trim();
        self.launcher.set_status_is_error(false);
        self.launcher.set_file_retry_visible(false);
        self.launcher.set_file_settings_visible(false);
        if raw
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
        {
            self.launcher.set_search_mode("".into());
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
            self.launcher.set_file_search_mode(true);
            self.launcher.set_file_menu_visible(false);
            self.launcher.set_file_category_focused(false);
            self.launcher.set_file_engine_source("".into());
            self.launcher
                .set_file_category_counts(ModelRc::new(VecModel::from(vec![0; crate::file_search::FileCategory::ALL.len()])));
            self.file_hits.borrow_mut().clear();
            self.file_icon_pixels.borrow_mut().clear();
            self.file_category
                .set(crate::file_search::FileCategory::All);
            self.launcher.set_file_category_selected(0);
            let query = raw[5..].trim().to_string();
            self.launcher
                .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
            self.targets.borrow_mut().clear();
            self.launcher.set_selected(-1);
            let settings = self.settings.borrow();
            if settings["everythingEnabled"] != true {
                self.launcher.set_file_settings_visible(true);
                self.launcher
                    .set_status("请先在 WebTools 设置中启用文件搜索，并关联便携或本机 Everything 引擎。".into());
            } else if query.is_empty() {
                self.launcher.set_file_engine_source("Everything · 已就绪".into());
                self.launcher
                    .set_status("在 file: 后输入文件名关键词即可按左侧 9 类筛选文件；选中后按 Shift+F10 或点击 ⋮ 调出操作菜单。".into());
            } else {
                self.launcher.set_status("正在搜索 Everything…".into());
                let path = settings["everythingEsPath"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                drop(settings);
                let events = self.events.clone();
                let current = self.search_generation.clone();
                self.workers.borrow_mut().push(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(160));
                    if current.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let result = crate::file_search::search_with_progress(
                        &path,
                        &query,
                        || current.load(Ordering::SeqCst) == generation,
                        |status| {
                            let _ = events.send(AppEvent::FileSearchStatus {
                                generation,
                                status: status.into(),
                            });
                        },
                    );
                    let icon_paths = result
                        .as_ref()
                        .map(|output| {
                            output
                                .hits
                                .iter()
                                .take(20)
                                .map(|hit| hit.path.clone())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if current.load(Ordering::SeqCst) == generation {
                        let _ = events.send(AppEvent::FileSearchComplete { generation, result });
                    }
                    if !icon_paths.is_empty() {
                        let mut icon_pixels = Vec::with_capacity(icon_paths.len());
                        for path in icon_paths {
                            if current.load(Ordering::SeqCst) != generation {
                                return;
                            }
                            icon_pixels.push(crate::icons::file_path_pixels(&path));
                        }
                        if current.load(Ordering::SeqCst) == generation {
                            let _ = events.send(AppEvent::FileSearchIconsComplete {
                                generation,
                                icon_pixels,
                            });
                        }
                    }
                }));
            }
            return;
        }
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_file_engine_source("".into());
        self.file_hits.borrow_mut().clear();
        self.file_icon_pixels.borrow_mut().clear();
        let websites = self.settings.borrow()["websites"].clone();
        let settings = self.settings.borrow().clone();
        let features = self.rows.borrow().clone();
        let mode = if raw.starts_with('?') {
            "web"
        } else if raw.starts_with('/') {
            "websites"
        } else {
            ""
        };
        self.launcher.set_search_mode(mode.into());
        let engine_override = self.selected_web_engine.borrow().clone();
        if mode == "web" {
            let (_, active_name, _, options) =
                visual::resolve_web_engine(&settings, engine_override.as_deref());
            self.launcher.set_active_engine_name(active_name.into());
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(options)));
        } else {
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        }
        let previous_selected = self.launcher.get_selected();
        let previous_target = if preserve_selection && previous_selected >= 0 {
            self.targets
                .borrow()
                .get(previous_selected as usize)
                .cloned()
        } else {
            None
        };
        let (remembered_app, recent_apps, recent_cmd_keys) = {
            let state = self.launcher_state.lock().unwrap();
            (state.remembered(text), state.recent_app_ids(50), state.recent_cmd_keys().to_vec())
        };
        let (rows, targets) = visual::build_with_memory(
            text,
            crate::index::try_global(),
            &websites,
            &features,
            &settings,
            &self.launcher_icons.borrow(),
            remembered_app.as_deref(),
            &recent_apps,
            &recent_cmd_keys,
            engine_override.as_deref(),
        );
        let selected = if preserve_selection {
            resolve_preserved_selection(previous_target.as_ref(), previous_selected, &targets)
        } else if rows.is_empty() {
            -1
        } else {
            0
        };
        let should_prewarm = !preserve_selection && targets_should_prewarm(&targets, selected);
        *self.targets.borrow_mut() = targets;
        self.launcher.set_selected(selected);
        self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
        self.launcher.set_status("".into());
        if should_prewarm {
            self.prewarm_manager_if_needed();
        }
    }

    pub(super) fn present_file_hits(&self) {
        let category = self.file_category.get();
        let raw_query = self.launcher.get_query();
        let query = raw_query.as_str().get(5..).unwrap_or_default().trim();
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        let mut counts = vec![0i32; crate::file_search::FileCategory::ALL.len()];
        let hits = self.file_hits.borrow();
        let icon_pixels = self.file_icon_pixels.borrow();
        for (hit_index, hit) in hits.iter().enumerate() {
            let kind = crate::file_search::FileCategory::classify(
                &hit.path,
                std::path::Path::new(&hit.path).is_dir(),
            );
            counts[0] += 1;
            if let Some(slot) = counts.get_mut(kind.index().max(0) as usize) {
                *slot += 1;
            }
            if category != crate::file_search::FileCategory::All && category != kind {
                continue;
            }
            let icon = icon_pixels
                .get(hit_index)
                .and_then(Option::as_ref)
                .map(|(bytes, edge)| crate::icons::image_from_pixels(bytes, *edge));
            rows.push(crate::VisualRow {
                title: hit.name.as_str().into(),
                title_parts: visual::highlight_parts(&hit.name, query),
                subtitle: hit.location.as_str().into(),
                icon_index: kind.index(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                ..Default::default()
            });
            targets.push(visual::Target::FilePath(hit.path.clone()));
        }
        self.launcher
            .set_file_category_counts(ModelRc::new(VecModel::from(counts)));
        *self.targets.borrow_mut() = targets;
        self.launcher
            .set_selected(if rows.is_empty() { -1 } else { 0 });
        self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
        if self.launcher.get_rows().row_count() == 0 && !self.file_hits.borrow().is_empty() {
            self.launcher
                .set_status("此文件类型没有匹配的项目。".into());
        } else if self.file_hits.borrow().is_empty() {
            if self.launcher.get_file_engine_source().is_empty() {
                self.launcher
                    .set_file_engine_source("Everything · 已就绪".into());
            }
            self.launcher
                .set_status("没有找到匹配的文件或文件夹。".into());
        } else {
            self.launcher.set_status("".into());
        }
    }
}
