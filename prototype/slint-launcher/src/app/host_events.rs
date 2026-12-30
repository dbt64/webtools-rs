//! 宿主会话与预热协调、Electron 命令分发、窗口交接与 AppEvent/HostEvent 消费。

use super::*;

pub(super) fn manager_connection_notice(event: &HostEvent) -> Option<&'static str> {
    match event {
        HostEvent::Reconnecting { .. } => Some("正在连接 WebTools 管理端…"),
        HostEvent::Connected => Some(""),
        HostEvent::Disconnected(_) => Some("WebTools 管理端连接失败。"),
        _ => None,
    }
}

impl NativeApp {
    pub(super) fn begin_manager_session(&self) -> String {
        self.begin_manager_session_with_sync(true)
    }
    pub(super) fn begin_manager_session_with_sync(&self, notify_runtime: bool) -> String {
        if let Some(id) = self.active_session.borrow().clone() {
            return id;
        }
        let id = webtools_ipc::new_request_id();
        self.ownership.begin_session(&id);
        self.active_session.replace(Some(id.clone()));
        if notify_runtime {
            if let Some(runtime) = self.runtime.borrow().as_ref() {
                let _ = runtime.handle().send(HostCommand::SyncOwnership);
            }
        }
        id
    }
    pub(super) fn end_manager_session(&self) {
        let Some(id) = self.active_session.borrow_mut().take() else {
            return;
        };
        self.ownership.end_session(&id);
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let _ = runtime.handle().send(HostCommand::SyncOwnership);
        }
    }
    /// 按需获取会话所有权并确保 Electron 监管运行时已启动。
    pub(super) fn prewarm_manager_if_needed(&self) {
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        self.begin_manager_session();
        self.ensure_manager();
    }
    /// 取消尚未触发的悬停防抖预热定时器。
    pub(super) fn cancel_hover_prewarm(&self) {
        self.hover_prewarm_generation
            .set(self.hover_prewarm_generation.get().wrapping_add(1));
    }
    /// 80ms 悬停防抖预热：快速划过不触发，停稳准备点击时提前拉起 Electron。
    pub(super) fn schedule_hover_prewarm(&self, active: bool) {
        let generation = self.hover_prewarm_generation.get().wrapping_add(1);
        self.hover_prewarm_generation.set(generation);
        if !active || self.active_session.borrow().is_some() {
            return;
        }
        let events = self.events.clone();
        slint::Timer::single_shot(HOVER_PREWARM_DEBOUNCE, move || {
            let _ = events.send(AppEvent::HoverPrewarmDue(generation));
        });
    }

    pub(super) fn ensure_manager(&self) {
        self.ensure_manager_with_hint(None);
    }
    pub(super) fn ensure_manager_with_hint(&self, initial_surface_hint: Option<&'static str>) {
        let finished = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(HostRuntime::is_finished);
        if finished {
            if let Some(server)=self.mcp_server.borrow_mut().take() { server.stop(); }
            if let Some(runtime) = self.runtime.borrow_mut().take() {
                runtime.shutdown();
            }
            self.host_events.borrow_mut().take();
            eprintln!("app: replacing finished Manager runtime");
        }
        if self.runtime.borrow().is_some() {
            return;
        }
        let Some(exe) = self.config.manager_exe() else {
            return;
        };
        let args = self
            .config
            .manager_args
            .clone()
            .unwrap_or_else(|| crate::config::default_manager_args(crate::config::production_mode()));
        // The experimental host must not start a Manager against a production profile.
        if !crate::config::production_mode() && !args.iter().any(|arg| arg == "--phase4g-manager-test") {
            eprintln!(
                "app: Manager configuration needs --phase4g-manager-test for isolated development"
            );
            return;
        }
        let (events, receiver) = mpsc::channel();
        let mcp_root=crate::config::profile_root();
        // Only phase4g uses HostOptions.profile; production Manager keeps the established Nook userData.
        let manager_profile=if args.iter().any(|arg|arg=="--phase4g-manager-test") {
            webtools_ipc::mcp_store::mcp_profile_path(&mcp_root)
        } else { mcp_root.clone() };
        let runtime = HostRuntime::start_with_options(
            exe,
            args,
            Duration::from_secs(self.config.idle_trim_seconds.unwrap_or(30)),
            self.config.manager_grace_period(),
            initial_surface_hint,
            self.prefetch_cancelled.clone(),
            events,
            self.ownership.clone(),
            self.launcher_state.clone(),
            self.projection_cache.clone(),
        );
        match crate::mcp_server::McpServerHandle::new(&mcp_root,&manager_profile,runtime.mcp_dispatch(),runtime.handle()) {
            Ok(server)=>{
                let handler=server.clone(); runtime.set_mcp_handler(Box::new(move|kind,payload|handler.operation(kind,payload)));
                if server.start_saved().is_err() { eprintln!("mcp: listener unavailable; Launcher remains usable"); }
                self.mcp_server.replace(Some(server));
            },
            Err(_)=>{
                runtime.set_mcp_handler(Box::new(move|kind,_| {
                    match kind {
                        "mcp-gateway-negotiate-v1"=>Ok(serde_json::json!({})),
                        "mcp-admin-get-v1"=>Ok(serde_json::json!({"enabled":false,"running":false,"phase":"error","catalogReady":false,"activeCalls":0,"error":{"code":"MCP_CONFIG_INVALID","message":"无法读取本地 MCP 服务配置，原文件已保留。"}})),
                        _=>Err("无法读取本地 MCP 服务配置，原文件已保留。".into())
                    }
                }));
            }
        }
        self.host_events.replace(Some(receiver));
        self.runtime.replace(Some(runtime));
        eprintln!("app: manager-owner=session-scoped");
    }
    pub(super) fn command(&self, command: HostCommand) -> bool {
        let temporary_session = if self.active_session.borrow().is_none() {
            Some(self.begin_manager_session_with_sync(false))
        } else {
            None
        };
        let command = command.with_request_ownership(temporary_session.clone());
        if let Some(id) = command.request_id() {
            crate::startup::trace_window("activation", Some(id), self.runtime.borrow().as_ref().and_then(HostRuntime::electron_pid));
        }
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        self.ensure_manager();
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            match runtime.handle().send(command) {
                Ok(()) => true,
                Err(_) => {
                    if temporary_session.is_some() {
                        self.end_manager_session();
                    }
                    self.launcher.set_status_is_error(true);
                    self.launcher.set_status("管理端未就绪".into());
                    false
                }
            }
        } else {
            if temporary_session.is_some() {
                self.end_manager_session();
            }
            self.launcher.set_status_is_error(true);
            self.launcher.set_status("管理端未就绪".into());
            false
        }
    }
    /// 为即将收起表面（如快捷面板触发后台图片/文件命令）分配独立请求所有权会话，
    /// 确保面板立即关闭并释放表面 session 后，后台命令在 Electron 侧仍持有保活租约直至执行结束。
    pub(super) fn command_with_dedicated_session(&self, command: HostCommand) -> bool {
        let request_session = webtools_ipc::new_request_id();
        self.ownership.begin_session(&request_session);
        let command = command.with_request_ownership(Some(request_session.clone()));
        if let Some(id) = command.request_id() {
            crate::startup::trace_window(
                "activation",
                Some(id),
                self.runtime.borrow().as_ref().and_then(HostRuntime::electron_pid),
            );
        }
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        self.ensure_manager();
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            if runtime.handle().send(command).is_ok() {
                return true;
            }
        }
        self.ownership.end_session(&request_session);
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let _ = runtime.handle().send(HostCommand::SyncOwnership);
        }
        false
    }
    pub(super) fn open_manager_page(&self, section: &'static str) {
        self.open_manager_target(HostCommand::open_page(section));
    }
    pub(super) fn open_translation(&self, text: String) {
        self.open_manager_target(HostCommand::translation(text, "launcher"));
    }
    pub(super) fn open_manager_target(&self, command: HostCommand) {
        let source = self.state.borrow().active;
        if source == Surface::Launcher {
            self.launcher.set_plugin_loading(true);
        }
        // 不提前发送 SyncOwnership，避免在冷启动时抢占队列头部导致
        // initial_surface_hint_for_command 读不到 OpenPage 而使并行预建窗失效；
        // 若已有前一个未完成的交接请求，为本次请求分配独立所有权会话，防止前序 SessionEnded 误伤本次交接。
        let session = if self.pending_handoff.borrow().is_some() {
            let id = webtools_ipc::new_request_id();
            self.ownership.begin_session(&id);
            id
        } else {
            self.begin_manager_session_with_sync(false)
        };
        let command = command.with_request_ownership(Some(session.clone()));
        let request_id = command.request_id().unwrap_or_default().to_owned();
        if !request_id.is_empty() {
            crate::startup::trace_window("activation", Some(&request_id), self.runtime.borrow().as_ref().and_then(HostRuntime::electron_pid));
            self.pending_handoff.replace(Some(PendingWindowHandoff {
                request_id,
                session_id: session.clone(),
                source,
            }));
            match source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开窗口…".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(false);
                        panel.ui.set_status_text("正在打开窗口…".into());
                    }
                }
                Surface::Hidden => {}
            }
        }
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        let surface_hint = crate::host_runtime::initial_surface_hint_for_command(&command);
        self.ensure_manager_with_hint(surface_hint);
        let sent = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(|runtime| runtime.handle().send(command).is_ok());
        if sent {
            // Keep the source visible until Electron reports that its target
            // HWND is ready. The request owns this session through that reply.
        } else {
            self.pending_handoff.borrow_mut().take();
            if source == Surface::Launcher {
                self.launcher.set_plugin_loading(false);
            }
            if self.active_session.borrow().as_deref() == Some(session.as_str()) {
                self.end_manager_session();
            } else {
                self.ownership.end_session(&session);
            }
            match source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(true);
                    self.launcher.set_status("管理端未就绪".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(true);
                        panel.ui.set_status_text("管理端未就绪".into());
                    }
                }
                Surface::Hidden => {}
            }
        }
    }

    pub(super) fn is_command_feature(&self, plugin: &str, feature: &str) -> bool {
        self.rows.borrow().iter().any(|row| {
            row.plugin_id == plugin
                && row.feature_id == feature
                && row.presentation.as_deref() == Some("command")
        })
    }

    pub(super) fn complete_window_handoff(&self, request_id: &str, handle: u64, process_id: u32) -> bool {
        let Some(pending) = self
            .pending_handoff
            .borrow()
            .as_ref()
            .filter(|pending| pending.request_id == request_id)
            .cloned()
        else {
            // 后台命令（如面板已提前收起后的「文字识别+翻译」「OCR 表格/公式识别」跳板）
            // 经 host.redirect 打开目标窗口时无 pending_handoff；若当前无活跃原生表面，
            // 同样验证 Electron 进程身份并协助将目标窗口可靠置前聚焦。
            if self.pending_handoff.borrow().is_none()
                && self.state.borrow().active == Surface::Hidden
                && !self.state.borrow().is_pending()
            {
                return visual::show_target_and_hide_surface(handle, process_id, 0);
            }
            return false;
        };
        let source = if self.state.borrow().active == pending.source {
            match pending.source {
                Surface::Launcher => crate::window_by_title("WebTools Launcher"),
                Surface::Panel => crate::window_by_title("WebTools Super Panel"),
                Surface::Hidden => 0,
            }
        } else {
            0
        };
        if !visual::show_target_and_hide_surface(handle, process_id, source) {
            if pending.source == Surface::Launcher {
                self.launcher.set_plugin_loading(false);
            }
            match pending.source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(true);
                    self.launcher
                        .set_status("插件窗口交接失败，请重试。".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(true);
                        panel
                            .ui
                            .set_status_text("插件窗口交接失败，请重试。".into());
                    }
                }
                Surface::Hidden => {}
            }
            return false;
        }
        if self
            .pending_handoff
            .borrow()
            .as_ref()
            .is_some_and(|current| current.request_id == request_id)
        {
            self.pending_handoff.borrow_mut().take();
        }
        self.hide_surface(true);
        true
    }

    pub(super) fn toggle_launcher_or_temporary_window(&self) {
        if self.state.borrow().active == Surface::Launcher {
            self.hide();
            return;
        }
        if self.focus_request_pending.get() {
            let connected = self
                .runtime
                .borrow()
                .as_ref()
                .is_some_and(HostRuntime::is_connected);
            if connected {
                return;
            }
            self.focus_request_pending.set(false);
        }
        // The pipe roundtrip may change foreground. Capture the input control
        // while the user is still in the originating application.
        let origin = self.capture_external_target(visual::current_foreground());
        self.pending_launcher_origin.set(origin);
        let sent = self.runtime.borrow().as_ref().is_some_and(|runtime| {
            if !runtime.is_connected() {
                return false;
            }
            self.focus_request_pending.set(true);
            if runtime.toggle_current_temporary_window() {
                true
            } else {
                self.focus_request_pending.set(false);
                false
            }
        });
        if !sent {
            self.show_launcher_from_origin(None, self.pending_launcher_origin.take());
        }
    }
    pub(super) fn fallback_pending_focus_to_launcher(&self) {
        if !self.focus_request_pending.replace(false) {
            return;
        }
        let should_show = self.state.borrow().active == Surface::Hidden
            && !self.state.borrow().is_pending();
        if should_show {
            self.show_launcher_from_origin(None, self.pending_launcher_origin.take());
        }
    }

    pub(super) fn event(&self, event: AppEvent) {
        if self.quitting.get() && !matches!(event, AppEvent::Quit) {
            return;
        }
        match event {
            AppEvent::ShowLauncher => {
                self.show_launcher();
            }
            AppEvent::ToggleLauncher => self.toggle_launcher_or_temporary_window(),
            AppEvent::TogglePanel => self.capture_with_source(false),
            AppEvent::InvokePluginFeature { plugin_id, feature_id, auto_copy } => {
                let foreground = visual::current_foreground();
                self.capture_external_target(foreground);
                if auto_copy {
                    let events = self.events.clone();
                    self.workers.borrow_mut().push(std::thread::spawn(move || {
                        let current = || visual::current_foreground() == foreground;
                        let shell = if current() { crate::shell_context::capture_from(windows::Win32::Foundation::HWND(foreground as *mut _)) } else { None };
                        let (text, captured_image, files_ctx) = if shell.is_none() && current() {
                            match visual::capture_selection_payload_while(current) {
                                Some(visual::CapturedSelection::Text(text)) => (text, None, None),
                                Some(visual::CapturedSelection::Image(image)) => (String::new(), Some(image), None),
                                Some(visual::CapturedSelection::Files(paths)) => (
                                    String::new(),
                                    None,
                                    Some(ShellContext {
                                        kind: crate::shell_context::ShellKind::Files,
                                        folder_path: String::new(),
                                        folder_name: String::new(),
                                        items: paths,
                                    }),
                                ),
                                None => (String::new(), None, None),
                            }
                        } else {
                            (String::new(), None, None)
                        };
                        let selection = if current() {
                            crate::panel_model::selection_for(
                                &shell.or(files_ctx),
                                &text,
                                captured_image.as_ref(),
                            )
                        } else {
                            None
                        };
                        pump::activate(&events, AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection });
                    }));
                } else {
                    pump::activate(&self.events, AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection: None });
                }
            }
            AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection } => {
                let command = HostCommand::invoke_hotkey(plugin_id.clone(), feature_id.clone(), selection);
                if self.is_command_feature(&plugin_id, &feature_id) {
                    self.command(command);
                } else {
                    self.open_manager_target(command);
                }
            }
            AppEvent::MousePanel(version) => {
                if version == native_input::panel_version() {
                    self.capture_with_source(true);
                }
            }
            AppEvent::TrayPanel => {
                if self.panel_settings.borrow().enabled() {
                    self.capture_with_source(false);
                } else {
                    self.command(HostCommand::open_page("settings"));
                }
            }
            AppEvent::TraySettings => self.open_manager_page("settings"),
            AppEvent::WebsiteIconsReady { websites, references } => {
                self.apply_website_icons(websites, references);
            }
            AppEvent::AppIconReady { path, pixels } => self.apply_app_icon(path, pixels),
            AppEvent::AppCatalogReady => {
                let query = self.launcher.get_query();
                if !query.is_empty() && !self.launcher.get_file_search_mode() {
                    self.query_preserving_selection(&query);
                }
            }
            AppEvent::Dismiss => {
                if self.pending_handoff.borrow().is_some() {
                    self.hide_preserving_manager_session();
                } else {
                    self.hide();
                }
            }
            AppEvent::Escape => self.escape(),
            AppEvent::Quit => {
                self.quitting.set(true);
                self.hide();
                crate::file_search::shutdown();
                let _ = slint::quit_event_loop();
            }
            AppEvent::Captured {
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor,
            } => self.present(
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor,
            ),
            AppEvent::CaptureAborted(generation) => {
                let cancelled = self.state.borrow_mut().cancel(generation);
                if cancelled {
                    self.hide();
                }
            }
            AppEvent::PanelHover {
                index,
                board,
                active,
            } => {
                let needs_electron = active
                    && self
                        .panel
                        .borrow()
                        .as_ref()
                        .is_some_and(|panel| panel.should_allow_hover_prewarm(index, board));
                self.schedule_hover_prewarm(needs_electron);
            }
            AppEvent::PanelPrewarmNow { index, board } => {
                if self
                    .panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|panel| panel.should_allow_hover_prewarm(index, board))
                {
                    self.cancel_hover_prewarm();
                    self.prewarm_manager_if_needed();
                }
            }
            AppEvent::TogglePanelExplorerBoard => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.toggle_explorer_board(&self.rows.borrow());
                }
            }
            AppEvent::HoverPrewarmDue(generation) => {
                if self.hover_prewarm_generation.get() == generation
                    && self.state.borrow().active != Surface::Hidden
                {
                    self.prewarm_manager_if_needed();
                }
            }
            AppEvent::Action(i) => self.invoke_panel_action(i, false),
            AppEvent::Board(i) => self.invoke_panel_action(i, true),
            AppEvent::Page(delta) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.page(delta, &self.rows.borrow());
                }
            }
            AppEvent::BoardContextAction(index, action) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.board_context_action(index, action, &self.rows.borrow());
                }
            }
            AppEvent::BoardReorder(from, to) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.reorder_board(from, to, &self.rows.borrow());
                }
            }
            AppEvent::Add => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.add(&self.rows.borrow());
                }
            }
            AppEvent::Pin(i) => {
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.pin(i, &self.rows.borrow());
                }
            }
            AppEvent::CloseResult => {
                if let Some(p) = self.panel.borrow().as_ref() {
                    p.close_result();
                }
                self.cancel_panel_result();
            }
            AppEvent::CopyResult => {
                if let Some(panel) = self.panel.borrow().as_ref() {
                    let body = panel.ui.get_result_body();
                    if !body.is_empty() && crate::clipboard::set_text(body.as_str()) {
                        panel.ui.set_result_copied(true);
                    }
                }
            }
            AppEvent::CancelPreview => {
                self.cancel_panel_result();
                if let Some(panel) = self.panel.borrow().as_ref() {
                    panel.ui.set_result_cancel_visible(false);
                    panel.ui.set_result_error(false);
                    panel.ui.set_result_cancelled(true);
                    panel.ui.set_result_visible(true);
                }
            }
            AppEvent::RetryPreview => {
                let text = self.last_preview_text.borrow().clone();
                if !text.is_empty() {
                    self.start_translation_preview(&text);
                }
            }
            AppEvent::AIConsentDecision(approved) => {
                let confirmation = self
                    .panel
                    .borrow_mut()
                    .as_mut()
                    .and_then(PanelController::take_confirmation);
                if let Some(confirmation) = confirmation {
                    self.send_ai_consent_decision(confirmation, approved);
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_text(
                            if approved {
                                "正在执行…"
                            } else {
                                "已取消发送。"
                            }
                            .into(),
                        );
                    }
                }
            }
            AppEvent::SystemThemeChanged => {
                if self.settings.borrow()["theme"] == "system" {
                    self.apply_theme();
                }
            }
            AppEvent::FileSearchComplete { generation, result } => {
                if self.search_generation.load(Ordering::SeqCst) != generation
                    || self.state.borrow().active != Surface::Launcher
                {
                    return;
                }
                match result {
                    Ok(output) => {
                        let hit_count = output.hits.len();
                        *self.file_hits.borrow_mut() = output.hits;
                        *self.file_icon_pixels.borrow_mut() =
                            std::iter::repeat_with(|| None).take(hit_count).collect();
                        self.launcher
                            .set_file_engine_source(output.engine_source.into());
                        self.present_file_hits();
                    }
                    Err(error) => {
                        self.file_hits.borrow_mut().clear();
                        self.file_icon_pixels.borrow_mut().clear();
                        self.targets.borrow_mut().clear();
                        self.launcher.set_file_category_counts(ModelRc::new(VecModel::from(
                            vec![0; crate::file_search::FileCategory::ALL.len()],
                        )));
                        self.launcher
                            .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_file_retry_visible(true);
                        self.launcher.set_file_settings_visible(true);
                        self.launcher.set_file_engine_source("Everything · 启动失败".into());
                        self.launcher.set_status(error.into());
                    }
                }
            }
            AppEvent::FileSearchIconsComplete {
                generation,
                icon_pixels,
            } => {
                if self.search_generation.load(Ordering::SeqCst) != generation
                    || self.state.borrow().active != Surface::Launcher
                {
                    return;
                }
                let mut current = self.file_icon_pixels.borrow_mut();
                for (slot, icon) in current.iter_mut().zip(icon_pixels) {
                    *slot = icon;
                }
                drop(current);
                self.present_file_hits();
            }
            AppEvent::FileSearchStatus { generation, status } => {
                if self.search_generation.load(Ordering::SeqCst) == generation
                    && self.state.borrow().active == Surface::Launcher
                {
                    self.launcher.set_status(status.into());
                }
            }
        }
    }
    pub(super) fn pump(&self) {
        pump::exclusive(|| self.drain_events());
    }
    pub(super) fn drain_events(&self) {
        while let Ok(event) = self.receiver.try_recv() {
            self.event(event);
            if self.quitting.get() { return; }
        }
        if let Some(events) = self.host_events.borrow().as_ref() {
            while let Ok(event) = events.try_recv() {
                if let Some(notice) = manager_connection_notice(&event) {
                    self.launcher.set_connection_status(notice.into());
                }
                match event {
                    HostEvent::Settings {
                        phase,
                        change,
                        reply,
                    } => {
                        let _ = reply.send(self.update_native_settings(phase, &change));
                    }
                    HostEvent::PanelSettings { operation, reply } => {
                        let _ = reply.send(self.update_panel_settings(operation));
                    }
                    HostEvent::SurfaceRequest { request, reply } => {
                        match request {
                            webtools_ipc::session::SurfaceRequest::ShowEmptyLauncher => {
                                self.show_launcher_with_ack(Some(reply));
                            }
                            webtools_ipc::session::SurfaceRequest::FocusLauncher => {
                                let _ = reply.send(self.refocus_launcher_after_handoff());
                            }
                            webtools_ipc::session::SurfaceRequest::PasteText { text } => {
                                let target = self.external.get();
                                // Keep Slint's message loop running while Windows
                                // transfers activation and keyboard focus.
                                self.workers.borrow_mut().push(std::thread::spawn(move || {
                                    let _ = reply.send(target.paste_text(&text));
                                }));
                            }
                            webtools_ipc::session::SurfaceRequest::PasteClipboard => {
                                let target = self.external.get();
                                self.workers.borrow_mut().push(std::thread::spawn(move || {
                                    let _ = reply.send(target.paste_current_clipboard());
                                }));
                            }
                            webtools_ipc::session::SurfaceRequest::PasteUnified {
                                payload,
                                fire_and_forget,
                            } => {
                                let target = self.external.get();
                                if fire_and_forget {
                                    let valid = target.is_valid();
                                    let _ = reply.send(valid);
                                    if valid {
                                        self.workers.borrow_mut().push(std::thread::spawn(move || {
                                            let pasted = match payload {
                                                webtools_ipc::session::PastePayload::Text(text) => {
                                                    target.paste_text(&text)
                                                }
                                                webtools_ipc::session::PastePayload::Files(paths) => {
                                                    target.paste_files(&paths)
                                                }
                                                webtools_ipc::session::PastePayload::Clipboard => {
                                                    target.paste_current_clipboard()
                                                }
                                            };
                                            if !pasted {
                                                eprintln!(
                                                    "[paste] warning: fire-and-forget paste failed for target hwnd={}",
                                                    target.window
                                                );
                                            }
                                        }));
                                    }
                                } else {
                                    self.workers.borrow_mut().push(std::thread::spawn(move || {
                                        let pasted = match payload {
                                            webtools_ipc::session::PastePayload::Text(text) => {
                                                target.paste_text(&text)
                                            }
                                            webtools_ipc::session::PastePayload::Files(paths) => {
                                                target.paste_files(&paths)
                                            }
                                            webtools_ipc::session::PastePayload::Clipboard => {
                                                target.paste_current_clipboard()
                                            }
                                        };
                                        let _ = reply.send(pasted);
                                    }));
                                }
                            }
                            webtools_ipc::session::SurfaceRequest::WindowPresented {
                                request_id,
                                window_handle,
                                process_id,
                            } => {
                                let result = self.complete_window_handoff(&request_id, window_handle, process_id);
                                let _ = reply.send(result);
                            }
                        }
                    }
                    HostEvent::TemporaryWindowToggleHandled(handled) => {
                        self.focus_request_pending.set(false);
                        let origin = self.pending_launcher_origin.take();
                        let show_launcher = !handled
                            && self.state.borrow().active == Surface::Hidden
                            && !self.state.borrow().is_pending();
                        if show_launcher {
                            self.show_launcher_from_origin(None, origin);
                        }
                    }
                    HostEvent::Features(rows) => {
                        *self.rows.borrow_mut() = rows;
                        if let Some(panel) = self.panel.borrow_mut().as_mut() {
                            panel.refresh(&self.rows.borrow());
                        }
                        self.refresh_shortcuts();
                        let query = self.launcher.get_query().to_string();
                        if !query.is_empty() && !self.launcher.get_file_search_mode() {
                            self.query_preserving_selection(&query);
                        }
                    }
                    HostEvent::FeatureLaunched { plugin, feature } => {
                        let rows = self.rows.borrow();
                        if let Some(row) = rows.iter().find(|row| {
                            row.plugin_id == plugin && row.feature_id == feature
                        }) {
                            self.record_recent(row.recent_key());
                        } else if plugin == "webtools.translation" && feature == "translate-text" {
                            self.record_recent("webtools.translation/translate-text/翻译".into());
                        }
                    }
                    HostEvent::Websites(websites) => {
                        self.settings.borrow_mut()["websites"] = websites;
                        self.refresh_shortcuts();
                        let query = self.launcher.get_query().to_string();
                        if !query.is_empty() && !self.launcher.get_file_search_mode() {
                            self.query_preserving_selection(&query);
                        }
                    }
                    HostEvent::Result {
                        request_id,
                        plugin,
                        feature,
                        text,
                    } => {
                        let mut binding = self.panel_result.borrow_mut();
                        if let Some(current) = binding.as_mut().filter(|current| {
                            current.request_id == request_id
                                && current.plugin == plugin
                                && current.feature == feature
                        }) {
                            current.cancellable = false;
                            if let Some(panel) = self.panel.borrow_mut().as_mut() {
                                panel.clear_confirmation();
                                panel.ui.set_result_error(false);
                                panel.ui.set_result_cancelled(false);
                                panel.ui.set_result_copied(false);
                                panel.ui.set_result_source(
                                    if plugin == "webtools.translation"
                                        && feature == "translate-text"
                                    {
                                        "自动翻译 · 预览结果".into()
                                    } else {
                                        format!("{plugin} · {feature}").into()
                                    },
                                );
                                panel.ui.set_result_body(text.into());
                                panel.ui.set_result_cancel_visible(false);
                                panel.ui.set_result_visible(true);
                            }
                        }
                    }
                    HostEvent::AIConfirmation(confirmation) => {
                        let current = self.panel_result.borrow().as_ref().is_some_and(|binding| {
                            binding.request_id == confirmation.request_id
                                && binding.plugin == confirmation.plugin_id
                                && binding.feature == confirmation.feature_id
                        });
                        if current {
                            if let Some(panel) = self.panel.borrow_mut().as_mut() {
                                panel.show_confirmation(confirmation);
                            }
                        } else {
                            self.send_ai_consent_decision(confirmation, false);
                        }
                    }
                    HostEvent::SessionEnded(id) => {
                        if self.active_session.borrow().as_deref() == Some(id.as_str()) {
                            self.active_session.borrow_mut().take();
                        }
                        let abandoned = self
                            .pending_handoff
                            .borrow()
                            .as_ref()
                            .filter(|pending| pending.session_id == id)
                            .cloned();
                        if let Some(pending) = abandoned {
                            self.pending_handoff.borrow_mut().take();
                            if pending.source == Surface::Launcher {
                                self.launcher.set_plugin_loading(false);
                            }
                            if self.state.borrow().active == pending.source {
                                match pending.source {
                                    Surface::Launcher => {
                                        self.launcher.set_status_is_error(true);
                                        self.launcher.set_status("窗口未能打开，请重试。".into());
                                    }
                                    Surface::Panel => {
                                        if let Some(panel) = self.panel.borrow().as_ref() {
                                            panel.ui.set_status_is_error(true);
                                            panel
                                                .ui
                                                .set_status_text("窗口未能打开，请重试。".into());
                                        }
                                    }
                                    Surface::Hidden => {}
                                }
                            }
                        }
                    }
                    HostEvent::PreviewFinished {
                        request_id,
                        status,
                        reason,
                    } => {
                        if matches!(status.as_str(), "failed" | "rejected" | "cancelled") {
                            let mut binding = self.panel_result.borrow_mut();
                            if let Some(current) = binding
                                .as_mut()
                                .filter(|current| current.request_id == request_id)
                            {
                                current.cancellable = false;
                                if let Some(panel) = self.panel.borrow().as_ref() {
                                    panel.ui.set_result_cancel_visible(false);
                                    if status == "cancelled" {
                                        panel.ui.set_result_error(false);
                                        panel.ui.set_result_cancelled(true);
                                    } else {
                                        panel.ui.set_result_cancelled(false);
                                        panel.ui.set_result_error(true);
                                        panel.ui.set_result_body(format!("翻译预览未完成（{reason}），可打开翻译页面查看服务状态。").into());
                                    }
                                }
                            }
                        }
                    }
                    HostEvent::Reconnecting { attempt } => {
                        eprintln!("app: Manager reconnect attempt={attempt}");
                        self.fallback_pending_focus_to_launcher();
                    }
                    HostEvent::Connected => {
                        eprintln!("app: Manager connection established");
                    }
                    HostEvent::Disconnected(reason) => {
                        eprintln!("app: Manager disconnected {reason}");
                        self.fallback_pending_focus_to_launcher();
                        if matches!(
                            reason.as_str(),
                            "manager did not start" | "reconnect attempts exhausted"
                        ) {
                            self.end_manager_session();
                            if let Some(pending) = self.pending_handoff.borrow_mut().take() {
                                if pending.source == Surface::Launcher {
                                    self.launcher.set_plugin_loading(false);
                                }
                                if self.state.borrow().active == pending.source {
                                    match pending.source {
                                        Surface::Launcher => {
                                            self.launcher.set_status_is_error(true);
                                            self.launcher
                                                .set_status("窗口未能打开，请重试。".into());
                                        }
                                        Surface::Panel => {
                                            if let Some(panel) = self.panel.borrow().as_ref() {
                                                panel.ui.set_status_is_error(true);
                                                panel.ui.set_status_text(
                                                    "窗口未能打开，请重试。".into(),
                                                );
                                            }
                                        }
                                        Surface::Hidden => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    pub(super) fn maintain_surfaces(&self) {
        let panel_closed = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| !panel.ui.window().is_visible());
        if panel_closed {
            self.hide();
        }
        let mut workers = self.workers.borrow_mut();
        let mut index = 0;
        while index < workers.len() {
            if workers[index].is_finished() {
                let _ = workers.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
    }
}
