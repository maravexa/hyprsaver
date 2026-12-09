//! `preview.rs` — Windowed preview mode with egui control panel.
//!
//! Renders the selected shader in a resizable window split into two regions:
//! - Left: shader viewport (fullscreen sans panel)
//! - Right: 300-px egui control panel with collapsible sections (Shader, Palette,
//!   Display) and shader preview thumbnails.
//!
//! The panel auto-collapses for windows narrower than 640px, or can be toggled
//! with the F key. A ☰ button restores it when collapsed.
//!
//! Keyboard shortcuts (the window must have keyboard focus):
//!   Space      — pause/resume animation
//!   ←/→        — previous/next shader
//!   ↑/↓        — previous/next palette
//!   R          — reset u_time to 0.0
//!   F          — toggle fullscreen (hide/show panel)
//!   T          — test shader crossfade transition
//!   Q / Escape — quit

#[path = "preview_editor_actions.rs"]
mod editor_actions;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use glow::HasContext as _;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
    Connection, QueueHandle,
};

use crate::{
    config::Config,
    egl::EglState,
    palette::{Palette, PaletteEntry, PaletteManager},
    preview_config::{self, PlaylistEdit},
    renderer::Renderer,
    shaders::ShaderManager,
};

// Width of the right-side egui control panel in logical pixels.
const PANEL_WIDTH: u32 = 300;

/// Below this window width (logical pixels) the panel collapses to an overlay.
const PANEL_COLLAPSE_THRESHOLD: u32 = 640;

// ---------------------------------------------------------------------------
// egui panel state
// ---------------------------------------------------------------------------

/// Which tab is shown in the right-side control panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewTab {
    Preview,
    Playlists,
    PaletteEditor,
}

/// Sentinel name used in the palette editor's dropdown to represent the
/// "create a new palette" option.
const NEW_PALETTE_SENTINEL: &str = "— New Palette —";

/// Which sub-tab is active inside the Playlists tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaylistSubTab {
    Shaders,
    Palettes,
}

/// All state for the Playlists editor tab.
struct PlaylistEditorState {
    // Which sub-tab is currently visible.
    active_subtab: PlaylistSubTab,

    // Shader playlist
    shader_playlist_name: String,
    shader_items: Vec<String>,
    selected_shader_idx: Option<usize>,
    add_shader_selected: String,
    shader_drag_src: Option<usize>,
    shader_drag_tgt: Option<usize>,

    // Palette playlist
    palette_playlist_name: String,
    palette_items: Vec<String>,
    selected_palette_idx: Option<usize>,
    add_palette_selected: String,
    palette_drag_src: Option<usize>,
    palette_drag_tgt: Option<usize>,

    // Interval controls (seconds)
    shader_interval: u64,
    palette_interval: u64,

    // true = random, false = sequential
    cycle_order_random: bool,

    // Action flags (set by UI buttons, consumed by render_panel)
    save_requested: bool,
    apply_requested: bool,

    // Status message shown beneath the action buttons
    save_status: String,
}

/// All state for the Palette Editor tab.
///
/// Only cosine palettes are editable here — LUT palettes are out of scope for
/// this editor. Slider changes update `current` and flip `dirty`, which the
/// render loop consumes on each frame to push new vec3 uniforms to the GPU
/// without recompiling the shader.
struct PaletteEditorState {
    /// Name of the palette currently being edited. Either an existing cosine
    /// palette name, or [`NEW_PALETTE_SENTINEL`] while building a new one.
    selected_name: String,
    /// When the selector dropdown is on [`NEW_PALETTE_SENTINEL`], the text
    /// the user is typing into the "Palette name" field.
    new_name: String,
    /// The palette currently baked into the sliders. Edited live.
    current: Palette,
    /// The palette as it was when loaded. The Reset button restores this.
    original: Palette,
    /// Set to `true` on any slider change. The render loop clears this and
    /// uploads the new uniforms on the next frame — no shader recompile.
    dirty: bool,
    /// Set by the "Save Palette" button, consumed by `render_panel`.
    save_requested: bool,
    /// Set by the "Reset" button, consumed inline.
    reset_requested: bool,
    /// Set by the "⟳ Test Palette Transition" button, consumed by `render_panel`.
    test_palette_transition_requested: bool,
    /// Status message shown beneath the action buttons.
    save_status: String,
}

impl PaletteEditorState {
    /// Build an initial editor state from a palette manager, preferring to
    /// edit `preferred_name` if it exists and is a cosine palette. Falls back
    /// to the first cosine palette found, or the default palette if the
    /// manager contains only LUTs.
    fn from_manager(pm: &PaletteManager, preferred_name: &str) -> Self {
        // Try the requested name first.
        if let Some(PaletteEntry::Cosine(p)) = pm.get(preferred_name) {
            return Self::with_palette(preferred_name.to_string(), p.clone());
        }
        // Fall back to the first cosine palette in the sorted list.
        for name in pm.list() {
            if let Some(PaletteEntry::Cosine(p)) = pm.get(name) {
                return Self::with_palette(name.to_string(), p.clone());
            }
        }
        // No cosine palettes available — start fresh.
        Self::with_palette(NEW_PALETTE_SENTINEL.to_string(), Palette::default())
    }

    fn with_palette(name: String, palette: Palette) -> Self {
        Self {
            selected_name: name,
            new_name: String::new(),
            current: palette.clone(),
            original: palette,
            dirty: false,
            save_requested: false,
            reset_requested: false,
            test_palette_transition_requested: false,
            save_status: String::new(),
        }
    }
}

/// Persistent UI state for the right-side egui control panel.
struct PreviewPanelState {
    selected_shader: String,
    selected_palette: String,
    has_provided_palette: bool,
    speed: f32,
    status_message: String,
    /// Set to true by the ▶ Preview button; cleared after applying changes.
    preview_requested: bool,
    /// Which tab is currently shown.
    active_tab: PreviewTab,
    /// State for the Playlists editor tab.
    playlist_editor: PlaylistEditorState,
    /// State for the Palette Editor tab.
    palette_editor: PaletteEditorState,
    /// Set by the "Save Config" button on the Preview tab.
    save_config_requested: bool,
    /// While `Some(t)` and `Instant::now() < t`, the Preview tab shows a
    /// transient "Saved ✓" toast. Cleared once the instant has passed.
    save_config_toast_until: Option<Instant>,
    /// Set by the "⟳ Test Transition" button on the Preview tab.
    test_transition_requested: bool,
    /// Whether the panel is collapsed (narrow window or F key toggle).
    panel_collapsed: bool,
    /// Whether the user explicitly toggled fullscreen (F key). When true,
    /// panel stays hidden regardless of window width.
    fullscreen_mode: bool,
    /// Whether to show the FPS counter overlay.
    show_fps: bool,
    /// Palette cross-fade transition duration in seconds.
    palette_transition_speed: f32,
}

/// egui resources bundled together so they can be `.take()`n out of
/// `PreviewState` during rendering without borrow-checker conflicts.
struct EguiBundle {
    ctx: egui::Context,
    painter: egui_glow::Painter,
    /// Second `glow::Context` sharing function pointers with the renderer's GL
    /// context; used to reset the GL viewport before egui paints.
    gl_arc: Arc<glow::Context>,
    state: PreviewPanelState,
}

// ---------------------------------------------------------------------------
// PreviewState — central state for the xdg-toplevel preview window
// ---------------------------------------------------------------------------

/// Central state object for the preview mode event loop.
struct PreviewState {
    config_path: PathBuf,
    initial_palette: String,
    // SCTK protocol state
    registry_state: RegistryState,
    compositor_state: CompositorState,
    xdg_shell: XdgShell,
    seat_state: SeatState,
    output_state: OutputState,

    // Window + GL
    window: Option<Window>,
    width: u32,
    height: u32,
    scale_factor: i32,
    configured: bool,

    wl_egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<khronos_egl::Surface>,
    egl_context: Option<khronos_egl::Context>,
    renderer: Option<Renderer>,

    // Control
    running: bool,
    force_reload: bool,
    start_time: Instant,

    // Application state
    config: Config,
    shader_manager: ShaderManager,
    palette_manager: PaletteManager,
    active_shader: String,
    active_palette: String,

    // Infrastructure
    egl: Option<EglState>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    signal_flag: Arc<AtomicBool>,

    // egui control panel
    egui_bundle: Option<EguiBundle>,
    cursor_pos: (f32, f32),
    /// Accumulates egui::Events from pointer/keyboard callbacks between frames.
    egui_events: Vec<egui::Event>,
    modifiers: egui::Modifiers,

    /// Animation is paused (Space key). When true, u_time stops advancing.
    paused: bool,
    /// Accumulated shader time when paused. Used so pause/resume doesn't jump.
    pause_time_offset: f32,
    /// Instant when the animation was last unpaused.
    unpause_instant: Instant,

    // FPS tracking
    fps_frame_count: u32,
    fps_last_sample: Instant,
    fps_display: f32,

    /// Thumbnails awaiting one compile and readback per visible frame.
    pending_thumbnails: BTreeSet<String>,
    thumbnail_textures: std::collections::HashMap<String, egui::TextureHandle>,
    thumbnails_palette: Option<String>,
}

impl PreviewState {
    fn phys_width(&self) -> u32 {
        self.width * self.scale_factor.max(1) as u32
    }

    fn phys_height(&self) -> u32 {
        self.height * self.scale_factor.max(1) as u32
    }

