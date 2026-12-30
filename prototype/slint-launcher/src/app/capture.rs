//! 选区捕获、外部窗口目标管理、Launcher/Panel 显隐及 Super Panel 呈现与动作触发。

use super::*;

impl NativeApp {
    pub(super) fn hide(&self) {
        self.hide_surface(false);
    }
    pub(super) fn hide_preserving_manager_session(&self) {
        self.hide_surface(true);
    }
    pub(super) fn hide_surface(&self, preserve_manager_session: bool) {
        self.cancel_hover_prewarm();
        self.launcher_focus_pending.set(false);
        self.launcher.set_plugin_loading(false);
        self.clear_clipboard_capsule(false);
        self.search_generation.fetch_add(1, Ordering::SeqCst);
        visual::cancel_surface_window_show_hook();
        if let Some(cancelled) = self.capture_cancel.borrow_mut().take() {
            cancelled.store(true, Ordering::SeqCst);
        }
        self.state.borrow_mut().hide();
        native_input::observe_capture(false);
        native_input::observe_panel(0);
        self.cancel_panel_result();
        self.panel.borrow_mut().take();
        let _ = self.launcher.hide();
        // Only transient render/query data is cleared; persistent data belongs to state stores.
        self.launcher.set_query("".into());
        self.launcher.set_search_mode("".into());
        self.launcher
            .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        self.launcher.set_status("".into());
        self.launcher.set_status_is_error(false);
        self.launcher.set_file_retry_visible(false);
        self.launcher.set_file_settings_visible(false);
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_file_engine_source("".into());
        self.launcher.set_file_category_counts(ModelRc::default());
        self.last_preview_text.borrow_mut().clear();
        self.file_hits.borrow_mut().clear();
        self.file_icon_pixels.borrow_mut().clear();
        self.launcher
            .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
        self.app_icon_jobs.update(&[], &self.events);
        self.targets.borrow_mut().clear();
        self.website_targets.borrow_mut().clear();
        self.plugin_targets.borrow_mut().clear();
        self.website_icon_load.borrow_mut().take();
        self.launcher_icons.borrow_mut().clear();
        self.launcher.set_website_shortcuts(ModelRc::default());
        self.launcher.set_plugin_shortcuts(ModelRc::default());
        self.launcher.set_websites_expanded(false);
        if !preserve_manager_session {
            self.end_manager_session();
            self.pending_handoff.borrow_mut().take();
        }
        eprintln!("app: surface=hidden");
    }

    pub(super) fn show_launcher(&self) -> bool {
        self.show_launcher_with_ack(None)
    }
    pub(super) fn refresh_app_catalog(&self) {
        let events = self.events.clone();
        crate::index::request_refresh(crate::config::profile_root(), move || {
            let _ = events.send(AppEvent::AppCatalogReady);
        });
    }
    pub(super) fn show_launcher_with_ack(
        &self,
        shown_reply: Option<std::sync::mpsc::SyncSender<bool>>,
    ) -> bool {
        self.show_launcher_from_origin(shown_reply, None)
    }
    pub(super) fn capture_external_target(&self, hwnd: isize) -> Option<crate::paste_target::PasteTarget> {
        let electron_pid = self
            .runtime
            .borrow()
            .as_ref()
            .and_then(HostRuntime::electron_pid);
        let origin = crate::paste_target::PasteTarget::capture_excluding(hwnd, electron_pid);
        if let Some(target) = origin {
            self.external.set(target);
            visual::record_last_active_window(target.window);
        } else if hwnd == 0
            || visual::window_info(hwnd)
                .is_none_or(|info| visual::is_desktop_window_class(&info.class_name))
        {
            // 从桌面唤起或前台窗口已销毁时显式清空过时的外部窗口快照（不误清切自自身宿主窗口的场景）
            visual::clear_last_active_window();
        }
        origin
    }

