//! Applies editor intents after the frame; drawing cannot mutate runtime or profile state.
use super::*;

impl PreviewState {
    pub(super) fn apply_editor_actions(&mut self, state: &mut PreviewPanelState) {
        if state.preview_requested {
            state.preview_requested = false;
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
            match preview_config::save_playlist(&self.config_path, &PlaylistEdit::from(ed)) {
                Ok(path) => {
                    state.playlist_editor.save_status = format!("Saved to {path}");
                    log::info!("preview: playlist saved to {path}");
                }
                Err(e) => {
                    state.playlist_editor.save_status = format!("Error: {e}");
                    log::warn!("preview: playlist save error: {e}");
                }
            }
        }

        // Handle "Apply & Restart Cycle" — push playlist into the live managers.
        if state.playlist_editor.apply_requested {
            state.playlist_editor.apply_requested = false;
            let shader_items = state.playlist_editor.shader_items.clone();
            let palette_items = state.playlist_editor.palette_items.clone();
            self.shader_manager.set_playlist(shader_items);
            self.palette_manager.set_playlist(palette_items);
            self.config.general.shader_cycle_interval = state.playlist_editor.shader_interval;
            self.config.general.palette_cycle_interval = state.playlist_editor.palette_interval;
            self.config.general.cycle_order = if state.playlist_editor.cycle_order_random {
                "random".to_string()
            } else {
                "sequential".to_string()
            };
            state.playlist_editor.save_status = "Applied! Cycle manager updated.".to_string();
            log::info!("preview: playlist applied and cycle restarted");
        }

        // ── Palette editor: Reset button ──────────────────────────────
        if state.palette_editor.reset_requested {
            state.palette_editor.reset_requested = false;
            let original = state.palette_editor.original.clone();
            state.palette_editor.current = original;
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

        // ── Preview tab: "Save Config" button ─────────────────────────
        if state.save_config_requested {
            state.save_config_requested = false;
            let palette = (!self.config.inherited_palette
                || self.active_palette != self.initial_palette)
                .then_some(self.active_palette.as_str());
            let result = preview_config::save_preview(
                &self.config_path,
                &self.active_shader,
                palette,
                state.speed,
                &PlaylistEdit::from(&state.playlist_editor),
            );
            match result {
                Ok(path) => {
                    state.save_config_toast_until = Some(Instant::now() + Duration::from_secs(2));
                    log::info!("preview: config saved to {path}");
                }
                Err(e) => {
                    state.status_message = format!("Save error: {e}");
                    log::warn!("preview: save config error: {e}");
                }
            }
        }
    }
}