    /// Initialise EGL context and renderer using the window's wl_surface.
    fn init_gl(
        &mut self,
        egl: &EglState,
        wl_surface_id: wayland_client::backend::ObjectId,
        shader_compiled: &str,
        palette: &crate::palette::PaletteEntry,
    ) -> anyhow::Result<()> {
        let w = self.phys_width().max(1) as i32;
        let h = self.phys_height().max(1) as i32;

        let wl_egl = wayland_egl::WlEglSurface::new(wl_surface_id, w, h)
            .context("failed to create wl_egl_window")?;

        let egl_surface = unsafe {
            egl.egl
                .create_window_surface(
                    egl.display,
                    egl.config,
                    wl_egl.ptr() as khronos_egl::NativeWindowType,
                    None,
                )
                .context("eglCreateWindowSurface failed")?
        };

        #[rustfmt::skip]
        let ctx_attribs = [
            khronos_egl::CONTEXT_MAJOR_VERSION, 3,
            khronos_egl::NONE,
        ];
        let egl_context = egl
            .egl
            .create_context(egl.display, egl.config, None, &ctx_attribs)
            .context("eglCreateContext failed")?;

        egl.egl
            .make_current(
                egl.display,
                Some(egl_surface),
                Some(egl_surface),
                Some(egl_context),
            )
            .context("eglMakeCurrent failed")?;

        let gl = unsafe {
            glow::Context::from_loader_function(|sym| {
                egl.egl
                    .get_proc_address(sym)
                    .map(|f| f as *const _)
                    .unwrap_or(std::ptr::null())
            })
        };

        let mut renderer = Renderer::new(gl).context("Renderer::new failed")?;
        renderer
            .load_shader(shader_compiled)
            .context("initial shader load failed")?;
        renderer
            .set_palette(palette)
            .context("initial palette upload failed")?;
        // No fade in preview mode — always fully opaque.
        renderer.set_alpha(1.0);

        self.wl_egl_window = Some(wl_egl);
        self.egl_surface = Some(egl_surface);
        self.egl_context = Some(egl_context);
        self.renderer = Some(renderer);

        // Create a second glow::Context from the same EGL loader for egui_glow.
        // Both contexts hold function pointers into the same underlying OpenGL
        // context — only one is ever active at a time, so this is safe.
        let gl_arc = Arc::new(unsafe {
            glow::Context::from_loader_function(|sym| {
                egl.egl
                    .get_proc_address(sym)
                    .map(|f| f as *const _)
                    .unwrap_or(std::ptr::null())
            })
        });

        let egui_ctx = egui::Context::default();
        crate::preview_style::install(&egui_ctx);

        let playlist_editor = self.make_playlist_editor_state();
        let palette_editor =
            PaletteEditorState::from_manager(&self.palette_manager, &self.active_palette);
        match egui_glow::Painter::new(Arc::clone(&gl_arc), "", None, false) {
            Ok(painter) => {
                self.egui_bundle = Some(EguiBundle {
                    ctx: egui_ctx,
                    painter,
                    gl_arc,
                    state: PreviewPanelState {
                        selected_shader: self.active_shader.clone(),
                        selected_palette: self.active_palette.clone(),
                        has_provided_palette: self
                            .palette_manager
                            .provided_only(crate::palette_provider::ID),
                        speed: 1.0,
                        status_message: String::new(),
                        preview_requested: false,
                        active_tab: PreviewTab::Preview,
                        playlist_editor,
                        palette_editor,
                        save_config_requested: false,
                        save_config_toast_until: None,
                        test_transition_requested: false,
                        panel_collapsed: false,
                        fullscreen_mode: false,
                        show_fps: true,
                        palette_transition_speed: self.config.general.palette_transition_duration,
                    },
                });
            }
            Err(e) => {
                log::warn!("preview: egui_glow::Painter::new failed: {e}; panel disabled");
            }
        }

        Ok(())
    }

    /// Build the initial `PlaylistEditorState` from the loaded config.
    fn make_playlist_editor_state(&self) -> PlaylistEditorState {
        let shader_pl_name = &self.config.general.shader_playlist;
        let shader_items = self
            .config
            .playlists
            .get(shader_pl_name)
            .map(|pl| pl.shaders.clone())
            .or_else(|| {
                self.config
                    .shader_playlists
                    .get(shader_pl_name)
                    .map(|pl| pl.shaders.clone())
            })
            .unwrap_or_default();

        let palette_pl_name = &self.config.general.palette_playlist;
        let palette_items = self
            .config
            .playlists
            .get(palette_pl_name)
            .map(|pl| pl.palettes.clone())
            .or_else(|| {
                self.config
                    .palette_playlists
                    .get(palette_pl_name)
                    .map(|pl| pl.palettes.clone())
            })
            .unwrap_or_default();

        PlaylistEditorState {
            active_subtab: PlaylistSubTab::Shaders,

            shader_playlist_name: self.config.general.shader_playlist.clone(),
            shader_items,
            selected_shader_idx: None,
            add_shader_selected: String::new(),
            shader_drag_src: None,
            shader_drag_tgt: None,

            palette_playlist_name: self.config.general.palette_playlist.clone(),
            palette_items,
            selected_palette_idx: None,
            add_palette_selected: String::new(),
            palette_drag_src: None,
            palette_drag_tgt: None,

            shader_interval: self.config.general.shader_cycle_interval,
            palette_interval: self.config.general.palette_cycle_interval,
            cycle_order_random: self.config.general.cycle_order != "sequential",

            save_requested: false,
            apply_requested: false,
            save_status: String::new(),
        }
    }

    /// Make the EGL context current, render one frame, and swap buffers.
    fn render_frame(&mut self, egl: &EglState) {
        let (Some(es), Some(ec)) = (self.egl_surface, self.egl_context) else {
            return;
        };
        if self.renderer.is_none() {
            return;
        }

        if egl
            .egl
            .make_current(egl.display, Some(es), Some(es), Some(ec))
            .is_err()
        {
            log::warn!("preview: make_current failed");
            return;
        }

        // FPS tracking
        self.fps_frame_count += 1;
        let now = Instant::now();
        let dt = now.duration_since(self.fps_last_sample).as_secs_f32();
        if dt >= 1.0 {
            self.fps_display = self.fps_frame_count as f32 / dt;
            self.fps_frame_count = 0;
            self.fps_last_sample = now;
        }

        let phys_w = self.phys_width();
        let phys_h = self.phys_height();
        let scale = self.scale_factor.max(1) as u32;

        let panel_visible = self.egui_bundle.as_mut().is_some_and(|bundle| {
            bundle.state.panel_collapsed = self.width < PANEL_COLLAPSE_THRESHOLD;
            !bundle.state.panel_collapsed && !bundle.state.fullscreen_mode
        });
        if panel_visible && !self.palette_manager.is_transitioning() {
            self.prepare_thumbnail();
        }

        let panel_w_phys = if panel_visible {
            PANEL_WIDTH * scale
        } else {
            0
        };
        let shader_w_phys = phys_w.saturating_sub(panel_w_phys).max(1);

        // Push the live speed slider value to the renderer immediately before
        // each draw so changes take effect with no shader reload or restart.
        // Pause forces 0.0; otherwise read the current `bundle.state.speed`.
        let live_speed = if self.paused {
            0.0
        } else {
            self.egui_bundle
                .as_ref()
                .map(|b| b.state.speed)
                .unwrap_or(1.0)
        };
        let renderer = self.renderer.as_mut().unwrap();
        renderer.set_speed_scale(live_speed);
        renderer.render([shader_w_phys as f32, phys_h as f32]);

        // Drain accumulated egui input events, then paint the control panel + overlays.
        let events = std::mem::take(&mut self.egui_events);
        self.render_panel(phys_w, phys_h, events);

        if let Err(e) = egl.egl.swap_buffers(egl.display, es) {
            log::warn!("preview: swap_buffers failed: {e:?}");
        }
    }

