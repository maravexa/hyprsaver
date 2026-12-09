//! Applies editor intents after the frame; drawing cannot mutate runtime or profile state.
use super::*;

fn trial_items(
    items: &[String],
    automatic: &[&str],
    resolve: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut ordered = Vec::new();
    for name in items {
        if name == "all" {
            for &entry in automatic {
                if seen.insert(entry.to_owned()) {
                    ordered.push(entry.to_owned());
                }
            }
        } else if let Some(entry) = resolve(name) {
            if seen.insert(entry.clone()) {
                ordered.push(entry);
            }
        }
    }
    ordered
}

impl PreviewState {
    pub(super) fn apply_editor_actions(&mut self, state: &mut PreviewPanelState) {
        if state.preview_requested {
            state.preview_requested = false;
            state.trial_shaders.clear();
            state.trial_palettes.clear();
            state.trial_deadlines = (None, None);
            state.trial_shader_bag = None;
            state.trial_palette_bag = None;
            let sel_shader = state.selected_shader.clone();
            let sel_palette = state.selected_palette.clone();
            let speed = state.speed;

            if let Some(src) = self.shader_manager.get_compiled(&sel_shader) {
                let src = src.to_string();
                if let Some(r) = self.renderer.as_mut() {
                    match r.load_shader(&src) {
                        Ok(()) => {
                            self.active_shader = sel_shader.clone();
                            state.status_message = format!("Loaded '{sel_shader}'");
                            log::info!("panel: shader → '{sel_shader}'");
                        }
                        Err(e) => {
                            state.status_message = "Compile error (see log)".to_string();
                            log::warn!("panel: compile error for '{sel_shader}': {e:#}");
                        }
                    }
                }
            }

            if let Some(palette) = self.palette_manager.get(&sel_palette).cloned() {
                self.active_palette = sel_palette.clone();
                if let Some(r) = self.renderer.as_mut() {
                    r.set_palette(&palette).ok();
                }
            }

            if let Some(r) = self.renderer.as_mut() {
                r.set_speed_scale(speed);
            }

            if let Some(win) = &self.window {
                win.set_title(format!("hyprsaver preview — {sel_shader}"));
            }
        }

        // Handle "Save Playlist" button — write config to disk.
        if state.playlist_editor.save_requested {
            state.playlist_editor.save_requested = false;
            let ed = &state.playlist_editor;
            let clear = ed.saved.as_ref().map_or((false, false), |old| {
                (!old.shaders.is_empty(), !old.palettes.is_empty())
            });
            match preview_config::save_playlist(&self.config_path, &PlaylistEdit::from(ed), clear) {
                Ok(path) => {
                    state.playlist_editor.saved = Some(state.playlist_editor.snapshot());
                    state.playlist_editor.save_status = format!("Saved to {path}");
                    log::info!("preview: playlist saved to {path}");
                }
                Err(e) => {
                    state.playlist_editor.save_status = format!("Error: {e}");
                    log::warn!("preview: playlist save error: {e}");
                }
            }
        }

        if state.playlist_editor.apply_requested {
            state.playlist_editor.apply_requested = false;
            let ed = &state.playlist_editor;
            let mut shader_library = self.shader_manager.list();
            shader_library.sort_unstable();
            let mut palette_library: Vec<&str> = self.palette_manager.automatic_names().collect();
            palette_library.sort_unstable();
            state.trial_shaders = trial_items(&ed.shader_items, &shader_library, |name| {
                if self.shader_manager.get(name).is_some() {
                    Some(name.to_owned())
                } else {
                    crate::shaders::resolve_shader_alias(name).map(str::to_owned)
                }
            });
            state.trial_palettes = trial_items(&ed.palette_items, &palette_library, |name| {
                self.palette_manager.get(name).map(|_| name.to_owned())
            });
            let now = Instant::now();
            let seed = crate::shuffle::seed_from_time();
            state.trial_shader_bag = (ed.cycle_order_random && !state.trial_shaders.is_empty())
                .then(|| crate::shuffle::ShuffleBag::new(state.trial_shaders.len(), seed));
            state.trial_palette_bag = (ed.cycle_order_random && !state.trial_palettes.is_empty())
                .then(|| {
                    crate::shuffle::ShuffleBag::new(
                        state.trial_palettes.len(),
                        seed.wrapping_add(1),
                    )
                });
            let first_shader = state
                .trial_shader_bag
                .as_mut()
                .map_or(0, crate::shuffle::ShuffleBag::next);
            let first_palette = state
                .trial_palette_bag
                .as_mut()
                .map_or(0, crate::shuffle::ShuffleBag::next);
            state.trial_deadlines = (
                (!state.trial_shaders.is_empty())
                    .then(|| now + Duration::from_secs(ed.shader_interval)),
                (!state.trial_palettes.is_empty())
                    .then(|| now + Duration::from_secs(ed.palette_interval)),
            );
            if let Some(name) = state.trial_shaders.get(first_shader) {
                if let Some(source) = self.shader_manager.get_compiled(name) {
                    if let Some(renderer) = self.renderer.as_mut() {
                        if renderer.load_shader(source).is_ok() {
                            self.active_shader.clone_from(name);
                            if let Some(window) = &self.window {
                                window.set_title(format!("hyprsaver preview — {name}"));
                            }
                        }
                    }
                }
            }
            if let Some(name) = state.trial_palettes.get(first_palette) {
                if let (Some(renderer), Some(palette)) =
                    (self.renderer.as_mut(), self.palette_manager.get(name))
                {
                    if renderer.set_palette(palette).is_ok() {
                        self.active_palette.clone_from(name);
                    }
                }
            }
            state.playlist_editor.save_status =
                if state.trial_shaders.is_empty() && state.trial_palettes.is_empty() {
                    "No available items to try".into()
                } else {
                    "Trying in preview only".into()
                };
            log::info!("preview: {}", state.playlist_editor.save_status);
        }

        // ── Palette editor: Reset button ──────────────────────────────
        if state.palette_editor.reset_requested {
            state.palette_editor.reset_requested = false;
            let original = state.palette_editor.original.clone();
            state.palette_editor.current = original;
            state.palette_editor.new_name.clear();
            state.palette_editor.dirty = true;
            state.palette_editor.save_status = "Reset to loaded values.".to_string();
        }

        // ── Palette editor: live uniform update ───────────────────────
        // Slider drags flip `dirty`. Consume it and push the 12 cosine
        // params straight into the renderer via `set_palette`. This is a
        // pure uniform upload — no shader recompile, no texture work for
        // cosine palettes. See the `PaletteEditorState` doc comment.
        if state.palette_editor.dirty {
            state.palette_editor.dirty = false;
            let p = state.palette_editor.current.clone();
            if let Some(r) = self.renderer.as_mut() {
                if let Err(e) = r.set_palette(&PaletteEntry::Cosine(p)) {
                    log::warn!("preview: live palette uniform upload failed: {e:#}");
                }
            }
        }

        // ── Palette editor: Save button ───────────────────────────────
        if state.palette_editor.save_requested {
            state.palette_editor.save_requested = false;
            let ed = &state.palette_editor;
            let name = if ed.selected_name == NEW_PALETTE_SENTINEL {
                ed.new_name.trim().to_string()
            } else {
                ed.selected_name.clone()
            };
            if name.is_empty() {
                state.palette_editor.save_status = "Enter a name before saving.".to_string();
            } else {
                let palette_to_save = ed.current.clone();
                match preview_config::save_palette(&self.config_path, &name, &palette_to_save) {
                    Ok(path) => {
                        // Make the new palette visible for the rest of the
                        // session — without this the user would need to
                        // restart to see it in any palette dropdown.
                        self.palette_manager
                            .insert_cosine(name.clone(), palette_to_save.clone());
                        if self.active_palette == name {
                            if let Some(renderer) = &mut self.renderer {
                                if let Err(error) = renderer
                                    .set_palette(&PaletteEntry::Cosine(palette_to_save.clone()))
                                {
                                    log::warn!(
                                        "preview: could not upload saved palette: {error:#}"
                                    );
                                }
                            }
                            self.thumbnails_palette = None;
                        }
                        // Snap "original" to the just-saved values so a
                        // subsequent Reset doesn't revert the save.
                        state.palette_editor.original = palette_to_save;
                        state.palette_editor.selected_name = name.clone();
                        state.palette_editor.new_name.clear();
                        state.palette_editor.save_status = format!("Saved to {path}");
                        log::info!("preview: palette '{name}' saved to {path}");
                    }
                    Err(e) => {
                        state.palette_editor.save_status = format!("Error: {e}");
                        log::warn!("preview: palette save error: {e}");
                    }
                }
            }
        }

        // ── Preview tab: "⟳ Test Transition" button ───────────────────
        // Pick a random shader different from the one currently displayed,
        // compile it, and start a 2-second crossfade via the transition
        // renderer. On any failure, log and leave the current shader as-is.
        if state.test_transition_requested {
            state.test_transition_requested = false;
            let mut shader_list: Vec<String> = self
                .shader_manager
                .list()
                .iter()
                .map(|s| s.to_string())
                .collect();
            shader_list.sort();
            let candidates: Vec<String> = shader_list
                .into_iter()
                .filter(|s| *s != self.active_shader)
                .collect();
            if candidates.is_empty() {
                log::warn!("preview: no alternate shader available for transition");
                state.status_message = "No other shader to transition to".to_string();
            } else {
                // Same nanos-mod-count PRNG the ShaderManager uses.
                let idx = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .subsec_nanos() as usize
                    % candidates.len();
                let next_name = candidates[idx].clone();
                if let Some(src) = self.shader_manager.get_compiled(&next_name) {
                    let src = src.to_string();
                    if let Some(r) = self.renderer.as_mut() {
                        match r.start_shader_transition(&src, Some(2.0)) {
                            Ok(()) => {
                                log::info!(
                                    "preview: test transition {} → {}",
                                    self.active_shader,
                                    next_name
                                );
                                self.active_shader = next_name.clone();
                                state.selected_shader = next_name.clone();
                                state.status_message = format!("Transitioning to '{next_name}'");
                                if let Some(win) = &self.window {
                                    win.set_title(format!("hyprsaver preview — {next_name}"));
                                }
                            }
                            Err(e) => {
                                log::warn!("preview: test transition failed: {e:#}");
                                state.status_message =
                                    "Transition compile error (see log)".to_string();
                            }
                        }
                    }
                } else {
                    log::warn!("preview: compiled source missing for '{next_name}'");
                }
            }
        }

        // ── Palette tab: "⟳ Test Palette Transition" button ──────────
        // Advance to the next palette in sorted order and begin a crossfade
        // using the current `palette_transition_speed` duration. Mirrors the
        // logic from wayland.rs: renderer.begin_transition uploads palette B,
        // then advance_transition() drives the blend each frame.
        if state.palette_editor.test_palette_transition_requested {
            state.palette_editor.test_palette_transition_requested = false;
            let mut palette_list: Vec<String> = self
                .palette_manager
                .list()
                .iter()
                .map(|p| p.to_string())
                .collect();
            palette_list.sort();
            if !palette_list.is_empty() {
                let current_idx = palette_list
                    .iter()
                    .position(|p| p == &self.active_palette)
                    .unwrap_or(0) as i32;
                let n = palette_list.len() as i32;
                let next_idx = ((current_idx + 1) % n + n) % n;
                let next_name = palette_list[next_idx as usize].clone();
                let duration = state.palette_transition_speed;
                let now = Instant::now();
                self.palette_manager
                    .transition_to(&next_name, duration, now);
                if let Some(next_entry) = self.palette_manager.get(&next_name).cloned() {
                    if let Some(r) = self.renderer.as_mut() {
                        if duration > 0.0 {
                            r.begin_transition(&next_entry).ok();
                        } else {
                            r.set_palette(&next_entry).ok();
                        }
                    }
                }
                self.active_palette = next_name.clone();
                state.selected_palette = next_name.clone();
                log::info!("preview: test palette transition → '{next_name}'");
            }
        }

        if state.save_config_requested {
            state.save_config_requested = false;
            let selected_palette = state.selected_palette.as_str();
            let selected_shader = state.selected_shader.as_str();
            let palette = (!self.config.inherited_palette
                || selected_palette != self.initial_palette)
                .then_some(selected_palette);
            let result = preview_config::save_preview(
                &self.config_path,
                selected_shader,
                palette,
                state.speed,
            );
            match result {
                Ok(path) => {
                    state.saved_preview =
                        (selected_shader.into(), selected_palette.into(), state.speed);
                    state.preview_save_status = "Saved preview".into();
                    log::info!("preview: config saved to {path}");
                }
                Err(error) => {
                    state.preview_save_status = format!("Save error: {error}");
                    log::warn!("preview: save config error: {error}");
                }
            }
        }
    }

