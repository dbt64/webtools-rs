mod capture;
mod ranking;
mod results;
mod windowing;

use super::*;

pub use capture::{
    capture_selection, capture_selection_payload_while,
    clear_last_active_window, focus_window_for_capture, is_capturable_point_window,
    is_desktop_window_class, last_active_window_json, record_last_active_window,
    window_info, work_window_at, CapturedSelection, WorkWindowInfo,
};
pub(crate) use ranking::website_recent_key;
use ranking::{builtin_commands, local_rank_with_recency};
#[cfg(test)]
pub(crate) use results::build;
pub(crate) use results::{
    build_for_clipboard, build_with_memory, highlight_parts, resolve_web_engine,
};
pub use windowing::{
    allow_foreground_process, arm_surface_window_show_hook, cancel_surface_window_show_hook,
    cursor_position, disable_window_transitions, focus_launcher_window,
    invalidate_launcher_window, invalidate_window, native_backend, panel_noactivate,
    panel_place, place_launcher_now, prepare_panel, prepare_panel_window_before_show,
    restore_foreground, show_target_and_hide_surface, current_foreground,
};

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