    /// Run one egui frame and paint the right-side control panel.
    ///
    /// Takes `EguiBundle` out of `self` to avoid borrow conflicts while
    /// mutating other fields (renderer, shader_manager, etc.) inside the
    /// "apply preview" block.
    fn render_panel(&mut self, phys_w: u32, phys_h: u32, events: Vec<egui::Event>) {
        let mut bundle = match self.egui_bundle.take() {
            Some(b) => b,
            None => return,
        };

        let scale = self.scale_factor.max(1) as f32;
        let logical_w = phys_w as f32 / scale;
        let logical_h = phys_h as f32 / scale;

        bundle.ctx.set_pixels_per_point(scale);

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(logical_w, logical_h),
            )),
            events,
            modifiers: self.modifiers,
            ..Default::default()
        };

        let mut shader_list: Vec<String> = self
            .shader_manager
            .list()
            .iter()
            .map(|s| s.to_string())
            .collect();
        shader_list.sort();
        let mut palette_list: Vec<String> = self
            .palette_manager
            .list()
            .iter()
            .map(|p| p.to_string())
            .collect();
        palette_list.sort();

        // Cosine-only map for the palette editor dropdown — LUT palettes are
        // intentionally excluded because the editor only operates on the 12
        // cosine parameters. The list is sorted; the map is the source of
        // truth when the user picks a different palette to load into the
        // sliders.
        let mut cosine_palettes: std::collections::BTreeMap<String, Palette> =
            std::collections::BTreeMap::new();
        for name in self.palette_manager.list() {
            if let Some(PaletteEntry::Cosine(p)) = self.palette_manager.get(name) {
                cosine_palettes.insert(name.to_string(), p.clone());
            }
        }

        // Precompute 12-sample gradient swatches for all palettes (cosine + LUT)
        // so the dropdown entries can show a compact colour strip next to each name.
        const SWATCH_STEPS: usize = 12;
        let palette_gradients: std::collections::HashMap<String, Vec<egui::Color32>> = self
            .palette_manager
            .list()
            .iter()
            .filter_map(|&name| {
                let palette = self.palette_manager.get(name)?;
                let colors: Vec<egui::Color32> = (0..SWATCH_STEPS)
                    .map(|i| {
                        let idx = i * 255 / (SWATCH_STEPS - 1);
                        let [r, g, b] = match palette {
                            PaletteEntry::Cosine(palette) => palette.color_at(idx as f32 / 255.0),
                            PaletteEntry::Lut(lut) => lut[idx],
                        };
                        egui::Color32::from_rgb(
                            (r * 255.0) as u8,
                            (g * 255.0) as u8,
                            (b * 255.0) as u8,
                        )
                    })
                    .collect();
                Some((name.to_string(), colors))
            })
            .collect();

        let fps_val = self.fps_display;
        let is_paused = self.paused;
        bundle.state.has_provided_palette = self
            .palette_manager
            .provided_only(crate::palette_provider::ID);
        let thumbnail_textures = &mut self.thumbnail_textures;

        let full_output = bundle.ctx.run(raw_input, |ctx| {
            let panel_hidden = bundle.state.panel_collapsed || bundle.state.fullscreen_mode;

            if !panel_hidden {
                draw_panel(
                    ctx,
                    &mut bundle.state,
                    &shader_list,
                    &palette_list,
                    &cosine_palettes,
                    &palette_gradients,
                    thumbnail_textures,
                );
            }

            // ☰ hamburger button — shown when panel is collapsed/hidden
            if panel_hidden {
                egui::Area::new(egui::Id::new("hamburger_btn"))
                    .fixed_pos(egui::Pos2::new(logical_w - 40.0, 8.0))
                    .show(ctx, |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("☰")
                                        .size(20.0)
                                        .color(egui::Color32::WHITE),
                                )
                                .fill(egui::Color32::from_rgba_unmultiplied(30, 30, 40, 180)),
                            )
                            .clicked()
                        {
                            bundle.state.panel_collapsed = false;
                            bundle.state.fullscreen_mode = false;
                        }
                    });
            }

            // FPS counter — top-left of render area
            if bundle.state.show_fps {
                let fps_text = if is_paused {
                    format!("{:.0} FPS (paused)", fps_val)
                } else {
                    format!("{:.0} FPS", fps_val)
                };
                let pos = egui::Pos2::new(10.0, 10.0);
                let anchor = egui::Align2::LEFT_TOP;
                let font = egui::FontId::monospace(24.0);
                let painter = ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::new("fps_counter"),
                ));
                for (dx, dy) in [
                    (-1.0_f32, -1.0_f32),
                    (0.0_f32, -1.0_f32),
                    (1.0_f32, -1.0_f32),
                    (-1.0_f32, 0.0_f32),
                    (1.0_f32, 0.0_f32),
                    (-1.0_f32, 1.0_f32),
                    (0.0_f32, 1.0_f32),
                    (1.0_f32, 1.0_f32),
                ] {
                    let offset_pos = pos + egui::Vec2::new(dx * 2.0, dy * 2.0);
                    painter.text(
                        offset_pos,
                        anchor,
                        &fps_text,
                        font.clone(),
                        egui::Color32::BLACK,
                    );
                }
                painter.text(pos, anchor, &fps_text, font, egui::Color32::WHITE);
            }
        });

        let clipped = bundle.ctx.tessellate(full_output.shapes, scale);

        // Reset the GL viewport to the full window before egui paints.
        unsafe {
            (*bundle.gl_arc).viewport(0, 0, phys_w as i32, phys_h as i32);
        }
        bundle.painter.paint_and_update_textures(
            [phys_w, phys_h],
            scale,
            &clipped,
            &full_output.textures_delta,
        );

        // Apply selections when the ▶ Preview button is pressed.
        self.apply_editor_actions(&mut bundle.state);

        self.egui_bundle = Some(bundle);
    }

    /// Resize the EGL surface after a configure event.
    fn resize_gl(&mut self, egl: &EglState) {
        let w = self.phys_width().max(1) as i32;
        let h = self.phys_height().max(1) as i32;

        if let Some(ref wew) = self.wl_egl_window {
            wew.resize(w, h, 0, 0);
        }
        if let (Some(es), Some(ec)) = (self.egl_surface, self.egl_context) {
            let _ = egl
                .egl
                .make_current(egl.display, Some(es), Some(es), Some(ec));
        }
    }

    /// Release all GL resources.
    fn destroy_gl(&mut self, egl: &EglState) {
        if let (Some(es), Some(ec)) = (self.egl_surface, self.egl_context) {
            let _ = egl
                .egl
                .make_current(egl.display, Some(es), Some(es), Some(ec));
        }
        // Drop egui FIRST: its Painter deletes GL objects while the context is current.
        self.egui_bundle = None;
        self.renderer = None;
        if let Some(ec) = self.egl_context.take() {
            let _ = egl.egl.destroy_context(egl.display, ec);
        }
        if let Some(es) = self.egl_surface.take() {
            let _ = egl.egl.destroy_surface(egl.display, es);
        }
        self.wl_egl_window = None;
    }

    /// Debug trigger for the Phase 0.1 shader crossfade integration (T key).
    ///
    /// Advances to the next shader in the sorted shader list and starts a
    /// 2-second crossfade transition via [`Renderer::start_shader_transition`].
    /// On compile/link error, the renderer keeps the current shader
    /// unchanged and the error is logged — the keybind is purely for manual
    /// testing of the dual-FBO render path until the cycle manager lands.
    fn trigger_debug_transition(&mut self) {
        let mut shader_list: Vec<String> = self
            .shader_manager
            .list()
            .iter()
            .map(|s| s.to_string())
            .collect();
        shader_list.sort();
        if shader_list.is_empty() {
            log::warn!("preview: no shaders available for transition");
            return;
        }

        let current_idx = shader_list
            .iter()
            .position(|s| s == &self.active_shader)
            .unwrap_or(0);
        let next_idx = (current_idx + 1) % shader_list.len();
        let next_name = shader_list[next_idx].clone();
        let prev_name = self.active_shader.clone();

        let Some(src) = self.shader_manager.get_compiled(&next_name) else {
            log::warn!("preview: compiled source missing for '{next_name}'");
            return;
        };
        let src = src.to_string();

        // GL operations below need the preview window's EGL context current.
        if let (Some(es), Some(ec), Some(egl)) =
            (self.egl_surface, self.egl_context, self.egl.as_ref())
        {
            let _ = egl
                .egl
                .make_current(egl.display, Some(es), Some(es), Some(ec));
        }
        let Some(r) = self.renderer.as_mut() else {
            return;
        };
        match r.start_shader_transition(&src, Some(2.0)) {
            Ok(()) => {
                log::info!("preview: shader transition: {prev_name} → {next_name}");
                self.active_shader = next_name.clone();
                if let Some(win) = &self.window {
                    win.set_title(format!("hyprsaver preview — {next_name}"));
                }
            }
            Err(e) => {
                log::warn!("preview: start_shader_transition failed: {e:#}");
            }
        }
    }

    /// Cycle to the previous (-1) or next (+1) shader in the sorted list
    /// and apply it immediately (no ▶ Preview button needed).
    fn cycle_shader(&mut self, direction: i32) {
        let mut shader_list: Vec<String> = self
            .shader_manager
            .list()
            .iter()
            .map(|s| s.to_string())
            .collect();
        shader_list.sort();
        if shader_list.is_empty() {
            return;
        }
        let current_idx = shader_list
            .iter()
            .position(|s| s == &self.active_shader)
            .unwrap_or(0) as i32;
        let n = shader_list.len() as i32;
        let next_idx = ((current_idx + direction) % n + n) % n;
        let next_name = shader_list[next_idx as usize].clone();

        if let Some(src) = self.shader_manager.get_compiled(&next_name) {
            let src = src.to_string();
            if let Some(r) = self.renderer.as_mut() {
                if r.load_shader(&src).is_ok() {
                    self.active_shader = next_name.clone();
                    if let Some(ref mut bundle) = self.egui_bundle {
                        bundle.state.selected_shader = next_name.clone();
                        bundle.state.status_message = format!("Loaded '{next_name}'");
                    }
                    if let Some(win) = &self.window {
                        win.set_title(format!("hyprsaver preview — {next_name}"));
                    }
                    log::info!("preview: cycled to shader '{next_name}'");
                }
            }
        }
    }

    /// Cycle to the previous (-1) or next (+1) palette in the sorted list
    /// and apply it immediately.
    fn cycle_palette(&mut self, direction: i32) {
        let mut palette_list: Vec<String> = self
            .palette_manager
            .list()
            .iter()
            .map(|p| p.to_string())
            .collect();
        palette_list.sort();
        if palette_list.is_empty() {
            return;
        }
        let current_idx = palette_list
            .iter()
            .position(|p| p == &self.active_palette)
            .unwrap_or(0) as i32;
        let n = palette_list.len() as i32;
        let next_idx = ((current_idx + direction) % n + n) % n;
        let next_name = palette_list[next_idx as usize].clone();

        if let Some(palette) = self.palette_manager.get(&next_name).cloned() {
            self.active_palette = next_name.clone();
            if let Some(r) = self.renderer.as_mut() {
                r.set_palette(&palette).ok();
            }
            if let Some(ref mut bundle) = self.egui_bundle {
                bundle.state.selected_palette = next_name.clone();
                bundle.state.status_message = format!("Palette '{next_name}'");
            }
            log::info!("preview: cycled to palette '{next_name}'");
        }
    }

    /// Render one pending thumbnail with the current EGL context, then let
    /// egui own the pixels. Failed shaders are retried after source changes.
    fn prepare_thumbnail(&mut self) {
        if self.thumbnails_palette.as_deref() != Some(&self.active_palette) {
            self.thumbnails_palette = Some(self.active_palette.clone());
            self.thumbnail_textures.clear();
            self.pending_thumbnails = self
                .shader_manager
                .list()
                .into_iter()
                .map(str::to_owned)
                .collect();
        }

        let (Some(bundle), Some(renderer)) = (&self.egui_bundle, &mut self.renderer) else {
            return;
        };
        let Some(name) = self.pending_thumbnails.pop_first() else {
            return;
        };
        if let Some(pixels) = self
            .shader_manager
            .get_compiled(&name)
            .and_then(|source| renderer.render_thumbnail(source, 2.0))
        {
            let image = egui::ColorImage::from_rgba_unmultiplied([64, 64], &pixels);
            let handle = bundle.ctx.load_texture(
                format!("thumb_{name}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.thumbnail_textures.insert(name, handle);
        }
    }

    /// Handle a force-reload of the current shader (R key).
    fn reload_current_shader(&mut self) {
        let name = self.active_shader.clone();
        if let Err(e) = self.shader_manager.reload_shader(&name) {
            log::warn!("preview: shader reload failed for '{name}': {e:#}");
            return;
        }
        if let Some(src) = self.shader_manager.get_compiled(&name) {
            let src = src.to_string();
            if let Some(r) = self.renderer.as_mut() {
                match r.load_shader(&src) {
                    Ok(()) => log::info!("preview: reloaded shader '{name}'"),
                    Err(e) => log::warn!("preview: shader compile error: {e:#}"),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Run the preview window event loop. Blocks until the window is closed.
pub fn run(
    config: Config,
    config_path: PathBuf,
    shader_manager: ShaderManager,
    palette_manager: PaletteManager,
    signal_flag: Arc<AtomicBool>,
    shader_override: Option<&str>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland display; is WAYLAND_DISPLAY set?")?;

    let (globals, event_queue) =
        registry_queue_init(&conn).context("failed to enumerate Wayland globals")?;
    let qh: QueueHandle<PreviewState> = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor not available")?;
    let xdg_shell = XdgShell::bind(&globals, &qh)
        .context("xdg_wm_base not available; is a desktop compositor running?")?;
    let seat_state = SeatState::new(&globals, &qh);
    let output_state = OutputState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);

    // Resolve shader name (CLI override → config → "oscilloscope" fallback).
    let active_shader = resolve_shader(&config, &shader_manager, shader_override);
    let active_palette = resolve_palette(&config, &palette_manager);

    log::info!(
        "preview: shader='{}' palette='{}'",
        active_shader,
        active_palette
    );

    // Initialise EGL.
    let display_ptr = conn.backend().display_ptr() as *mut std::ffi::c_void;
    let egl = match EglState::new(display_ptr) {
        Ok(e) => {
            log::info!("preview: EGL initialised");
            Some(e)
        }
        Err(e) => {
            log::error!("preview: EGL init failed: {e:#}");
            None
        }
    };

    // Create the xdg-toplevel window.
    let wl_surf = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(wl_surf, WindowDecorations::ServerDefault, &qh);
    window.set_title(format!("hyprsaver preview — {active_shader}"));
    window.set_app_id("hyprsaver");
    window.set_min_size(Some((PANEL_WIDTH + 400, 300)));
    // Commit to request the initial configure from the compositor.
    window.wl_surface().commit();

    // Use config-persisted window size, or 1280×720 default.
    let initial_w = config.general.preview_width.max(PANEL_WIDTH + 200);
    let initial_h = config.general.preview_height.max(300);

    let now = Instant::now();
    let mut state = PreviewState {
        config_path,
        initial_palette: active_palette.clone(),
        registry_state,
        compositor_state: compositor,
        xdg_shell,
        seat_state,
        output_state,
        window: Some(window),
        width: initial_w,
        height: initial_h,
        scale_factor: 1,
        configured: false,
        wl_egl_window: None,
        egl_surface: None,
        egl_context: None,
        renderer: None,
        running: true,
        force_reload: false,
        start_time: now,
        config,
        shader_manager,
        palette_manager,
        active_shader: active_shader.clone(),
        active_palette: active_palette.clone(),
        egl,
        keyboard: None,
        pointer: None,
        signal_flag,
        egui_bundle: None,
        cursor_pos: (0.0, 0.0),
        egui_events: Vec::new(),
        modifiers: egui::Modifiers::default(),
        paused: false,
        pause_time_offset: 0.0,
        unpause_instant: now,
        fps_frame_count: 0,
        fps_last_sample: now,
        fps_display: 0.0,
        pending_thumbnails: BTreeSet::new(),
        thumbnail_textures: std::collections::HashMap::new(),
        thumbnails_palette: None,
    };

    // Calloop event loop.
    let fps = state.config.general.fps.max(1);
    let frame_ms = 1000u64 / fps as u64;

    let mut event_loop: EventLoop<PreviewState> =
        EventLoop::try_new().context("failed to create calloop EventLoop")?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| anyhow::anyhow!("failed to insert WaylandSource: {e}"))?;

    // Render timer — fires every frame_ms milliseconds.
    let render_timer = calloop::timer::Timer::from_duration(Duration::from_millis(frame_ms));
    loop_handle
        .insert_source(render_timer, move |_, _, state: &mut PreviewState| {
            // Check signal flag (SIGTERM/SIGINT).
            if !state.signal_flag.load(Ordering::Relaxed) {
                state.running = false;
                return calloop::timer::TimeoutAction::Drop;
            }

            // Hot-reload: changes detected by the filesystem watcher.
            let reloaded = state.shader_manager.poll_changes();
            for name in &reloaded {
                state.pending_thumbnails.insert(name.clone());
                if *name == state.active_shader {
                    if let Some(src) = state.shader_manager.get_compiled(name) {
                        let src = src.to_string();
                        if let Some(r) = state.renderer.as_mut() {
                            match r.load_shader(&src) {
                                Ok(()) => log::info!("preview: hot-reloaded shader '{name}'"),
                                Err(e) => log::warn!("preview: hot-reload compile error: {e:#}"),
                            }
                        }
                    }
                }
            }

            // R key: force-reload from disk.
            if state.force_reload {
                state.force_reload = false;
                state.reload_current_shader();
            }

            // Advance palette cross-fade transition.
            let now = Instant::now();
            let was_transitioning = state.palette_manager.next_palette().is_some();
            let blend = state.palette_manager.advance_transition(now);
            let just_completed =
                was_transitioning && state.palette_manager.next_palette().is_none();
            if let Some(r) = state.renderer.as_mut() {
                r.set_blend(if blend > 0.0 { blend } else { 0.0 });
            }
            // When the crossfade finishes, commit palette A to the new value
            // so the renderer switches back to single-palette mode cleanly.
            if just_completed {
                if let Some(entry) = state.palette_manager.current_palette().cloned() {
                    if let Some(r) = state.renderer.as_mut() {
                        r.set_palette(&entry).ok();
                    }
                }
            }

            // Render if configured.
            if state.configured {
                let egl_ptr = state.egl.as_ref().map(|e| e as *const EglState);
                if let Some(egl_ptr) = egl_ptr {
                    // SAFETY: egl lives as long as PreviewState.
                    state.render_frame(unsafe { &*egl_ptr });
                }
            }

            calloop::timer::TimeoutAction::ToDuration(Duration::from_millis(frame_ms))
        })
        .map_err(|e| anyhow::anyhow!("failed to insert render timer: {e}"))?;

    log::info!("preview: entering event loop");
    loop {
        event_loop
            .dispatch(Some(Duration::from_millis(frame_ms)), &mut state)
            .context("event loop dispatch error")?;

        if !state.signal_flag.load(Ordering::Relaxed) {
            state.running = false;
        }

        if !state.running {
            log::info!("preview: exiting (running=false)");
            break;
        }
    }

    // Persist last-used window size into config file for next launch.
    if let Err(error) =
        preview_config::save_window_size(&state.config_path, state.width, state.height)
    {
        log::warn!("preview: failed to save window size: {error:#}");
    }

    // Cleanup — use raw pointer to avoid simultaneous borrow of state.egl and state (mut).
    if let Some(egl_ptr) = state.egl.as_ref().map(|e| e as *const EglState) {
        // SAFETY: egl lives as long as state; we just split the borrow.
        state.destroy_gl(unsafe { &*egl_ptr });
        unsafe { (*egl_ptr).egl.terminate((*egl_ptr).display).ok() };
    }

    log::info!("preview: event loop exited");
    Ok(())
}

// ---------------------------------------------------------------------------
// Shader / palette resolution
// ---------------------------------------------------------------------------

fn resolve_shader(
    config: &Config,
    shader_manager: &ShaderManager,
    override_name: Option<&str>,
) -> String {
    let name = override_name.unwrap_or(&config.general.shader);
    match name {
        "random" => shader_manager.random().0.to_string(),
        n => {
            if shader_manager.get(n).is_some() {
                n.to_string()
            } else if let Some(replacement) = crate::shaders::resolve_shader_alias(n) {
                // Graceful alias for shaders renamed across releases.
                replacement.to_string()
            } else {
                log::warn!("preview: unknown shader '{n}', falling back to oscilloscope");
                shader_manager
                    .get("oscilloscope")
                    .map(|_| "oscilloscope".to_string())
                    .unwrap_or_else(|| {
                        shader_manager
                            .list()
                            .first()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "oscilloscope".to_string())
                    })
            }
        }
    }
}

// `handle_cycle = false`: the preview deliberately starts on a concrete
// palette ("cycle" falls through to the rainbow fallback).
fn resolve_palette(config: &Config, palette_manager: &PaletteManager) -> String {
    crate::palette::resolve_palette_name(&config.general.palette, palette_manager, false)
}

// ---------------------------------------------------------------------------
// SCTK delegate implementations
// ---------------------------------------------------------------------------

impl CompositorHandler for PreviewState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        self.scale_factor = new_factor;
        if self.configured {
            if let Some(egl) = &self.egl {
                let egl_ptr = egl as *const EglState;
                self.resize_gl(unsafe { &*egl_ptr });
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for PreviewState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl WindowHandler for PreviewState {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _window: &Window) {
        log::info!("preview: window close requested by compositor");
        self.running = false;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let (new_w, new_h) = configure.new_size;
        // Use compositor suggestion but enforce minimum width for the panel.
        let default_w = self.config.general.preview_width.max(PANEL_WIDTH + 200);
        let default_h = self.config.general.preview_height.max(300);
        let w = new_w
            .map(|v| v.get())
            .unwrap_or(default_w)
            .max(PANEL_WIDTH + 200);
        let h = new_h.map(|v| v.get()).unwrap_or(default_h);

        let was_configured = self.configured;
        self.width = w;
        self.height = h;

        if !was_configured {
            self.configured = true;

            if let Some(egl) = &self.egl {
                let egl_ptr = egl as *const EglState;

                let palette = self
                    .palette_manager
                    .get(&self.active_palette)
                    .cloned()
                    .unwrap_or_default();
                let shader_compiled = self
                    .shader_manager
                    .get_compiled(&self.active_shader)
                    .unwrap_or(crate::shaders::BUILTIN_JULIA)
                    .to_string();

                use wayland_client::Proxy as _;
                let surface_id = window.wl_surface().id();

                if let Err(e) =
                    self.init_gl(unsafe { &*egl_ptr }, surface_id, &shader_compiled, &palette)
                {
                    log::error!("preview: GL init failed: {e:#}");
                } else {
                    log::info!("preview: GL context initialised ({}x{})", w, h);
                }
            }
        } else {
            // Resize existing GL surface.
            if let Some(egl) = &self.egl {
                let egl_ptr = egl as *const EglState;
                self.resize_gl(unsafe { &*egl_ptr });
            }
        }

        // Commit to apply the configure state.
        window.wl_surface().commit();
    }
}

impl SeatHandler for PreviewState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(kb) => self.keyboard = Some(kb),
                Err(e) => log::warn!("preview: failed to get keyboard: {e:?}"),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(ptr) => self.pointer = Some(ptr),
                Err(e) => log::warn!("preview: failed to get pointer: {e:?}"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl KeyboardHandler for PreviewState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if self.modifiers.ctrl && matches!(event.keysym, Keysym::s | Keysym::S) {
            if let Some(bundle) = &mut self.egui_bundle {
                if bundle.state.active_tab == PreviewTab::Preview {
                    bundle.state.save_config_requested = true;
                    return;
                }
            }
        }
        // Forward to egui when a text field or widget has keyboard focus.
        let wants_kb = self
            .egui_bundle
            .as_ref()
            .map(|b| b.ctx.wants_keyboard_input())
            .unwrap_or(false);
        if wants_kb
            || (self.egui_bundle.is_some()
                && matches!(event.keysym, Keysym::Tab | Keysym::ISO_Left_Tab))
        {
            if let Some(key) = keysym_to_egui(event.keysym) {
                self.egui_events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: self.modifiers,
                });
            }
            if let Some(utf8) = event.utf8 {
                if !utf8.is_empty() && !utf8.chars().any(|c| c.is_control()) {
                    self.egui_events.push(egui::Event::Text(utf8));
                }
            }
        }

        // App-level shortcuts — only fire when egui doesn't want keyboard.
        if !(wants_kb || self.modifiers.ctrl || self.modifiers.alt) {
            match event.keysym {
                Keysym::q | Keysym::Q | Keysym::Escape => {
                    log::info!("preview: quit key pressed");
                    self.running = false;
                }
                Keysym::space => {
                    // Pause / resume animation
                    if self.paused {
                        self.unpause_instant = Instant::now();
                        self.paused = false;
                        log::info!("preview: animation resumed");
                    } else {
                        self.pause_time_offset += self.unpause_instant.elapsed().as_secs_f32();
                        self.paused = true;
                        log::info!("preview: animation paused");
                    }
                }
                Keysym::Left => {
                    self.cycle_shader(-1);
                }
                Keysym::Right => {
                    self.cycle_shader(1);
                }
                Keysym::Up => {
                    self.cycle_palette(-1);
                }
                Keysym::Down => {
                    self.cycle_palette(1);
                }
                Keysym::r | Keysym::R => {
                    log::info!("preview: time reset");
                    self.pause_time_offset = 0.0;
                    self.unpause_instant = Instant::now();
                    if let Some(r) = self.renderer.as_mut() {
                        r.reset_time();
                    }
                }
                Keysym::f | Keysym::F => {
                    if let Some(ref mut bundle) = self.egui_bundle {
                        bundle.state.fullscreen_mode = !bundle.state.fullscreen_mode;
                        log::info!("preview: fullscreen={}", bundle.state.fullscreen_mode);
                    }
                }
                Keysym::t | Keysym::T => {
                    log::info!("preview: transition key pressed");
                    self.trigger_debug_transition();
                }
                Keysym::i | Keysym::I => {
                    if let Some(ref mut bundle) = self.egui_bundle {
                        bundle.state.show_fps = !bundle.state.show_fps;
                        log::info!("preview: show_fps={}", bundle.state.show_fps);
                    }
                }
                _ => {}
            }
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if self.egui_bundle.is_some() {
            if let Some(key) = keysym_to_egui(event.keysym) {
                self.egui_events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: self.modifiers,
                });
            }
        }
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _layout: u32,
    ) {
        self.modifiers = egui::Modifiers {
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            mac_cmd: false,
            command: modifiers.ctrl,
        };
    }
}

