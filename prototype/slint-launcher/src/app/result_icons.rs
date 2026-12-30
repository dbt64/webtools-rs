//! Background icon requests and updates to the launcher's current rows.
use super::*;

/// At most one Shell lookup at a time. Keystrokes replace the remaining
/// work, so a slow icon cannot accumulate a backlog of obsolete searches.
#[derive(Default)]
pub(super) struct AppIconJobs {
    pending: Arc<std::sync::Mutex<Option<Vec<String>>>>,
}

impl AppIconJobs {
    pub(super) fn update(&self, targets: &[visual::Target], events: &Sender<AppEvent>) {
        let mut paths = Vec::new();
        for target in targets.iter().rev() {
            if let visual::Target::Application(index, pos) = target {
                if let Some(path) = crate::icons::uncached_entry(&index.apps[*pos].launch) {
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
            }
        }
        let mut pending = self.pending.lock().unwrap();
        if pending.is_some() {
            *pending = Some(paths);
            return;
        }
        if paths.is_empty() {
            return;
        }
        *pending = Some(paths);
        let jobs = self.pending.clone();
        let events = events.clone();
        let result = std::thread::Builder::new()
            .name("launcher-icons".into())
            .spawn(move || {
                let _apartment = crate::shell::ShellApartment::enter();
                loop {
                    let path = {
                        let mut pending = jobs.lock().unwrap();
                        let Some(path) = pending.as_mut().and_then(Vec::pop) else {
                            *pending = None;
                            break;
                        };
                        path
                    };
                    let pixels = crate::icons::file_path_pixels(&path);
                    pump::activate(&events, AppEvent::AppIconReady { path, pixels });
                }
            });
        if result.is_err() {
            *pending = None;
        }
    }
}

impl NativeApp {
    pub(super) fn apply_app_icon(&self, path: String, pixels: Option<(Vec<u8>, u32)>) {
        let icon = pixels.map(|(bytes, edge)| crate::icons::image_from_pixels(&bytes, edge));
        crate::icons::cache_entry(path.clone(), icon.clone());
        let Some(icon) = icon else { return };
        // A row number alone can now refer to an entirely different query.
        let rows = self.launcher.get_rows();
        for (i, target) in self.targets.borrow().iter().enumerate() {
            let visual::Target::Application(index, pos) = target else {
                continue;
            };
            if crate::icons::entry_path(&index.apps[*pos].launch).as_ref() == Some(&path) {
                if let Some(mut row) = rows.row_data(i) {
                    row.icon = icon.clone();
                    row.has_icon = true;
                    rows.set_row_data(i, row);
                }
            }
        }
    }

    pub(super) fn apply_website_icons(
        &self,
        websites: Arc<serde_json::Value>,
        references: std::collections::HashMap<String, Vec<String>>,
    ) {
        // Ignore a previous launcher's read even if it had the same site list.
        if !self
            .website_icon_load
            .borrow()
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &websites))
        {
            return;
        }
        self.website_icon_load.borrow_mut().take();
        let shortcuts = self.launcher.get_website_shortcuts();
        let rows = self.launcher.get_rows();
        for (index, site) in websites.as_array().into_iter().flatten().enumerate() {
            let Some(id) = site["id"].as_str() else {
                continue;
            };
            let Some(icon) = references.get(id).and_then(|items| {
                items
                    .iter()
                    .rev()
                    .find_map(|s| crate::icons::from_data_url(s))
            }) else {
                continue;
            };
            self.launcher_icons
                .borrow_mut()
                .insert(id.to_owned(), icon.clone());
            if let Some(mut row) = shortcuts.row_data(index) {
                row.icon = icon.clone();
                row.has_icon = true;
                shortcuts.set_row_data(index, row);
            }
            let key = visual::website_recent_key(site);
            for (i, target) in self.targets.borrow().iter().enumerate() {
                if matches!(target, visual::Target::SavedWebsite { recent_key, .. } if *recent_key == key)
                {
                    if let Some(mut row) = rows.row_data(i) {
                        row.icon = icon.clone();
                        row.has_icon = true;
                        rows.set_row_data(i, row);
                    }
                }
            }
        }
    }

    pub(super) fn refresh_shortcuts(&self) {
        if self.state.borrow().active != Surface::Launcher {
            return;
        }
        let websites = self.settings.borrow()["websites"].clone();
        let features = self.rows.borrow();
        let (sites, plugins) = crate::launcher_shortcuts::project(&websites, &features);
        // Showing the launcher and processing host updates must not read and
        // parse the Manager profile. Merge concurrent requests for the same list.
        let mut images = std::collections::HashMap::new();
        for site in &sites {
            if let Some(icon) = self.launcher_icons.borrow().get(&site.id) {
                images.insert(site.id.clone(), icon.clone());
            }
        }
        if sites.is_empty() {
            self.website_icon_load.borrow_mut().take();
        } else if self.website_icon_load.borrow().as_deref() != Some(&websites) {
            let websites = Arc::new(websites);
            self.website_icon_load.replace(Some(websites.clone()));
            let events = self.events.clone();
            if std::thread::Builder::new()
                .name("launcher-favicons".into())
                .spawn(move || {
                    let references = crate::icons::saved_website_icons(
                        &crate::config::profile_root(),
                        &websites,
                    );
                    pump::activate(
                        &events,
                        AppEvent::WebsiteIconsReady {
                            websites,
                            references,
                        },
                    );
                })
                .is_err()
            {
                self.website_icon_load.borrow_mut().take();
            }
        }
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
}
