//! The existing Slint surface bound to a single captured context.
use crate::panel_settings::PanelSettingsController;
use crate::{
    app::AppEvent, panel_model, pins, shell_context::ShellContext, PanelAction, SuperPanel,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::mpsc::Sender;
use std::{cell::RefCell, rc::Rc};
use webtools_ipc::projection::{FeatureRow, Selection};

pub struct PanelController {
    pub ui: SuperPanel,
    pub text: String,
    context: Option<ShellContext>,
    captured_image: Option<crate::clipboard::CapturedImage>,
    window_info: Option<crate::visual::WorkWindowInfo>,
    page: usize,
    pins: Vec<pins::Pin>,
    settings: Rc<RefCell<PanelSettingsController>>,
    actions: Vec<(String, String)>,
    board: Vec<(String, String)>,
    choices: Vec<FeatureRow>,
    confirmation: Option<webtools_ipc::quick_result::AIConfirmation>,
    search_engine_name: String,
    explorer_collapsed_to_board: bool,
}
impl PanelController {
    pub fn new(
        text: String,
        context: Option<ShellContext>,
        window_info: Option<crate::visual::WorkWindowInfo>,
        rows: &[FeatureRow],
        events: Sender<AppEvent>,
        settings: Rc<RefCell<PanelSettingsController>>,
    ) -> Result<Self, slint::PlatformError> {
        let ui = SuperPanel::new()?;
        let pins = settings.borrow().pins();
        let mut panel = Self {
            ui,
            text: String::new(),
            context: None,
            captured_image: None,
            window_info: None,
            page: 0,
            pins,
            settings,
            actions: Vec::new(),
            board: Vec::new(),
            choices: Vec::new(),
            confirmation: None,
            search_engine_name: "Google".to_string(),
            explorer_collapsed_to_board: false,
        };
        let tx = events.clone();
        panel.ui.on_open_search(move || {
            crate::app::pump::activate(&tx, AppEvent::ShowLauncher);
        });
        let tx = events.clone();
        panel.ui.on_action_chosen(move |i| {
            crate::app::pump::activate(&tx, AppEvent::Action(i));
        });
        let tx = events.clone();
        panel.ui.on_board_chosen(move |i| {
            crate::app::pump::activate(&tx, AppEvent::Board(i));
        });
        let tx = events.clone();
        panel.ui.on_action_hovered(move |index, active| {
            let _ = tx.send(AppEvent::PanelHover { index, board: false, active });
        });
        let tx = events.clone();
        panel.ui.on_action_pressed(move |index| {
            let _ = tx.send(AppEvent::PanelPrewarmNow { index, board: false });
        });
        let tx = events.clone();
        panel.ui.on_board_hovered(move |index, active| {
            let _ = tx.send(AppEvent::PanelHover { index, board: true, active });
        });
        let tx = events.clone();
        panel.ui.on_toggle_explorer_board(move || {
            let _ = tx.send(AppEvent::TogglePanelExplorerBoard);
        });
        let tx = events.clone();
        panel.ui.on_board_page(move |i| {
            let _ = tx.send(AppEvent::Page(i));
        });
        let tx = events.clone();
        panel.ui.on_board_context_action(move |i, action| {
            let _ = tx.send(AppEvent::BoardContextAction(i, action));
        });
        let tx = events.clone();
        panel.ui.on_board_reorder(move |from, to| {
            let _ = tx.send(AppEvent::BoardReorder(from, to));
        });
        let tx = events.clone();
        panel.ui.on_board_add(move || {
            let _ = tx.send(AppEvent::Add);
        });
        let tx = events.clone();
        panel.ui.on_chooser_chosen(move |i| {
            let _ = tx.send(AppEvent::Pin(i));
        });
        let tx = events.clone();
        panel.ui.on_close_result(move || {
            let _ = tx.send(AppEvent::CloseResult);
        });
        let tx = events.clone();
        panel.ui.on_copy_result(move || {
            let _ = tx.send(AppEvent::CopyResult);
        });
        let tx = events.clone();
        panel.ui.on_cancel_preview(move || {
            let _ = tx.send(AppEvent::CancelPreview);
        });
        let tx = events.clone();
        panel.ui.on_retry_preview(move || {
            let _ = tx.send(AppEvent::RetryPreview);
        });
        let tx = events.clone();
        panel.ui.on_consent_approved(move || {
            let _ = tx.send(AppEvent::AIConsentDecision(true));
        });
        let tx = events.clone();
        panel.ui.on_consent_cancelled(move || {
            let _ = tx.send(AppEvent::AIConsentDecision(false));
        });
        panel.set_context(text, context, None, window_info, rows);
        Ok(panel)
    }
    #[allow(dead_code)]
    pub fn set_capturing(&mut self) {
        self.ui.set_mode("capturing".into());
        self.ui.set_context_kind("none".into());
        self.ui.set_context_image(slint::Image::default());
        self.ui.set_context_has_image(false);
        self.ui.set_notice("".into());
        self.ui.set_notice_is_error(false);
        self.ui.set_status_text("".into());
        self.ui.set_status_is_error(false);
    }
    pub fn set_context(
        &mut self,
        text: String,
        context: Option<ShellContext>,
        captured_image: Option<crate::clipboard::CapturedImage>,
        window_info: Option<crate::visual::WorkWindowInfo>,
        rows: &[FeatureRow],
    ) {
        self.text = text;
        self.context = context;
        self.captured_image = captured_image;
        self.window_info = window_info;
        self.confirmation = None;
        self.explorer_collapsed_to_board = false;
        self.page = 0;
        self.actions.clear();
        self.board.clear();
        self.choices.clear();
        self.ui.set_mode("context".into());
        self.ui.set_context_kind("none".into());
        self.ui.set_context_title("已选文本".into());
        self.ui.set_context_text("".into());
        self.ui.set_context_image(slint::Image::default());
        self.ui.set_context_has_image(false);
        self.ui.set_context_meta("".into());
        self.ui.set_context_kind_badge("".into());
        self.ui.set_context_is_url(false);
        self.ui.set_context_name("".into());
        self.ui.set_context_path("".into());
        self.ui.set_context_items(ModelRc::new(VecModel::from(
            Vec::<slint::SharedString>::new(),
        )));
        self.ui
            .set_context_item_is_dir(ModelRc::new(VecModel::from(Vec::<bool>::new())));
        self.ui.set_context_overflow("".into());
        self.ui.set_notice("".into());
        self.ui.set_notice_is_error(false);
        self.ui.set_status_text("".into());
        self.ui.set_status_is_error(false);
        self.ui.set_result_visible(false);
        self.ui.set_result_source("".into());
        self.ui.set_result_body("".into());
        self.ui.set_result_cancel_visible(false);
        self.ui.set_result_cancelled(false);
        self.ui.set_result_error(false);
        self.ui.set_result_copied(false);
        self.ui.set_consent_visible(false);
        self.ui.set_consent_source("".into());
        self.ui.set_consent_preview("".into());
        self.ui.set_chooser_visible(false);
        self.ui
            .set_chooser_items(ModelRc::new(VecModel::from(Vec::<PanelAction>::new())));
        self.ui.set_selected_action(-1);
        self.ui.set_selected_board(-1);
        if let Some(context) = self.context.as_ref() {
            use crate::shell_context::ShellKind;
            if matches!(
                context.kind,
                ShellKind::DesktopEmpty | ShellKind::TooManyItems
            ) {
                self.ui.set_mode("board".into());
                self.ui.set_context_kind("none".into());
                if context.kind == ShellKind::TooManyItems {
                    self.ui
                        .set_notice("选择数量超过 64 项，未显示上下文操作。".into());
                }
                self.ui.set_add_shortcut_visible(true);
            } else {
                // 资源管理器空白处使用同一九宫格框架，将目录操作作为半透明覆盖抽屉叠加在上方。
                if context.kind == crate::shell_context::ShellKind::Explorer {
                    self.ui.set_mode("board".into());
                }
                self.ui.set_context_kind(
                    match context.kind {
                        ShellKind::Folder => "folder",
                        ShellKind::Files => "files",
                        ShellKind::Explorer => "explorer",
                        ShellKind::DesktopEmpty | ShellKind::TooManyItems => "none",
                    }
                    .into(),
                );
                let names: Vec<slint::SharedString> = context
                    .items
                    .iter()
                    .map(|s| s.rsplit(['\\', '/']).next().unwrap_or(s).into())
                    .collect();
                let is_dirs: Vec<bool> = context
                    .items
                    .iter()
                    .take(3)
                    .map(|s| std::path::Path::new(s).is_dir())
                    .collect();
                self.ui
                    .set_context_items(ModelRc::new(VecModel::from(names)));
                self.ui
                    .set_context_item_is_dir(ModelRc::new(VecModel::from(is_dirs)));
                self.ui
                    .set_context_meta(format!("选中 {} 项", context.items.len()).into());
                self.ui
                    .set_context_name(context.folder_name.as_str().into());
                self.ui
                    .set_context_path(context.folder_path.as_str().into());
            }
        } else if let Some(image) = self.captured_image.as_ref() {
            let source_name = self
                .window_info
                .as_ref()
                .map(|info| info.process_name.as_str())
                .filter(|name| !name.is_empty());
            self.ui.set_context_kind("image".into());
            self.ui.set_context_title(
                source_name
                    .map(|name| format!("捕获图像 · {name}"))
                    .unwrap_or_else(|| "捕获图像".to_owned())
                    .into(),
            );
            self.ui.set_context_meta(
                if image.width > 0 && image.height > 0 {
                    format!("{} × {} · PNG", image.width, image.height)
                } else {
                    "PNG 图像".to_owned()
                }
                .into(),
            );
            self.ui
                .set_context_kind_badge(source_name.unwrap_or("剪贴板图像").into());
            if !image.preview_rgba.is_empty() && image.preview_width > 0 && image.preview_height > 0 {
                let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &image.preview_rgba,
                    image.preview_width,
                    image.preview_height,
                );
                self.ui.set_context_image(slint::Image::from_rgba8(buffer));
                self.ui.set_context_has_image(true);
            }
        } else if self.text.is_empty() {
            self.ui.set_mode("board".into());
            self.ui.set_add_shortcut_visible(true);
        } else {
            let is_url = webtools_ipc::projection::is_http_url(&self.text);
            let char_count = self.text.chars().count();
            self.ui.set_context_kind("text".into());
            self.ui.set_context_is_url(is_url);
            self.ui.set_context_title(
                if is_url { "已选链接 · URL" } else { "已选文本" }.into(),
            );
            self.ui.set_context_text(self.text.as_str().into());
            self.ui.set_context_meta(
                if char_count > 3000 {
                    format!("已捕获 {char_count} 字符 · 超出已省略")
                } else {
                    format!("已捕获 {char_count} 字符")
                }
                .into(),
            );
            self.ui.set_context_kind_badge(
                if is_url {
                    "HTTP(S) URL"
                } else if crate::app::is_translation_preview_candidate(&self.text) {
                    "英文选区"
                } else {
                    "纯文本"
                }
                .into(),
            );
        }
        self.ui
            .set_add_shortcut_visible(self.ui.get_mode() == "board");
        let explorer = self.has_explorer_context();
        self.ui.set_explorer_toggle_visible(explorer);
        self.ui.set_explorer_expanded(explorer);
        self.refresh(rows);
    }
    /// 当前是否处于资源管理器空白目录上下文。
    pub fn has_explorer_context(&self) -> bool {
        self.context
            .as_ref()
            .is_some_and(|context| context.kind == crate::shell_context::ShellKind::Explorer)
    }
    /// 在同一面板框架内折叠/展开资源管理器目录覆盖抽屉（底层九宫格保持不变）。
    pub fn toggle_explorer_board(&mut self, _rows: &[FeatureRow]) -> bool {
        if !self.has_explorer_context() {
            return false;
        }
        self.explorer_collapsed_to_board = !self.explorer_collapsed_to_board;
        self.ui
            .set_explorer_expanded(!self.explorer_collapsed_to_board);
        self.ui.set_explorer_toggle_visible(true);
        true
    }
    pub fn set_search_engine_name(&mut self, name: String) {
        if !name.is_empty() {
            self.search_engine_name = name;
        }
    }
    pub fn refresh(&mut self, rows: &[FeatureRow]) {
        self.pins = self.settings.borrow().pins();
        let normalize_token = |raw: &str| -> slint::SharedString {
            match raw {
                "document" => "file".into(),
                "" => "plugin".into(),
                other => other.into(),
            }
        };
        let feature_image = |row: &FeatureRow| -> (slint::Image, bool) {
            row.icon_data_url
                .as_deref()
                .and_then(crate::icons::from_data_url)
                .map_or((slint::Image::default(), false), |img| (img, true))
        };
        if self.ui.get_mode() == "capturing" {
            return;
        }
        let is_board = self.ui.get_mode() == "board";
        let has_explorer = self.has_explorer_context();
        let proc_name = self.window_info.as_ref().map(|w| w.process_name.as_str());
        let class_name = self.window_info.as_ref().map(|w| w.class_name.as_str());
        if is_board {
            // 九宫格快捷板同样遵守声明式 windowFilter，限定特定应用的功能仅在目标窗口显示
            let available = panel_model::board_rows_for_window(rows, &self.pins, proc_name, class_name);
            let pages = (available.len().div_ceil(9)).max(1);
            self.page = self.page.min(pages - 1);
            let page = available
                .into_iter()
                .skip(self.page * 9)
                .take(9)
                .collect::<Vec<_>>();
            self.board = page
                .iter()
                .map(|r| (r.plugin_id.clone(), r.feature_id.clone()))
                .collect();
            let mut tokens = Vec::with_capacity(page.len());
            let mut images = Vec::with_capacity(page.len());
            let mut has_images = Vec::with_capacity(page.len());
            let mut items = Vec::with_capacity(page.len());
            for r in &page {
                let (img, has_img) = feature_image(r);
                tokens.push(normalize_token(&r.icon_token));
                images.push(img);
                has_images.push(has_img);
                items.push(PanelAction {
                    title: r.title.as_str().into(),
                    hint: "".into(),
                });
            }
            crate::apply_board_rich(
                &self.ui,
                items,
                tokens,
                images,
                has_images,
                self.page,
                pages,
            );
            self.ui.set_previous_page_enabled(self.page > 0);
            self.ui.set_next_page_enabled(self.page + 1 < pages);
            if !has_explorer {
                self.actions.clear();
                crate::apply_actions(&self.ui, Vec::new());
                return;
            }
        } else {
            self.board.clear();
            crate::apply_board(&self.ui, Vec::new(), 0, 1);
        }
        {
            let selection =
                panel_model::selection_for(&self.context, &self.text, self.captured_image.as_ref());
            let visible: Vec<_> = panel_model::visible(rows, selection.as_ref())
                .into_iter()
                .filter(|row| webtools_ipc::projection::matches_window_filter(row, proc_name, class_name))
                .collect();
            let mut ordered = Vec::new();
            let mut seen = Vec::<(String, String)>::new();
            for row in panel_model::pinned_rows(rows, &self.pins) {
                if visible.iter().any(|candidate| {
                    candidate.plugin_id == row.plugin_id && candidate.feature_id == row.feature_id
                }) {
                    seen.push((row.plugin_id.clone(), row.feature_id.clone()));
                    ordered.push(row);
                }
            }
            ordered.extend(visible.into_iter().filter(|row| {
                !seen
                    .iter()
                    .any(|(plugin, feature)| plugin == &row.plugin_id && feature == &row.feature_id)
            }));

            self.actions.clear();
            let mut rendered = Vec::new();
            let mut tokens = Vec::new();
            let mut images = Vec::new();
            let mut has_images = Vec::new();
            if self.context.is_none()
                && self.captured_image.is_none()
                && !self.text.trim().is_empty()
                && self.text.chars().count() <= 3000
            {
                self.actions
                    .push(("webtools.host".into(), "search-selected-text".into()));
                rendered.push(PanelAction {
                    title: "搜索选中文字".into(),
                    hint: self.search_engine_name.as_str().into(),
                });
                tokens.push("search".into());
                images.push(slint::Image::default());
                has_images.push(false);
                if webtools_ipc::projection::is_http_url(&self.text) {
                    self.actions
                        .push(("webtools.host".into(), "open-selected-link".into()));
                    rendered.push(PanelAction {
                        title: "打开选中链接 ↗".into(),
                        hint: "默认浏览器".into(),
                    });
                    tokens.push("link".into());
                    images.push(slint::Image::default());
                    has_images.push(false);
                }
            }
            for row in ordered {
                let (img, has_img) = feature_image(row);
                self.actions
                    .push((row.plugin_id.clone(), row.feature_id.clone()));
                rendered.push(PanelAction {
                    title: row.title.as_str().into(),
                    hint: row.plugin_name.as_str().into(),
                });
                tokens.push(normalize_token(&row.icon_token));
                images.push(img);
                has_images.push(has_img);
            }
            // 捕获图像上下文补充纯 Rust 原生图像动作（不唤醒 Electron）。
            if self.captured_image.is_some() {
                for (feature_id, title, hint, token) in [
                    ("open-captured-image", "查看原图", "默认看图器", "image"),
                    ("save-captured-image", "保存图像到桌面", "PNG 文件", "file"),
                    ("reveal-captured-image", "在文件夹中显示", "资源管理器", "folder"),
                ] {
                    self.actions
                        .push(("webtools.host".into(), feature_id.into()));
                    rendered.push(PanelAction {
                        title: title.into(),
                        hint: hint.into(),
                    });
                    tokens.push(token.into());
                    images.push(slint::Image::default());
                    has_images.push(false);
                }
            }
            // 资源管理器空白处补充纯 Rust 原生终端动作（不触发 Electron）。
            if self.has_explorer_context()
                && self
                    .context
                    .as_ref()
                    .is_some_and(|context| !context.folder_path.trim().is_empty())
            {
                for (feature_id, title, hint) in [
                    ("open-explorer-terminal", "终端中打开", "Windows Terminal"),
                    ("open-explorer-cmd", "CMD 中打开", "命令提示符"),
                    ("open-explorer-powershell", "PowerShell 中打开", "PowerShell"),
                ] {
                    self.actions
                        .push(("webtools.host".into(), feature_id.into()));
                    rendered.push(PanelAction {
                        title: title.into(),
                        hint: hint.into(),
                    });
                    tokens.push("terminal".into());
                    images.push(slint::Image::default());
                    has_images.push(false);
                }
            }
            crate::apply_actions_rich(&self.ui, rendered, tokens, images, has_images);
        }
    }
    pub fn action(&self, index: i32, board: bool) -> Option<(String, String, Option<Selection>)> {
        let (plugin, feature) = if board {
            self.board.get(index as usize)
        } else {
            self.actions.get(index as usize)
        }?
        .clone();
        Some((
            plugin,
            feature,
            if board {
                None
            } else {
                panel_model::selection_for(&self.context, &self.text, self.captured_image.as_ref())
            },
        ))
    }
    /// 判断指定面板动作是否需要 Electron 宿主执行（纯本地宿主动作返回 false）。
    pub fn action_needs_electron(&self, index: i32, board: bool) -> bool {
        self.action(index, board)
            .is_some_and(|(plugin, _, _)| plugin != "webtools.host")
    }
    /// 结合当前面板形态判断是否允许对该动作进行悬停预热。
    pub fn should_allow_hover_prewarm(&self, index: i32, board: bool) -> bool {
        if self.ui.get_mode() == "capturing" || self.ui.get_chooser_visible() {
            return false;
        }
        if self.has_explorer_context() {
            let expanded = self.ui.get_explorer_expanded();
            if expanded && board {
                return false;
            }
            if !expanded && !board {
                return false;
            }
        }
        self.action_needs_electron(index, board)
    }
    pub fn page(&mut self, delta: i32, rows: &[FeatureRow]) {
        self.page = (self.page as i32 + delta).max(0) as usize;
        self.refresh(rows);
    }
    pub fn add(&mut self, rows: &[FeatureRow]) {
        self.choices = panel_model::chooser_rows(rows, &self.pins)
            .into_iter()
            .cloned()
            .collect();
        self.ui.set_chooser_items(ModelRc::new(VecModel::from(
            self.choices
                .iter()
                .map(|r| PanelAction {
                    title: r.title.as_str().into(),
                    hint: r.plugin_name.as_str().into(),
                })
                .collect::<Vec<_>>(),
        )));
        self.ui.set_chooser_visible(true);
    }
    pub fn pin(&mut self, index: i32, rows: &[FeatureRow]) {
        let Some(row) = self.choices.get(index as usize) else {
            return;
        };
        if self.pins.len() >= 100 {
            return;
        }
        let mut pins = self.pins.clone();
        pins.push((
            row.plugin_id.clone(),
            row.feature_id.clone(),
            row.title.clone(),
        ));
        let saved = self.settings.borrow_mut().save_pins(&pins);
        if saved {
            self.pins = pins;
            self.ui.set_notice("".into());
            self.ui.set_notice_is_error(false);
            self.refresh(rows);
        } else {
            self.ui
                .set_notice("固定功能保存失败，原设置保持不变。".into());
            self.ui.set_notice_is_error(true);
        }
    }
    pub fn board_context_action(&mut self, index: i32, action: i32, rows: &[FeatureRow]) {
        let Some((plugin, feature)) = self.board.get(index as usize).cloned() else {
            return;
        };
        let Some(position) = self
            .pins
            .iter()
            .position(|pin| pin.0 == plugin && pin.1 == feature)
        else {
            return;
        };
        let mut pins = self.pins.clone();
        match action {
            0 => {
                pins.remove(position);
            }
            1 | 2 => {
                let next = if action == 1 {
                    position.checked_sub(1)
                } else {
                    Some(position + 1)
                };
                let Some(next) = next.filter(|next| *next < pins.len()) else {
                    return;
                };
                pins.swap(position, next);
            }
            _ => return,
        }
        self.save_pins(pins, rows);
    }
    pub fn reorder_board(&mut self, from: i32, to: i32, rows: &[FeatureRow]) {
        let (Some(source), Some(target)) =
            (self.board.get(from as usize), self.board.get(to as usize))
        else {
            return;
        };
        if from == to {
            return;
        }
        let source = source.clone();
        let target = target.clone();
        let (Some(source_index), Some(target_index)) = (
            self.pins
                .iter()
                .position(|pin| pin.0 == source.0 && pin.1 == source.1),
            self.pins
                .iter()
                .position(|pin| pin.0 == target.0 && pin.1 == target.1),
        ) else {
            return;
        };
        let mut pins = self.pins.clone();
        let item = pins.remove(source_index);
        pins.insert(target_index, item);
        self.save_pins(pins, rows);
    }
    fn save_pins(&mut self, pins: Vec<pins::Pin>, rows: &[FeatureRow]) {
        if self.settings.borrow_mut().save_pins(&pins) {
            self.pins = pins;
            self.ui.set_notice("".into());
            self.ui.set_notice_is_error(false);
            self.refresh(rows);
        } else {
            self.ui
                .set_notice("固定功能保存失败，原设置保持不变。".into());
            self.ui.set_notice_is_error(true);
        }
    }
    pub fn close_result(&self) {
        self.ui.set_result_visible(false);
        self.ui.set_result_cancel_visible(false);
        self.ui.set_result_cancelled(false);
        self.ui.set_result_error(false);
        self.ui.set_result_copied(false);
        self.ui.set_result_source("".into());
        self.ui.set_result_body("".into());
    }
    pub fn show_confirmation(&mut self, confirmation: webtools_ipc::quick_result::AIConfirmation) {
        self.ui.set_consent_source(
            format!(
                "{} · {}",
                confirmation.plugin_name, confirmation.provider_name
            )
            .into(),
        );
        self.ui
            .set_consent_preview(confirmation.preview.as_str().into());
        self.ui.set_consent_visible(true);
        self.confirmation = Some(confirmation);
    }
    pub fn take_confirmation(&mut self) -> Option<webtools_ipc::quick_result::AIConfirmation> {
        self.ui.set_consent_visible(false);
        self.ui.set_consent_source("".into());
        self.ui.set_consent_preview("".into());
        self.confirmation.take()
    }
    pub fn clear_confirmation(&mut self) {
        self.confirmation = None;
        self.ui.set_consent_visible(false);
        self.ui.set_consent_source("".into());
        self.ui.set_consent_preview("".into());
    }
}
impl Drop for PanelController {
    fn drop(&mut self) {
        let _ = self.ui.hide();
    }
}