impl PointerHandler for PreviewState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        // Route mouse events to egui only when the cursor is in the panel area.
        let panel_visible = !self
            .egui_bundle
            .as_ref()
            .map(|b| b.state.panel_collapsed || b.state.fullscreen_mode)
            .unwrap_or(false);
        let panel_left = if panel_visible {
            self.width as f32 - PANEL_WIDTH as f32
        } else {
            self.width as f32 // panel off-screen, all events go to shader area
        };

        for event in events {
            match event.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    let (x, y) = event.position;
                    self.cursor_pos = (x as f32, y as f32);
                    if x as f32 >= panel_left {
                        self.egui_events
                            .push(egui::Event::PointerMoved(egui::Pos2::new(
                                x as f32, y as f32,
                            )));
                    } else {
                        // Cursor moved into shader area — let egui know it's gone.
                        self.egui_events.push(egui::Event::PointerGone);
                    }
                }
                PointerEventKind::Press { button, .. }
                | PointerEventKind::Release { button, .. }
                    if event.position.0 as f32 >= panel_left =>
                {
                    if let Some(button) = linux_btn_to_egui(button) {
                        self.egui_events.push(egui::Event::PointerButton {
                            pos: egui::Pos2::new(event.position.0 as f32, event.position.1 as f32),
                            button,
                            pressed: matches!(event.kind, PointerEventKind::Press { .. }),
                            modifiers: self.modifiers,
                        });
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.egui_events.push(egui::Event::PointerGone);
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    // Forward scroll events to egui regardless of cursor position
                    // so that dropdowns and scroll areas inside the panel respond
                    // to the mouse wheel.
                    //
                    // egui convention: positive delta = content moves in that direction
                    // (positive Y = content moves down). Wayland sends positive axis
                    // values for "scroll down" (content should move up), so we negate.
                    //
                    // Prefer discrete steps (line units); fall back to the continuous
                    // absolute pixel value when discrete is unavailable (e.g. touchpad).
                    let (dx, x_unit) = if !horizontal.is_none() {
                        if horizontal.discrete != 0 {
                            (-(horizontal.discrete as f32), egui::MouseWheelUnit::Line)
                        } else {
                            (-(horizontal.absolute as f32), egui::MouseWheelUnit::Point)
                        }
                    } else {
                        (0.0, egui::MouseWheelUnit::Point)
                    };
                    let (dy, y_unit) = if !vertical.is_none() {
                        if vertical.discrete != 0 {
                            (-(vertical.discrete as f32), egui::MouseWheelUnit::Line)
                        } else {
                            (-(vertical.absolute as f32), egui::MouseWheelUnit::Point)
                        }
                    } else {
                        (0.0, egui::MouseWheelUnit::Point)
                    };
                    if dx != 0.0 || dy != 0.0 {
                        // Pick the most informative unit (Line > Point).
                        let unit = if x_unit == egui::MouseWheelUnit::Line
                            || y_unit == egui::MouseWheelUnit::Line
                        {
                            egui::MouseWheelUnit::Line
                        } else {
                            egui::MouseWheelUnit::Point
                        };
                        self.egui_events.push(egui::Event::MouseWheel {
                            unit,
                            delta: egui::vec2(dx, dy),
                            modifiers: egui::Modifiers::default(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

impl ProvidesRegistryState for PreviewState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ---------------------------------------------------------------------------
// egui panel drawing (free function — no access to PreviewState)
// ---------------------------------------------------------------------------

fn draw_panel(
    ctx: &egui::Context,
    state: &mut PreviewPanelState,
    shader_list: &[String],
    palette_list: &[String],
    cosine_palettes: &std::collections::BTreeMap<String, Palette>,
    palette_gradients: &std::collections::HashMap<String, Vec<egui::Color32>>,
    thumbnail_textures: &mut std::collections::HashMap<String, egui::TextureHandle>,
) {
    egui::SidePanel::right("control_panel")
        .exact_width(PANEL_WIDTH as f32)
        .resizable(false)
        .show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("hyprsaver");
            ui.add_space(2.0);
            ui.separator();

            let tab_w = (ui.available_width() - ui.spacing().item_spacing.x * 2.0) / 3.0;
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (PreviewTab::Preview, "Preview"),
                    (PreviewTab::Playlists, "Playlists"),
                    (PreviewTab::PaletteEditor, "Palette"),
                ] {
                    let selected = state.active_tab == tab;
                    let accent = crate::preview_style::action_accent(ui);
                    let label = if selected {
                        egui::RichText::new(label).color(crate::preview_style::on_color(accent))
                    } else {
                        egui::RichText::new(label)
                    };
                    let button = egui::Button::new(label)
                        .rounding(4.0)
                        .min_size(egui::vec2(tab_w, 26.0));
                    let response = ui.add(if selected {
                        button.fill(accent)
                    } else {
                        button
                    });
                    crate::preview_style::focus_ring(ui, &response);
                    if response.clicked() {
                        state.active_tab = tab;
                    }
                }
            });
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(6.0);

            match state.active_tab {
                PreviewTab::Preview => {
                    draw_preview_tab(
                        ui,
                        state,
                        shader_list,
                        palette_list,
                        palette_gradients,
                        thumbnail_textures,
                    );
                }
                PreviewTab::Playlists => {
                    draw_playlists_tab(
                        ui,
                        state,
                        shader_list,
                        palette_list,
                        palette_gradients,
                        thumbnail_textures,
                    );
                }
                PreviewTab::PaletteEditor => {
                    draw_palette_editor_tab(ui, state, cosine_palettes, palette_gradients);
                }
            }
        });
}

/// Draw a compact 50×body_height gradient swatch for a palette dropdown entry.
///
/// Paints `colors.len()` vertical strips side-by-side across a 50 px wide rect
/// allocated at the current cursor position. When `colors` is `None` (palette
/// not found in the map) nothing is allocated so the row degrades gracefully.
fn draw_palette_swatch(ui: &mut egui::Ui, colors: Option<&[egui::Color32]>) {
    let Some(colors) = colors else { return };
    let text_h = ui.text_style_height(&egui::TextStyle::Body);
    let swatch_w = 50.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(swatch_w, text_h), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let n = colors.len() as f32;
        let step_w = swatch_w / n;
        let painter = ui.painter();
        for (i, &color) in colors.iter().enumerate() {
            let x0 = rect.left() + i as f32 * step_w;
            // Overlap by half a pixel so no seam shows at fractional widths.
            let x1 = x0 + step_w + 0.5;
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())),
                0.0,
                color,
            );
        }
    }
}