    pub(super) fn show_launcher_from_origin(
        &self,
        mut shown_reply: Option<std::sync::mpsc::SyncSender<bool>>,
        origin: Option<crate::paste_target::PasteTarget>,
    ) -> bool {
        let returning_from_temporary_window = shown_reply.is_some();
        if !returning_from_temporary_window {
            if let Some(origin) = origin {
                self.external.set(origin);
            } else {
                self.capture_external_target(visual::current_foreground());
            }
        }
        self.hide();
        self.launcher_focus_pending
            .set(returning_from_temporary_window);
        self.state.borrow_mut().launcher();
        self.launcher
            .set_expanded(self.settings.borrow()["launcherDisplayMode"] == "expanded");
        self.apply_theme();
        self.refresh_shortcuts();
        // 仅在有效期内且尚未被消费的新鲜用户复制才自动带入胶囊（判完立即清零，一次性消费）
        let pending_capsule = if !returning_from_temporary_window {
            let ttl = self.config.clipboard_auto_paste_ttl();
            if crate::clipboard::consume_fresh_copy(ttl) {
                crate::clipboard::read_paste_payload()
            } else {
                None
            }
        } else {
            crate::clipboard::mark_consumed();
            None
        };
        let launcher_hwnd = crate::window_by_title("WebTools Launcher");
        if launcher_hwnd == 0 {
            let _ = visual::arm_surface_window_show_hook();
        } else {
            visual::disable_window_transitions(launcher_hwnd);
        }
        if let Err(error) = self.launcher.show() {
            eprintln!("app: Launcher show failed: {error}");
            self.launcher_focus_pending.set(false);
            self.state.borrow_mut().hide();
            if let Some(reply) = shown_reply.take() {
                let _ = reply.send(false);
            }
            return false;
        }
        let launcher_hwnd = crate::window_by_title("WebTools Launcher");
        if launcher_hwnd != 0 && !visual::disable_window_transitions(launcher_hwnd) {
            eprintln!("app: Launcher window preparation failed hwnd=0x{launcher_hwnd:x}");
        }
        visual::place_launcher_now();
        if let Some(payload) = pending_capsule {
            self.apply_clipboard_capsule(payload);
        }
        let active = visual::focus_launcher_window(launcher_hwnd);
        if active {
            self.launcher.invoke_focus_input();
            // HWND creation queues winit activation events on the first show.
            // Restore the editor after those events, without stealing focus if
            // the user has already switched to another window.
            let launcher = self.launcher.as_weak();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(launcher) = launcher.upgrade() {
                    let hwnd = crate::window_by_title("WebTools Launcher");
                    if launcher.window().is_visible() && hwnd != 0 && visual::current_foreground() == hwnd
                        && visual::focus_launcher_window(hwnd) { launcher.invoke_focus_input(); }
                }
            });
        }
        if !active && std::env::var("WT_FOCUS_TRACE").is_ok() {
            eprintln!("app: Launcher is visible but Windows did not activate it on first request");
        }
        // This acknowledgement means the Launcher surface was shown. Electron
        // closes the temporary window after this reply, then sends a second
        // focus request. Keep blur-to-hide suppressed until that handoff ends.
        if let Some(reply) = shown_reply.take() {
            let _ = reply.send(self.launcher.window().is_visible());
        }
        if !active && !returning_from_temporary_window {
            retry_launcher_focus(
                self.launcher.as_weak(),
                self.launcher_focus_pending.clone(),
                10,
            );
        }
        eprintln!("app: surface=launcher pid={}", std::process::id());
        true
    }
    pub(super) fn refocus_launcher_after_handoff(&self) -> bool {
        if self.state.borrow().active != Surface::Launcher || !self.launcher.window().is_visible() {
            self.launcher_focus_pending.set(false);
            return false;
        }
        self.launcher_focus_pending.set(true);
        visual::place_launcher_now();
        let hwnd = crate::window_by_title("WebTools Launcher");
        let active = visual::focus_launcher_window(hwnd);
        if active {
            self.launcher_focus_pending.set(false);
            self.launcher.invoke_focus_input();
        } else {
            retry_launcher_focus(
                self.launcher.as_weak(),
                self.launcher_focus_pending.clone(),
                10,
            );
        }
        active
    }
    pub(super) fn capture(&self) {
        self.capture_with_source(false);
    }
    pub(super) fn capture_with_source(&self, from_mouse: bool) {
        if !self.panel_settings.borrow().enabled() {
            return;
        }
        *TRIGGER_AT.lock().unwrap() = Some(std::time::Instant::now());
        let toggle_off = {
            let state = self.state.borrow();
            state.active == Surface::Panel || state.is_pending()
        };
        if toggle_off {
            self.hide();
            return;
        }
        let panel_anchor = visual::cursor_position();
        let raw_foreground = visual::current_foreground();
        let original_foreground =
            if raw_foreground == crate::window_by_title("WebTools Launcher") {
                self.external.get().window
            } else {
                raw_foreground
            };
        let point_window = if from_mouse {
            visual::work_window_at(panel_anchor)
        } else {
            None
        };
        let (foreground, window_info) = match point_window {
            Some(info) if visual::is_capturable_point_window(&info) => {
                if info.hwnd != original_foreground
                    && !visual::is_desktop_window_class(&info.class_name)
                {
                    self.hide_preserving_manager_session();
                    if visual::focus_window_for_capture(info.hwnd) {
                        (info.hwnd, Some(info))
                    } else {
                        (
                            original_foreground,
                            visual::window_info(original_foreground),
                        )
                    }
                } else {
                    self.hide_preserving_manager_session();
                    (info.hwnd, Some(info))
                }
            }
            _ => {
                self.hide_preserving_manager_session();
                (
                    original_foreground,
                    visual::window_info(original_foreground),
                )
            }
        };
        self.capture_external_target(foreground);
        visual::restore_foreground(foreground);
        let generation = self.state.borrow_mut().capture();
        native_input::observe_capture(true);
        let capture_token = native_input::capture_token();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.capture_cancel.replace(Some(cancelled.clone()));
        if !self.state.borrow_mut().show_pending_panel(generation) {
            self.hide();
            return;
        }
        let mut panel = match PanelController::new(
            String::new(),
            None,
            window_info.clone(),
            &self.rows.borrow(),
            self.events.clone(),
            self.panel_settings.clone(),
        ) {
            Ok(panel) => panel,
            Err(error) => {
                eprintln!("app: panel creation failed: {error}");
                self.hide();
                return;
            }
        };
        let (_, engine_name, _, _) = visual::resolve_web_engine(
            &self.settings.borrow(),
            self.selected_web_engine.borrow().as_deref(),
        );
        panel.set_search_engine_name(engine_name);
        // 先以九宫格（board）模式 0ms 即时展示，后台异步捕获若命中文本/文件/图像再无缝切换为上下文卡片；
        // 无选中内容时避免先显示空白捕获占位并苦等 250~400ms。
        let launcher_theme = self.launcher.global::<crate::HostTheme>();
        let panel_theme = panel.ui.global::<crate::HostTheme>();
        panel_theme.set_light(launcher_theme.get_light());
        panel_theme.set_fluenzy(launcher_theme.get_fluenzy());
        let panel_hwnd = crate::window_by_title("WebTools Super Panel");
        if panel_hwnd == 0 {
            let _ = visual::arm_surface_window_show_hook();
        } else {
            visual::prepare_panel_window_before_show(panel_hwnd);
        }
        if panel.ui.show().is_err() {
            visual::cancel_surface_window_show_hook();
            self.hide();
            return;
        }
        let hwnd = crate::window_by_title("WebTools Super Panel");
        if !visual::disable_window_transitions(hwnd) {
            eprintln!("app: DWM transition disable failed for Super Panel hwnd=0x{hwnd:x}");
        }
        visual::prepare_panel(&panel.ui, panel_anchor);
        native_input::observe_panel(hwnd);
        if visual::current_foreground() == hwnd {
            visual::restore_foreground(foreground);
        }
        if timing() {
            if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                eprintln!("timing: first-frame={:?}", at.elapsed());
            }
        }
        let weak = panel.ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(panel) = weak.upgrade() {
                if panel.window().is_visible() {
                    let hwnd = crate::window_by_title("WebTools Super Panel");
                    if hwnd != 0 {
                        visual::disable_window_transitions(hwnd);
                    }
                    visual::prepare_panel(&panel, panel_anchor);
                    native_input::observe_panel(hwnd);
                    if visual::current_foreground() == hwnd {
                        visual::restore_foreground(foreground);
                    }
                }
            }
        });
        self.panel.replace(Some(panel));
        let events = self.events.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let fixture = std::env::var("WT_PANEL_FAKE_SELECTION").ok();
            let current = || {
                !cancelled.load(Ordering::SeqCst)
                    && native_input::capture_current(capture_token)
                    && (fixture.is_some() || visual::current_foreground() == foreground)
            };
            if !current() {
                let _ = events.send(AppEvent::CaptureAborted(generation));
                return;
            }
            // 诊断桩跳过外部应用键鼠输入捕获
            let (text, context, captured_image) = if let Some(text) = fixture.as_ref() {
                (text.clone(), None, None)
            } else {
                let shell = crate::shell_context::capture_from(
                    windows::Win32::Foundation::HWND(foreground as *mut _),
                );
                if shell.is_some() {
                    (String::new(), shell, None)
                } else {
                    match visual::capture_selection_payload_while(current) {
                        Some(visual::CapturedSelection::Text(text)) => (text, None, None),
                        Some(visual::CapturedSelection::Image(image)) => {
                            (String::new(), None, Some(image))
                        }
                        Some(visual::CapturedSelection::Files(paths)) => (
                            String::new(),
                            Some(ShellContext {
                                kind: crate::shell_context::ShellKind::Files,
                                folder_path: String::new(),
                                folder_name: String::new(),
                                items: paths,
                            }),
                            None,
                        ),
                        None => (String::new(), None, None),
                    }
                }
            };
            if !current() {
                let _ = events.send(AppEvent::CaptureAborted(generation));
                return;
            }
            if timing() {
                if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                    eprintln!(
                        "timing: capture={:?} text={} shell={} image={}",
                        at.elapsed(),
                        text.chars().count() > 0,
                        context.is_some(),
                        captured_image.is_some()
                    );
                }
            }
            pump::activate(&events, AppEvent::Captured {
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor: panel_anchor,
            });
        }));
        eprintln!("app: surface=panel pid={} hwnd={hwnd}", std::process::id());
    }
    pub(super) fn present(
        &self,
        generation: u64,
        text: String,
        context: Option<ShellContext>,
        captured_image: Option<crate::clipboard::CapturedImage>,
        window_info: Option<crate::visual::WorkWindowInfo>,
        foreground: isize,
        anchor: Option<(i32, i32)>,
    ) {
        if std::env::var_os("WT_PANEL_FAKE_SELECTION").is_none()
            && visual::current_foreground() != foreground
        {
            let cancelled = self.state.borrow_mut().cancel(generation);
            if cancelled {
                self.hide();
            }
            return;
        }
        if !self.state.borrow_mut().present(generation) {
            return;
        }
        if captured_image.is_some() {
            // 同步消费剪贴板新鲜度，避免面板刚捕获的贴图在随后呼出搜索框时重复弹出胶囊
            crate::clipboard::mark_consumed();
        }
        let preview_text = text.clone();
        // 仅纯文本选区触发翻译预览；避免图像/文件上下文误触发
        let selected_text_context = context.is_none() && captured_image.is_none();
        native_input::observe_capture(false);
        let mut panel_slot = self.panel.borrow_mut();
        let Some(panel) = panel_slot.as_mut() else {
            drop(panel_slot);
            self.hide();
            return;
        };
        let empty_capture =
            text.trim().is_empty() && context.is_none() && captured_image.is_none();
        if empty_capture && panel.ui.get_mode() != "capturing" {
            // 面板已以九宫格模式 0ms 展示且本次未捕获到选区，保持界面纹丝不动，避免闪烁或打断鼠标操作
            drop(panel_slot);
            *self.last_preview_text.borrow_mut() = String::new();
            return;
        }
        let (_, engine_name, _, _) = visual::resolve_web_engine(
            &self.settings.borrow(),
            self.selected_web_engine.borrow().as_deref(),
        );
        panel.set_search_engine_name(engine_name);
        panel.set_context(
            text,
            context,
            captured_image,
            window_info,
            &self.rows.borrow(),
        );
        let hwnd = crate::window_by_title("WebTools Super Panel");
        if timing() {
            if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                eprintln!("timing: context-ready={:?}", at.elapsed());
            }
        }
        visual::prepare_panel(&panel.ui, anchor);
        panel.ui.window().request_redraw();
        visual::invalidate_window(hwnd);
        let weak = panel.ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(panel) = weak.upgrade() {
                if panel.window().is_visible() {
                    let hwnd = crate::window_by_title("WebTools Super Panel");
                    if hwnd != 0 {
                        visual::disable_window_transitions(hwnd);
                    }
                    visual::prepare_panel(&panel, anchor);
                    panel.window().request_redraw();
                    visual::invalidate_window(hwnd);
                    native_input::observe_panel(hwnd);
                    eprintln!("app: panel-mapped hwnd={hwnd}");
                    if visual::current_foreground() == hwnd {
                        visual::restore_foreground(foreground);
                    }
                }
            }
        });
        drop(panel_slot);
        if selected_text_context {
            *self.last_preview_text.borrow_mut() = preview_text.clone();
            self.start_translation_preview(&preview_text);
        } else {
            self.last_preview_text.borrow_mut().clear();
        }
        eprintln!("app: panel-context-ready hwnd={hwnd}");
    }
    pub(super) fn cancel_pending_capture_after_interaction(&self) {
        if !self.state.borrow().is_pending() {
            return;
        }
        if let Some(cancelled) = self.capture_cancel.borrow_mut().take() {
            cancelled.store(true, Ordering::SeqCst);
        }
        native_input::observe_capture(false);
        self.state.borrow_mut().cancel_pending();
    }

    pub(super) fn cancel_panel_result(&self) {
        let binding = self.panel_result.borrow_mut().take();
        if let Some(panel) = self.panel.borrow_mut().as_mut() {
            panel.clear_confirmation();
        }
        let Some(binding) = binding.filter(|binding| binding.cancellable) else {
            return;
        };
        let session_id = webtools_ipc::new_request_id();
        self.ownership.begin_session(&session_id);
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let tx = runtime.handle();
            if tx.send(HostCommand::SyncOwnership).is_ok()
                && tx
                    .send(HostCommand::CancelResult {
                        request_id: binding.request_id,
                        plugin: binding.plugin,
                        feature: binding.feature,
                        session_id: session_id.clone(),
                    })
                    .is_ok()
            {
                return;
            }
        }
        self.ownership.end_session(&session_id);
    }
    pub(super) fn send_ai_consent_decision(
        &self,
        confirmation: webtools_ipc::quick_result::AIConfirmation,
        approved: bool,
    ) {
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let _ = runtime.handle().send(HostCommand::AIConsentDecision {
                confirmation,
                approved,
            });
        }
    }
    pub(super) fn start_translation_preview(&self, text: &str) {
        if !self.panel_settings.borrow().auto_translation_preview()
            || !is_translation_preview_candidate(text)
        {
            return;
        }
        let request_id = webtools_ipc::new_request_id();
        let plugin = "webtools.translation".to_string();
        let feature = "translate-text".to_string();
        self.panel_result.replace(Some(PanelResultBinding {
            request_id: request_id.clone(),
            plugin: plugin.clone(),
            feature: feature.clone(),
            cancellable: true,
        }));
        if let Some(panel) = self.panel.borrow().as_ref() {
            panel.ui.set_result_error(false);
            panel.ui.set_result_cancelled(false);
            panel.ui.set_result_copied(false);
            panel.ui.set_result_source("自动翻译 · 请求中".into());
            panel.ui.set_result_body("正在获取译文预览…".into());
            panel.ui.set_result_cancel_visible(true);
            panel.ui.set_result_visible(true);
        }
        let command = HostCommand::preview_translation(text.to_string(), request_id);
        self.prewarm_manager_if_needed();
        let sent = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(|runtime| runtime.handle().send(command).is_ok());
        if !sent {
            self.panel_result.borrow_mut().take();
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.ui.set_result_cancel_visible(false);
                panel.ui.set_result_error(true);
                panel
                    .ui
                    .set_result_body("翻译预览暂不可用，请重试或点击下方翻译按钮进入独立窗口。".into());
            }
        }
    }
    pub(super) fn invoke_panel_action(&self, i: i32, is_board: bool) {
        self.cancel_pending_capture_after_interaction();
        let action = self
            .panel
            .borrow()
            .as_ref()
            .and_then(|p| p.action(i, is_board));
        if let Some((plugin, feature, selection)) = action {
            if plugin == "webtools.host" {
                let opened = match feature.as_str() {
                    "search-selected-text" => {
                        let text = selection
                            .as_ref()
                            .filter(|selection| {
                                selection.kind == webtools_ipc::projection::ContextKind::Text
                            })
                            .and_then(|selection| selection.text.as_deref())
                            .unwrap_or_default();
                        let (_, _, template, _) = visual::resolve_web_engine(
                            &self.settings.borrow(),
                            self.selected_web_engine.borrow().as_deref(),
                        );
                        !text.is_empty() && crate::shell::open_search_template(&template, text)
                    }
                    "open-selected-link" => selection
                        .as_ref()
                        .filter(|selection| {
                            selection.kind == webtools_ipc::projection::ContextKind::Text
                        })
                        .and_then(|selection| selection.text.as_deref())
                        .is_some_and(|text| crate::shell::open_url(text.trim())),
                    "open-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .is_some_and(crate::shell::open_file),
                    "save-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .and_then(crate::clipboard::save_captured_image_to_desktop)
                        .is_some_and(|saved| {
                            let saved_str = saved.to_string_lossy();
                            crate::shell::show_file_in_folder(&saved_str, false)
                        }),
                    "reveal-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .is_some_and(|path| crate::shell::show_file_in_folder(path, false)),
                    "open-explorer-terminal" | "open-explorer-cmd" | "open-explorer-powershell" => {
                        let folder = selection
                            .as_ref()
                            .and_then(|selection| selection.items.first())
                            .map(|(_, path)| path.as_str())
                            .unwrap_or_default();
                        if folder.is_empty() {
                            false
                        } else {
                            match feature.as_str() {
                                "open-explorer-terminal" => crate::shell::open_terminal(folder),
                                "open-explorer-cmd" => crate::shell::open_cmd(folder),
                                "open-explorer-powershell" => crate::shell::open_powershell(folder),
                                _ => false,
                            }
                        }
                    }
                    _ => false,
                };
                if opened {
                    self.hide();
                } else if let Some(panel) = self.panel.borrow().as_ref() {
                    panel.ui.set_status_is_error(true);
                    panel.ui.set_status_text("无法打开所选内容。".into());
                }
            } else if plugin == "webtools.translation" && feature == "translate-text" {
                let selected_text = selection
                    .as_ref()
                    .filter(|selection| {
                        selection.kind == webtools_ipc::projection::ContextKind::Text
                    })
                    .and_then(|selection| selection.text.clone());
                self.cancel_panel_result();
                let command = selected_text.map_or_else(
                    || HostCommand::invoke(plugin, feature, selection),
                    |text| HostCommand::translation(text, "super-panel"),
                );
                self.open_manager_target(command);
            } else if let Some(selection) = selection {
                let command_feature = self.is_command_feature(&plugin, &feature);
                if selection.kind == webtools_ipc::projection::ContextKind::Text && command_feature {
                    let request_id = webtools_ipc::new_request_id();
                    self.cancel_panel_result();
                    self.panel_result.replace(Some(PanelResultBinding {
                        request_id: request_id.clone(),
                        plugin: plugin.clone(),
                        feature: feature.clone(),
                        cancellable: true,
                    }));
                    self.command(HostCommand::invoke_with_request_id(
                        plugin,
                        feature,
                        Some(selection),
                        request_id,
                    ));
                } else {
                    let command = HostCommand::invoke(plugin, feature, Some(selection));
                    if command_feature {
                        if self.command_with_dedicated_session(command) {
                            self.hide();
                        } else if let Some(panel) = self.panel.borrow().as_ref() {
                            panel.ui.set_status_is_error(true);
                            panel.ui.set_status_text("管理端未就绪，请稍后重试。".into());
                        }
                    } else {
                        self.open_manager_target(command);
                    }
                }
            } else {
                let command_feature = self.is_command_feature(&plugin, &feature);
                let command = HostCommand::invoke(plugin, feature, None);
                if command_feature {
                    if self.command_with_dedicated_session(command) {
                        self.hide();
                    } else if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(true);
                        panel.ui.set_status_text("管理端未就绪，请稍后重试。".into());
                    }
                } else {
                    self.open_manager_target(command);
                }
            }
        }
    }
    pub(super) fn escape(&self) {
        let consent_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_consent_visible());
        if consent_visible {
            if let Some(confirmation) = self
                .panel
                .borrow_mut()
                .as_mut()
                .and_then(PanelController::take_confirmation)
            {
                self.send_ai_consent_decision(confirmation, false);
            }
            return;
        }
        let result_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_result_visible());
        if result_visible {
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.close_result();
            }
            self.cancel_panel_result();
            return;
        }
        let chooser_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_chooser_visible());
        if chooser_visible {
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.ui.set_chooser_visible(false);
            }
            return;
        }
        self.hide();
    }
}

fn retry_launcher_focus(
    launcher: slint::Weak<Baseline>,
    handoff_pending: Rc<Cell<bool>>,
    attempts_left: u8,
) {
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        let Some(launcher) = launcher.upgrade() else {
            handoff_pending.set(false);
            return;
        };
        if !launcher.window().is_visible() {
            if attempts_left > 1 {
                retry_launcher_focus(
                    launcher.as_weak(),
                    handoff_pending.clone(),
                    attempts_left - 1,
                );
            } else {
                handoff_pending.set(false);
            }
            return;
        }

        visual::place_launcher_now();
        let hwnd = crate::window_by_title("WebTools Launcher");
        let active = visual::focus_launcher_window(hwnd);
        if active {
            launcher.invoke_focus_input();
            handoff_pending.set(false);
            return;
        }

        if attempts_left > 1 {
            retry_launcher_focus(
                launcher.as_weak(),
                handoff_pending.clone(),
                attempts_left - 1,
            );
        } else {
            handoff_pending.set(false);
        }
    });
}