    pub(super) fn tick_trial(&mut self, now: Instant) {
        if self.paused {
            return;
        }
        let Some(bundle) = &mut self.egui_bundle else {
            return;
        };
        let state = &mut bundle.state;
        let ed = &state.playlist_editor;
        let shader_due = state.trial_deadlines.0.is_some_and(|at| at <= now);
        let palette_due = state.trial_deadlines.1.is_some_and(|at| at <= now);
        if shader_due {
            state.trial_deadlines.0 = Some(now + Duration::from_secs(ed.shader_interval));
        }
        if palette_due {
            state.trial_deadlines.1 = Some(now + Duration::from_secs(ed.palette_interval));
        }
        let shader_step = if shader_due {
            Some(state.trial_shader_bag.as_mut().map_or(1, |bag| {
                let current = state
                    .trial_shaders
                    .iter()
                    .position(|name| name == &self.active_shader)
                    .unwrap_or(0);
                bag.next() as i32 - current as i32
            }))
        } else {
            None
        };
        let palette_step = if palette_due {
            Some(state.trial_palette_bag.as_mut().map_or(1, |bag| {
                let current = state
                    .trial_palettes
                    .iter()
                    .position(|name| name == &self.active_palette)
                    .unwrap_or(0);
                bag.next() as i32 - current as i32
            }))
        } else {
            None
        };
        if let Some(step) = shader_step {
            self.cycle_shader(step);
        }
        if let Some(step) = palette_step {
            self.cycle_palette(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_resolves_aliases_and_wildcards_without_pulling_in_provider_palettes() {
        let items = ["old", "all", "missing", "provider"].map(str::to_owned);
        let ordered = trial_items(&items, &["b", "a"], |name| match name {
            "old" => Some("a".into()),
            "provider" => Some("provider".into()),
            _ => None,
        });
        assert_eq!(ordered, ["a", "b", "provider"]);
        assert!(trial_items(&[], &["b", "a"], |_| None).is_empty());
    }
}