/// Paint a gradient swatch into an already-allocated `rect` using a `Painter`.
///
/// Used by full-row dropdown items where space is pre-allocated with
/// `allocate_exact_size` so the swatch does not need to allocate its own rect.
fn draw_palette_swatch_in_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    colors: Option<&[egui::Color32]>,
) {
    let Some(colors) = colors else { return };
    if colors.is_empty() {
        return;
    }
    let n = colors.len() as f32;
    let step_w = rect.width() / n;
    for (i, &color) in colors.iter().enumerate() {
        let x0 = rect.left() + i as f32 * step_w;
        let x1 = x0 + step_w + 0.5;
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())),
            0.0,
            color,
        );
    }
}

/// Render gradient-swatch dropdown rows for a palette picker inside a `show_ui` callback.
///
/// Renders one row per name: left-aligned text label + right-aligned 50 px gradient
/// swatch. Highlights the currently-selected row. Updates `*selected` when a row
/// is clicked. Intended to be called inside a `ComboBox::show_ui` → `ScrollArea`
/// chain where the ComboBox width and `set_min_width` are set by the caller.
fn palette_combo_rows(
    ui: &mut egui::Ui,
    names: &[String],
    selected: &mut String,
    palette_gradients: &std::collections::HashMap<String, Vec<egui::Color32>>,
) {
    for name in names {
        let row_h = 24.0;
        let is_selected = *selected == *name;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_h),
            egui::Sense::click(),
        );
        let bg = if is_selected {
            ui.visuals().selection.bg_fill
        } else if response.hovered() {
            ui.visuals().widgets.hovered.weak_bg_fill
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 2.0, bg);
        }
        let text_color = if is_selected {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        ui.painter().text(
            rect.left_center() + egui::vec2(6.0, 0.0),
            egui::Align2::LEFT_CENTER,
            name,
            egui::TextStyle::Body.resolve(ui.style()),
            text_color,
        );
        let swatch_w = 50.0;
        let swatch_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - swatch_w - 4.0, rect.top() + 2.0),
            egui::vec2(swatch_w, row_h - 4.0),
        );
        draw_palette_swatch_in_rect(
            ui.painter(),
            swatch_rect,
            palette_gradients.get(name.as_str()).map(Vec::as_slice),
        );
        if response.clicked() {
            *selected = name.clone();
        }
    }
}

/// Render thumbnail dropdown rows for a shader picker inside a `show_ui` callback.
///
/// Mirrors [`palette_combo_rows`]: one row per name with a left-aligned text
/// label and a right-aligned 28 px shader thumbnail. Highlights the
/// currently-selected row. Updates `*selected` when a row is clicked.
fn shader_combo_rows(
    ui: &mut egui::Ui,
    names: &[String],
    selected: &mut String,
    thumbnail_textures: &std::collections::HashMap<String, egui::TextureHandle>,
) {
    for name in names {
        let row_h = 34.0;
        let is_selected = *selected == *name;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_h),
            egui::Sense::click(),
        );
        // Background highlight
        let bg = if is_selected {
            ui.visuals().selection.bg_fill
        } else if response.hovered() {
            ui.visuals().widgets.hovered.weak_bg_fill
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 2.0, bg);
        }
        // Text label — left aligned
        let text_color = if is_selected {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        ui.painter().text(
            rect.left_center() + egui::vec2(6.0, 0.0),
            egui::Align2::LEFT_CENTER,
            name,
            egui::TextStyle::Body.resolve(ui.style()),
            text_color,
        );
        // Thumbnail — right edge
        if let Some(tex) = thumbnail_textures.get(name.as_str()) {
            let img_size = 28.0;
            let img_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.right() - img_size - 4.0,
                    rect.center().y - img_size / 2.0,
                ),
                egui::vec2(img_size, img_size),
            );
            ui.painter().image(
                tex.id(),
                img_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        if response.clicked() {
            *selected = name.clone();
        }
    }
}

/// Contents of the "Preview" tab — organized with collapsible sections.
fn draw_preview_tab(
    ui: &mut egui::Ui,
    state: &mut PreviewPanelState,
    shader_list: &[String],
    palette_list: &[String],
    palette_gradients: &std::collections::HashMap<String, Vec<egui::Color32>>,
    thumbnail_textures: &mut std::collections::HashMap<String, egui::TextureHandle>,
) {
    egui::ScrollArea::vertical()
        .id_salt("preview_tab_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let avail_w = ui.available_width();

            // ── Shader section ─────────────────────────────────────────
            egui::CollapsingHeader::new(egui::RichText::new("Shader").strong())
                .default_open(true)
                .show(ui, |ui| {
                    let combo_w = avail_w - 12.0;
                    egui::ComboBox::from_id_salt("shader_combo")
                        .width(combo_w)
                        .selected_text(&state.selected_shader)
                        .show_ui(ui, |ui| {
                            ui.set_min_width(combo_w);
                            egui::ScrollArea::vertical()
                                .max_height(300.0)
                                .show(ui, |ui| {
                                    ui.set_min_width(combo_w);
                                    shader_combo_rows(
                                        ui,
                                        shader_list,
                                        &mut state.selected_shader,
                                        thumbnail_textures,
                                    );
                                });
                        });

                    ui.add_space(4.0);
                    ui.label(format!("Speed  {:.2}×", state.speed));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Slider::new(&mut state.speed, 0.1_f32..=3.0)
                                .step_by(0.05f64)
                                .show_value(false),
                        );
                        if ui
                            .add(egui::Button::new("↺").min_size(egui::Vec2::new(24.0, 0.0)))
                            .on_hover_text("Reset to default")
                            .clicked()
                        {
                            state.speed = 1.0;
                        }
                    });

                    ui.add_space(4.0);
                    if ui
                        .add(
                            egui::Button::new("⟳ Test Transition")
                                .min_size(egui::Vec2::new(avail_w - 12.0, 22.0)),
                        )
                        .on_hover_text("Preview a 2-second crossfade to a random shader")
                        .clicked()
                    {
                        state.test_transition_requested = true;
                    }
                });

            ui.add_space(4.0);

            // ── Palette section ────────────────────────────────────────
            egui::CollapsingHeader::new(egui::RichText::new("Palette").strong())
                .default_open(true)
                .show(ui, |ui| {
                    let combo_w = avail_w - 12.0;
                    egui::ComboBox::from_id_salt("palette_combo")
                        .width(combo_w)
                        .selected_text(&state.selected_palette)
                        .show_ui(ui, |ui| {
                            ui.set_min_width(combo_w);
                            egui::ScrollArea::vertical()
                                .max_height(300.0)
                                .show(ui, |ui| {
                                    ui.set_min_width(combo_w);
                                    palette_combo_rows(
                                        ui,
                                        palette_list,
                                        &mut state.selected_palette,
                                        palette_gradients,
                                    );
                                });
                        });

                    ui.add_space(4.0);
                    ui.label(format!(
                        "Transition  {:.1}s",
                        state.palette_transition_speed
                    ));
                    ui.add(
                        egui::Slider::new(&mut state.palette_transition_speed, 0.0_f32..=5.0)
                            .step_by(0.1f64)
                            .show_value(false),
                    );

                    ui.add_space(4.0);
                    if ui
                        .add(
                            egui::Button::new("⟳ Test Palette Transition")
                                .min_size(egui::Vec2::new(avail_w - 12.0, 22.0)),
                        )
                        .on_hover_text("Preview a crossfade to the next palette")
                        .clicked()
                    {
                        state.palette_editor.test_palette_transition_requested = true;
                    }
                });

            ui.add_space(10.0);

            // ── Action buttons ─────────────────────────────────────────
            let accent = crate::preview_style::action_accent(ui);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Preview")
                            .color(crate::preview_style::on_color(accent)),
                    )
                    .fill(accent)
                    .min_size(egui::Vec2::new(avail_w - 8.0, 32.0)),
                )
                .clicked()
            {
                state.preview_requested = true;
            }

            ui.add_space(8.0);
            if !state.status_message.is_empty() {
                ui.label(
                    egui::RichText::new(&state.status_message)
                        .small()
                        .color(egui::Color32::from_gray(160)),
                );
            }

            ui.add_space(8.0);
            let save_accent = accent;
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Save Config")
                            .color(crate::preview_style::on_color(save_accent)),
                    )
                    .fill(save_accent)
                    .min_size(egui::Vec2::new(avail_w - 8.0, 28.0)),
                )
                .on_hover_text("Write current shader/palette/speed to hyprsaver.toml")
                .clicked()
            {
                state.save_config_requested = true;
            }

            // "Saved ✓" toast — visible for ~2s after a successful save.
            if let Some(until) = state.save_config_toast_until {
                if Instant::now() < until {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Saved ✓")
                            .small()
                            .strong()
                            .color(egui::Color32::from_rgb(0x5e, 0xd0, 0x90)),
                    );
                } else {
                    state.save_config_toast_until = None;
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Keyboard shortcuts").small().strong());
            ui.label(
                egui::RichText::new(
                    "Space       pause/resume\n\
                     ←/→         prev/next shader\n\
                     ↑/↓         prev/next palette\n\
                     R           reset time\n\
                     F           toggle fullscreen\n\
                     I           toggle FPS counter\n\
                     Esc         exit",
                )
                .small()
                .monospace(),
            );
        });
}

/// Contents of the "Playlists" editor tab.
fn draw_playlists_tab(
    ui: &mut egui::Ui,
    state: &mut PreviewPanelState,
    shader_list: &[String],
    palette_list: &[String],
    palette_gradients: &std::collections::HashMap<String, Vec<egui::Color32>>,
    thumbnail_textures: &mut std::collections::HashMap<String, egui::TextureHandle>,
) {
    let avail_w = ui.available_width();

    // ── Sub-tab bar ──────────────────────────────────────────────────
    // Two equal-width buttons spanning the full panel width with larger,
    // centred text so the sub-tabs read as a proper tab bar.
    {
        let ed = &mut state.playlist_editor;
        ui.horizontal(|ui| {
            let tab_w = ui.available_width() / 2.0;
            let tab_h = 30.0;

            let shaders_active = ed.active_subtab == PlaylistSubTab::Shaders;
            let palettes_active = ed.active_subtab == PlaylistSubTab::Palettes;

            let r = ui
                .allocate_ui_with_layout(
                    egui::vec2(tab_w, tab_h),
                    egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                    |ui| {
                        ui.add(egui::SelectableLabel::new(
                            shaders_active,
                            egui::RichText::new("Shaders").size(16.0),
                        ))
                    },
                )
                .inner;
            if r.clicked() {
                ed.active_subtab = PlaylistSubTab::Shaders;
            }

            let r = ui
                .allocate_ui_with_layout(
                    egui::vec2(tab_w, tab_h),
                    egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                    |ui| {
                        ui.add(egui::SelectableLabel::new(
                            palettes_active,
                            egui::RichText::new("Palettes").size(16.0),
                        ))
                    },
                )
                .inner;
            if r.clicked() {
                ed.active_subtab = PlaylistSubTab::Palettes;
            }
        });
    }
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("playlists_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let ed = &mut state.playlist_editor;

            match ed.active_subtab {
                // ── Shaders sub-tab ──────────────────────────────────
                PlaylistSubTab::Shaders => {
                    // a. Playlist name field
                    ui.label(egui::RichText::new("Playlist name").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut ed.shader_playlist_name)
                            .hint_text("New Playlist")
                            .desired_width(avail_w - 4.0),
                    );
                    ui.add_space(6.0);

                    // b. Dropdown to select items to add
                    // c. Add button
                    ui.horizontal(|ui| {
                        let available: Vec<String> = shader_list
                            .iter()
                            .filter(|s| !ed.shader_items.contains(*s))
                            .cloned()
                            .collect();
                        let combo_text = if ed.add_shader_selected.is_empty() {
                            "— add —"
                        } else {
                            &ed.add_shader_selected
                        };
                        let combo_w = avail_w - 48.0;
                        egui::ComboBox::from_id_salt("add_shader_combo")
                            .width(combo_w)
                            .selected_text(combo_text)
                            .show_ui(ui, |ui| {
                                ui.set_min_width(combo_w);
                                egui::ScrollArea::vertical()
                                    .max_height(300.0)
                                    .show(ui, |ui| {
                                        ui.set_min_width(combo_w);
                                        shader_combo_rows(
                                            ui,
                                            &available,
                                            &mut ed.add_shader_selected,
                                            thumbnail_textures,
                                        );
                                    });
                            });
                        let can_add = !ed.add_shader_selected.is_empty()
                            && !ed.shader_items.contains(&ed.add_shader_selected);
                        if ui
                            .add_enabled(
                                can_add,
                                egui::Button::new("+").min_size(egui::Vec2::new(28.0, 0.0)),
                            )
                            .clicked()
                        {
                            ed.shader_items.push(ed.add_shader_selected.clone());
                            ed.add_shader_selected.clear();
                        }
                    });

                    ui.add_space(4.0);

                    // d. Delete button — above list so its position stays fixed
                    //    as items are removed (prevents the button jumping up).
                    if ui
                        .add_enabled(
                            ed.selected_shader_idx.is_some(),
                            egui::Button::new("− Remove selected")
                                .min_size(egui::Vec2::new(avail_w, 0.0)),
                        )
                        .clicked()
                    {
                        if let Some(idx) = ed.selected_shader_idx {
                            if idx < ed.shader_items.len() {
                                ed.shader_items.remove(idx);
                                ed.selected_shader_idx = if ed.shader_items.is_empty() {
                                    None
                                } else {
                                    Some(idx.min(ed.shader_items.len() - 1))
                                };
                            }
                        }
                    }

                    ui.add_space(4.0);

                    // e. Scrollable list of current playlist entries
                    egui::ScrollArea::vertical()
                        .id_salt("shader_list_scroll")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            draw_reorderable_list(
                                ui,
                                &mut ed.shader_items,
                                &mut ed.selected_shader_idx,
                                &mut ed.shader_drag_src,
                                &mut ed.shader_drag_tgt,
                            );
                        });
                }

                // ── Palettes sub-tab ─────────────────────────────────
                PlaylistSubTab::Palettes => {
                    // a. Playlist name field
                    ui.label(egui::RichText::new("Playlist name").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut ed.palette_playlist_name)
                            .hint_text("New Playlist")
                            .desired_width(avail_w - 4.0),
                    );
                    ui.add_space(6.0);

                    // b. Dropdown to select items to add
                    // c. Add button
                    ui.horizontal(|ui| {
                        let available: Vec<String> = palette_list
                            .iter()
                            .filter(|s| !ed.palette_items.contains(*s))
                            .cloned()
                            .collect();
                        let combo_text = if ed.add_palette_selected.is_empty() {
                            "— add —"
                        } else {
                            &ed.add_palette_selected
                        };
                        let combo_w = avail_w - 48.0;
                        egui::ComboBox::from_id_salt("add_palette_combo")
                            .width(combo_w)
                            .selected_text(combo_text)
                            .show_ui(ui, |ui| {
                                ui.set_min_width(combo_w);
                                egui::ScrollArea::vertical()
                                    .max_height(300.0)
                                    .show(ui, |ui| {
                                        ui.set_min_width(combo_w);
                                        palette_combo_rows(
                                            ui,
                                            &available,
                                            &mut ed.add_palette_selected,
                                            palette_gradients,
                                        );
                                    });
                            });
                        let can_add = !ed.add_palette_selected.is_empty()
                            && !ed.palette_items.contains(&ed.add_palette_selected);
                        if ui
                            .add_enabled(
                                can_add,
                                egui::Button::new("+").min_size(egui::Vec2::new(28.0, 0.0)),
                            )
                            .clicked()
                        {
                            ed.palette_items.push(ed.add_palette_selected.clone());
                            ed.add_palette_selected.clear();
                        }
                    });

                    ui.add_space(4.0);

                    // d. Delete button — above list so its position stays fixed
                    //    as items are removed (prevents the button jumping up).
                    if ui
                        .add_enabled(
                            ed.selected_palette_idx.is_some(),
                            egui::Button::new("− Remove selected")
                                .min_size(egui::Vec2::new(avail_w, 0.0)),
                        )
                        .clicked()
                    {
                        if let Some(idx) = ed.selected_palette_idx {
                            if idx < ed.palette_items.len() {
                                ed.palette_items.remove(idx);
                                ed.selected_palette_idx = if ed.palette_items.is_empty() {
                                    None
                                } else {
                                    Some(idx.min(ed.palette_items.len() - 1))
                                };
                            }
                        }
                    }

                    ui.add_space(4.0);

                    // e. Scrollable list of current playlist entries
                    egui::ScrollArea::vertical()
                        .id_salt("palette_list_scroll")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            draw_reorderable_list(
                                ui,
                                &mut ed.palette_items,
                                &mut ed.selected_palette_idx,
                                &mut ed.palette_drag_src,
                                &mut ed.palette_drag_tgt,
                            );
                        });
                }
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // ── Intervals ───────────────────────────────────────────────
            ui.horizontal(|ui| {
                ui.label("Shader interval:");
                ui.add(
                    egui::DragValue::new(&mut ed.shader_interval)
                        .range(10_u64..=3600_u64)
                        .speed(1.0)
                        .suffix(" s"),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Palette interval:");
                ui.add(
                    egui::DragValue::new(&mut ed.palette_interval)
                        .range(5_u64..=3600_u64)
                        .speed(1.0)
                        .suffix(" s"),
                );
            });

            ui.add_space(4.0);

            // ── Cycle order ─────────────────────────────────────────────
            ui.horizontal(|ui| {
                ui.label("Cycle order:");
                ui.radio_value(&mut ed.cycle_order_random, true, "Random");
                ui.radio_value(&mut ed.cycle_order_random, false, "Sequential");
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // ── Action buttons ──────────────────────────────────────────
            let accent = crate::preview_style::action_accent(ui);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Save Playlist")
                            .color(crate::preview_style::on_color(accent)),
                    )
                    .fill(accent)
                    .min_size(egui::Vec2::new(avail_w, 28.0)),
                )
                .clicked()
            {
                ed.save_requested = true;
            }

            ui.add_space(4.0);

            if ui
                .add(
                    egui::Button::new("Apply & Restart Cycle")
                        .min_size(egui::Vec2::new(avail_w, 28.0)),
                )
                .clicked()
            {
                ed.apply_requested = true;
            }

            if !ed.save_status.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&ed.save_status)
                        .small()
                        .color(egui::Color32::from_gray(160)),
                );
            }
        });
}

/// Contents of the "Palette Editor" tab.
///
/// Lays out, top-to-bottom:
/// 1. Palette selector dropdown (cosine palettes + "New Palette")
/// 2. Optional "Palette name" text field (new-palette mode only)
/// 3. Four rows of R/G/B sliders: a (center), b (amplitude), c (frequency), d (phase)
/// 4. Live gradient preview strip rendered as 256 egui rects
/// 5. Save / Reset buttons + status line
///
/// Slider changes mark `state.palette_editor.dirty = true`. The render loop
/// consumes that flag and uploads new uniform values — no shader recompile.
fn draw_palette_editor_tab(
    ui: &mut egui::Ui,
    state: &mut PreviewPanelState,
    cosine_palettes: &std::collections::BTreeMap<String, Palette>,
    palette_gradients: &std::collections::HashMap<String, Vec<egui::Color32>>,
) {
    let avail_w = ui.available_width();
    egui::ScrollArea::vertical()
        .id_salt("palette_editor_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let inherited = crate::palette_provider::ID;
            if state.has_provided_palette && state.selected_palette == inherited {
                if let Some(colors) = palette_gradients.get(inherited) {
                    ui.horizontal(|ui| {
                        ui.label(inherited);
                        draw_palette_swatch(ui, Some(colors));
                    });
                    ui.small("Edit this palette in HyprCube Appearance.");
                    ui.separator();
                }
            }
            let ed = &mut state.palette_editor;

            // ── Palette selector ────────────────────────────────────────
            ui.label(egui::RichText::new("Palette").strong().small());
            let combo_w = avail_w - 4.0;
            let prev_selection = ed.selected_name.clone();
            egui::ComboBox::from_id_salt("palette_editor_combo")
                .width(combo_w)
                .selected_text(&ed.selected_name)
                .show_ui(ui, |ui| {
                    ui.set_min_width(combo_w);
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.set_min_width(combo_w);
                            let cosine_names: Vec<String> =
                                cosine_palettes.keys().cloned().collect();
                            palette_combo_rows(
                                ui,
                                &cosine_names,
                                &mut ed.selected_name,
                                palette_gradients,
                            );
                            ui.separator();
                            ui.selectable_value(
                                &mut ed.selected_name,
                                NEW_PALETTE_SENTINEL.to_string(),
                                NEW_PALETTE_SENTINEL,
                            );
                        });
                });

            // Dropdown selection changed this frame — load the new palette
            // into the sliders and mark dirty so uniforms get pushed.
            if ed.selected_name != prev_selection {
                if ed.selected_name == NEW_PALETTE_SENTINEL {
                    let def = Palette::default();
                    ed.current = def.clone();
                    ed.original = def;
                    ed.new_name.clear();
                } else if let Some(p) = cosine_palettes.get(&ed.selected_name) {
                    ed.current = p.clone();
                    ed.original = p.clone();
                }
                ed.dirty = true;
                ed.save_status.clear();
            }

            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new("⟳ Test Palette Transition")
                        .min_size(egui::Vec2::new(avail_w - 4.0, 22.0)),
                )
                .on_hover_text("Preview a crossfade to the next palette")
                .clicked()
            {
                ed.test_palette_transition_requested = true;
            }

            ui.add_space(6.0);

            // ── New palette name field (shown only when creating new) ──
            if ed.selected_name == NEW_PALETTE_SENTINEL {
                ui.label(egui::RichText::new("New palette name").small());
                ui.add(
                    egui::TextEdit::singleline(&mut ed.new_name)
                        .hint_text("my_palette")
                        .desired_width(avail_w - 4.0),
                );
                ui.add_space(6.0);
            }

            // ── Slider rows ─────────────────────────────────────────────
            // (a: center [0,1], b: amplitude [0,1], c: frequency [0,5], d: phase [0,1])
            let label_col_w: f32 = 22.0;
            let slider_col_w: f32 = ((avail_w - label_col_w - 12.0) / 3.0).max(40.0);

            // Helper closure factored out so the four rows stay compact.
            // Returns true if any of the three sliders changed this frame.
            let row =
                |ui: &mut egui::Ui, label: &str, vals: &mut [f32; 3], range: (f32, f32)| -> bool {
                    let mut any_changed = false;
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            egui::Vec2::new(label_col_w, 18.0),
                            egui::Label::new(egui::RichText::new(label).monospace().strong()),
                        );
                        for v in vals.iter_mut() {
                            if ui
                                .add_sized(
                                    egui::Vec2::new(slider_col_w, 18.0),
                                    egui::DragValue::new(v)
                                        .range(range.0..=range.1)
                                        .speed(0.01)
                                        .fixed_decimals(2),
                                )
                                .changed()
                            {
                                any_changed = true;
                            }
                        }
                    });
                    any_changed
                };

            ui.label(egui::RichText::new("Cosine parameters").small().strong());
            ui.add_space(2.0);
            let mut changed = false;
            changed |= row(ui, "a", &mut ed.current.a, (0.0, 1.0));
            changed |= row(ui, "b", &mut ed.current.b, (0.0, 1.0));
            changed |= row(ui, "c", &mut ed.current.c, (0.0, 5.0));
            changed |= row(ui, "d", &mut ed.current.d, (0.0, 1.0));

            if changed {
                ed.dirty = true;
            }

            ui.add_space(10.0);

            // ── Gradient preview strip ─────────────────────────────────
            // Render 256 horizontally-tiled colored rects from palette(t)
            // sampled at t = i/255 for i in 0..256. Width adapts to panel.
            ui.label(egui::RichText::new("Preview").small().strong());
            ui.add_space(2.0);
            const STRIP_HEIGHT: f32 = 28.0;
            const STEPS: usize = 256;
            let (strip_rect, _) = ui.allocate_exact_size(
                egui::Vec2::new(avail_w - 4.0, STRIP_HEIGHT),
                egui::Sense::hover(),
            );
            let painter = ui.painter();
            // Frame first so overdraw by the samples gives clean edges.
            painter.rect_stroke(
                strip_rect,
                2.0,
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(80)),
            );
            let step_w = strip_rect.width() / STEPS as f32;
            for i in 0..STEPS {
                let t = i as f32 / (STEPS - 1) as f32;
                let [r, g, b] = ed.current.color_at(t);
                let color = egui::Color32::from_rgb(
                    (r * 255.0) as u8,
                    (g * 255.0) as u8,
                    (b * 255.0) as u8,
                );
                let x0 = strip_rect.left() + i as f32 * step_w;
                // Add half a pixel to x1 so adjacent rects overlap and no
                // seam shows between samples at fractional widths.
                let x1 = x0 + step_w + 0.5;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(x0, strip_rect.top() + 1.0),
                    egui::pos2(x1, strip_rect.bottom() - 1.0),
                );
                painter.rect_filled(rect, 0.0, color);
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(4.0);

            // ── Save / Reset buttons ───────────────────────────────────
            let accent = crate::preview_style::action_accent(ui);
            let is_new = ed.selected_name == NEW_PALETTE_SENTINEL;
            let save_ok = if is_new {
                !ed.new_name.trim().is_empty()
            } else {
                true
            };
            if ui
                .add_enabled(
                    save_ok,
                    egui::Button::new(
                        egui::RichText::new("Save Palette")
                            .color(crate::preview_style::on_color(accent)),
                    )
                    .fill(accent)
                    .min_size(egui::Vec2::new(avail_w - 4.0, 28.0)),
                )
                .clicked()
            {
                ed.save_requested = true;
            }

            ui.add_space(4.0);
            if ui
                .add(egui::Button::new("Reset").min_size(egui::Vec2::new(avail_w - 4.0, 24.0)))
                .clicked()
            {
                ed.reset_requested = true;
            }

            if !ed.save_status.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&ed.save_status)
                        .small()
                        .color(egui::Color32::from_gray(160)),
                );
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Tip: slider changes are applied live — no shader recompile.")
                    .small()
                    .color(egui::Color32::from_gray(120)),
            );
        });
}

/// Draw a compact drag-and-drop reorderable list.
///
/// Each item row has a `⋮` drag handle on the left and the item name on the right.
/// Click to select; drag to reorder (uses `Sense::drag()`).
/// A blue insertion-point line tracks the drop target while dragging.
///
/// All arguments are raw `&mut` to individual `PlaylistEditorState` fields so the
/// caller can split-borrow without holding a mutable ref to the whole struct.
fn draw_reorderable_list(
    ui: &mut egui::Ui,
    items: &mut Vec<String>,
    selected: &mut Option<usize>,
    drag_src: &mut Option<usize>,
    drag_tgt: &mut Option<usize>,
) {
    const ITEM_H: f32 = 22.0;

    let avail_w = ui.available_width();
    let n = items.len();

    if n == 0 {
        let (rect, _) =
            ui.allocate_exact_size(egui::Vec2::new(avail_w, ITEM_H), egui::Sense::hover());
        ui.painter().text(
            rect.left_center() + egui::vec2(8.0, 0.0),
            egui::Align2::LEFT_CENTER,
            "(empty — add items below)",
            egui::FontId::proportional(11.0),
            egui::Color32::from_gray(80),
        );
        return;
    }

    // Capture the top of the list in screen coordinates before allocating rows.
    let list_top = ui.cursor().min.y;
    let list_left = ui.cursor().min.x;

    // Compute drag insertion point from the live pointer position.
    if drag_src.is_some() {
        if let Some(ptr) = ui.ctx().pointer_hover_pos() {
            let raw = ((ptr.y - list_top) / ITEM_H).round() as i32;
            *drag_tgt = Some(raw.clamp(0, n as i32) as usize);
        }
    }

    for (i, item) in items.iter().enumerate() {
        let is_selected = *selected == Some(i);
        let is_dragging = *drag_src == Some(i);

        let (rect, resp) = ui.allocate_exact_size(
            egui::Vec2::new(avail_w, ITEM_H),
            egui::Sense::click_and_drag(),
        );

        let bg = if is_dragging {
            egui::Color32::from_rgba_unmultiplied(50, 50, 75, 180)
        } else if is_selected {
            egui::Color32::from_rgba_unmultiplied(55, 75, 135, 220)
        } else if resp.hovered() && drag_src.is_none() {
            egui::Color32::from_rgba_unmultiplied(35, 35, 65, 180)
        } else {
            egui::Color32::from_rgba_unmultiplied(22, 22, 38, 200)
        };

        let painter = ui.painter();
        painter.rect_filled(rect, 3.0, bg);

        // ⋮ drag handle indicator
        painter.text(
            rect.left_center() + egui::vec2(6.0, 0.0),
            egui::Align2::LEFT_CENTER,
            "⋮",
            egui::FontId::proportional(11.0),
            egui::Color32::from_gray(90),
        );

        // Item label
        painter.text(
            rect.left_center() + egui::vec2(18.0, 0.0),
            egui::Align2::LEFT_CENTER,
            item,
            egui::FontId::proportional(12.0),
            if is_dragging {
                egui::Color32::from_gray(130)
            } else {
                egui::Color32::from_gray(215)
            },
        );

        if resp.clicked() {
            *selected = Some(i);
        }
        if resp.drag_started() {
            *drag_src = Some(i);
            *selected = Some(i);
        }
    }

    // Draw blue insertion-point line while dragging.
    if let (Some(_src), Some(tgt)) = (*drag_src, *drag_tgt) {
        let y = list_top + tgt as f32 * ITEM_H;
        ui.painter().line_segment(
            [egui::pos2(list_left, y), egui::pos2(list_left + avail_w, y)],
            egui::Stroke::new(2.0_f32, ui.visuals().selection.bg_fill),
        );
    }

    // Commit drag on pointer release.
    if ui.input(|i| i.pointer.any_released()) && drag_src.is_some() {
        if let (Some(src), Some(tgt)) = (*drag_src, *drag_tgt) {
            // tgt == src or tgt == src+1 both leave the item in the same slot.
            if tgt != src && tgt != src.saturating_add(1) {
                let item = items.remove(src);
                let insert_at = if tgt > src { tgt - 1 } else { tgt };
                items.insert(insert_at.min(items.len()), item);
                *selected = Some(insert_at.min(items.len().saturating_sub(1)));
            }
        }
        *drag_src = None;
        *drag_tgt = None;
    }
}

impl<'a> From<&'a PlaylistEditorState> for PlaylistEdit<'a> {
    fn from(editor: &'a PlaylistEditorState) -> Self {
        Self {
            shader_name: &editor.shader_playlist_name,
            palette_name: &editor.palette_playlist_name,
            shaders: &editor.shader_items,
            palettes: &editor.palette_items,
            shader_interval: editor.shader_interval,
            palette_interval: editor.palette_interval,
            random: editor.cycle_order_random,
        }
    }
}

// ---------------------------------------------------------------------------
// Input conversion helpers
// ---------------------------------------------------------------------------

fn keysym_to_egui(sym: Keysym) -> Option<egui::Key> {
    Some(match sym {
        Keysym::Return | Keysym::KP_Enter => egui::Key::Enter,
        Keysym::Tab | Keysym::ISO_Left_Tab => egui::Key::Tab,
        Keysym::space => egui::Key::Space,
        Keysym::BackSpace => egui::Key::Backspace,
        Keysym::Delete => egui::Key::Delete,
        Keysym::Escape => egui::Key::Escape,
        Keysym::Home => egui::Key::Home,
        Keysym::End => egui::Key::End,
        Keysym::Page_Up => egui::Key::PageUp,
        Keysym::Page_Down => egui::Key::PageDown,
        Keysym::Left => egui::Key::ArrowLeft,
        Keysym::Right => egui::Key::ArrowRight,
        Keysym::Up => egui::Key::ArrowUp,
        Keysym::Down => egui::Key::ArrowDown,
        _ => return None,
    })
}

fn linux_btn_to_egui(button: u32) -> Option<egui::PointerButton> {
    match button {
        0x110 => Some(egui::PointerButton::Primary), // BTN_LEFT
        0x111 => Some(egui::PointerButton::Secondary), // BTN_RIGHT
        0x112 => Some(egui::PointerButton::Middle),  // BTN_MIDDLE
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Delegate macros
// ---------------------------------------------------------------------------

delegate_compositor!(PreviewState);
delegate_output!(PreviewState);
delegate_xdg_shell!(PreviewState);
delegate_xdg_window!(PreviewState);
delegate_seat!(PreviewState);
delegate_keyboard!(PreviewState);
delegate_pointer!(PreviewState);
delegate_registry!(PreviewState);
