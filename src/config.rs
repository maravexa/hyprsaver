//! `config.rs` — Configuration loading and defaults for hyprsaver.
//!
//! Responsibilities:
//! - Define the full `Config` struct hierarchy with serde derive
//! - Provide sensible defaults for every field via `#[serde(default)]`
//! - Resolve the config file path: CLI flag → `$XDG_CONFIG_HOME/hypr/hyprsaver.toml`
//!   (new) → `$XDG_CONFIG_HOME/hyprsaver/config.toml` (legacy, deprecated) →
//!   built-in defaults (zero-config must work)
//! - Parse TOML via the `toml` crate

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::palette::Palette;

// ---------------------------------------------------------------------------
// Top-level config
// ---------------------------------------------------------------------------

/// Complete hyprsaver configuration. All fields are optional in the TOML file;
/// missing keys fall back to the `Default` impl.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(default)]
    pub general: GeneralConfig,

    /// Whether a shared default can yield to a CLI rotation request.
    #[serde(skip)]
    pub(crate) inherited_palette: bool,

    #[serde(default)]
    pub behavior: BehaviorConfig,

    /// User-defined cosine palettes keyed by name (`[palettes.name]` TOML syntax).
    /// Merged with built-in cosine palettes at runtime.
    #[serde(default)]
    pub palettes: HashMap<String, Palette>,

    /// Extended palette entries using `[[palette]]` table-array syntax.
    /// Supports `type = "lut"` (PNG file) and `type = "gradient"` (CSS stops).
    #[serde(default, rename = "palette")]
    pub palette_entries: Vec<PaletteConfigEntry>,

    /// Per-monitor shader and palette overrides using `[[monitor]]` table-array syntax.
    /// Each entry matches a Wayland output by name (from `hyprctl monitors`).
    /// Monitors without an entry use the global `[general]` shader/palette.
    #[serde(default, rename = "monitor")]
    pub monitors: Vec<MonitorConfig>,

    /// Unified playlists (`[playlists.name]` TOML syntax, v0.4.0+).
    /// Each playlist can contain both `shaders` and `palettes` lists.
    /// The `"default"` playlist expands to `["all"]` if not explicitly defined.
    #[serde(default)]
    pub playlists: HashMap<String, PlaylistConfig>,

    /// Named shader playlists (`[shader_playlists.name]` TOML syntax, legacy v0.3.0).
    /// Superseded by `[playlists]` in v0.4.0; kept for backward compatibility.
    #[serde(default)]
    pub shader_playlists: HashMap<String, ShaderPlaylist>,

    /// Named palette playlists (`[palette_playlists.name]` TOML syntax, legacy v0.3.0).
    /// Superseded by `[playlists]` in v0.4.0; kept for backward compatibility.
    #[serde(default)]
    pub palette_playlists: HashMap<String, PalettePlaylist>,

    /// Config for the `render-preview` subcommand.
    #[serde(default)]
    pub render_preview: RenderPreviewConfig,
}

// ---------------------------------------------------------------------------
// [general]
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Target render FPS. Default: 30.
    pub fps: u32,

    /// Shader to use. One of: a shader name, `"random"`, or `"cycle"`. Default: `"cycle"`.
    pub shader: String,

    /// Palette to use. One of: a palette name, `"random"`, or `"cycle"`. Default: `"cycle"`.
    pub palette: String,

    /// How many seconds to display each shader before cycling. Default: 300 (5 min).
    pub shader_cycle_interval: u64,

    /// How many seconds to display each palette before cycling. Default: 60.
    pub palette_cycle_interval: u64,

    /// Optional ordered list of palette names for cycle rotation (legacy field).
    pub palette_cycle: Vec<String>,

    /// Cross-fade duration when switching palettes, in seconds. `0.0` = instant snap (default).
    pub palette_transition_duration: f32,

    /// Named playlist to use for shader cycling. Default: `"default"`.
    /// Looks up `[playlists.<name>].shaders` first, then `[shader_playlists.<name>]` (legacy).
    /// If the named playlist is not defined, cycles all shaders.
    pub shader_playlist: String,

    /// Named playlist to use for palette cycling. Default: `"default"`.
    /// Looks up `[playlists.<name>].palettes` first, then `[palette_playlists.<name>]` (legacy).
    /// If the named playlist is not defined, cycles all palettes.
    pub palette_playlist: String,

    /// Cycle selection order: `"random"` (default) or `"sequential"`.
    pub cycle_order: String,

    /// Whether all monitors cycle in sync. Default: `true`.
    ///
    /// When `true` (default), all outputs display the same shader and palette
    /// at all times — cycle events are broadcast simultaneously.
    ///
    /// When `false`, each output gets an independent cycle with a different RNG
    /// seed so monitors naturally desynchronize over time.
    pub synced: bool,

    /// Last-used preview window width. Restored on next `--preview` launch.
    /// Default: 1280.
    pub preview_width: u32,

    /// Last-used preview window height. Restored on next `--preview` launch.
    /// Default: 720.
    pub preview_height: u32,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            shader: "cycle".to_string(),
            palette: "cycle".to_string(),
            shader_cycle_interval: 300,
            palette_cycle_interval: 60,
            palette_cycle: Vec::new(),
            palette_transition_duration: 0.0,
            shader_playlist: "default".to_string(),
            palette_playlist: "default".to_string(),
            cycle_order: "random".to_string(),
            synced: true,
            preview_width: 1280,
            preview_height: 720,
        }
    }
}

// ---------------------------------------------------------------------------
// Playlist config
// ---------------------------------------------------------------------------

/// A named ordered list of shader names for use in cycle mode (legacy v0.3.0 format).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ShaderPlaylist {
    /// Shader names in cycle order.
    pub shaders: Vec<String>,
}

/// A named ordered list of palette names for use in cycle mode (legacy v0.3.0 format).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PalettePlaylist {
    /// Palette names in cycle order.
    pub palettes: Vec<String>,
}

/// Unified playlist containing both shader and palette lists (v0.4.0 format).
///
/// Example TOML:
/// ```toml
/// [playlists.chill]
/// shaders = ["plasma", "marble", "bezier", "lissajous", "planet"]
/// palettes = ["vaporwave", "frost", "ocean", "aurora"]
/// ```
///
/// The special value `"all"` in either list expands to all available
/// shaders or palettes at runtime.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PlaylistConfig {
    /// Shader names in cycle order. `["all"]` = all built-ins + user shaders.
    pub shaders: Vec<String>,
    /// Palette names in cycle order. `["all"]` = all available palettes.
    pub palettes: Vec<String>,
}

impl Default for PlaylistConfig {
    fn default() -> Self {
        Self {
            shaders: vec!["all".to_string()],
            palettes: vec!["all".to_string()],
        }
    }
}

// ---------------------------------------------------------------------------
// [behavior]
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    /// Fade-in duration in milliseconds. Default: 800.
    pub fade_in_ms: u64,

    /// Fade-out duration in milliseconds. Default: 400.
    pub fade_out_ms: u64,

    /// Which input events dismiss the screensaver. Default: all four.
    pub dismiss_on: Vec<DismissEvent>,

    /// Request exclusive keyboard focus for the overlay surfaces. Default: `true`.
    ///
    /// Exclusive focus is what lets any key press dismiss the screensaver. Set to
    /// `false` if you rely solely on hypridle's `on-resume = hyprsaver --quit`:
    /// key presses then no longer reach hyprsaver, but a stuck instance can only
    /// ever leave a frozen picture behind instead of stealing focus from every
    /// window in the session.
    pub exclusive_keyboard: bool,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            fade_in_ms: 800,
            fade_out_ms: 400,
            dismiss_on: vec![
                DismissEvent::Key,
                DismissEvent::MouseMove,
                DismissEvent::MouseClick,
                DismissEvent::Touch,
            ],
            exclusive_keyboard: true,
        }
    }
}

/// Input events that can dismiss the screensaver.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DismissEvent {
    Key,
    MouseMove,
    MouseClick,
    Touch,
}

// ---------------------------------------------------------------------------
// Extended palette config — [[palette]] table-array
// ---------------------------------------------------------------------------

/// A gradient stop used in `type = "gradient"` palette entries.
#[derive(Debug, Clone, Deserialize)]
pub struct GradientStopConfig {
    /// Stop position in `[0.0, 1.0]`.
    pub position: f32,
    /// Color as a `#RRGGBB` hex string.
    pub color: String,
}

/// One entry from the `[[palette]]` TOML table-array.
///
/// Example TOML:
/// ```toml
/// [[palette]]
/// name = "fire"
/// type = "lut"
/// path = "~/.config/hypr/hyprsaver/palettes/fire.png"
///
/// [[palette]]
/// name = "sunset"
/// type = "gradient"
/// stops = [
///   { position = 0.0, color = "#0d0221" },
///   { position = 1.0, color = "#efefd0" },
/// ]
/// ```
#[derive(Debug, Clone, Deserialize)]
pub struct PaletteConfigEntry {
    /// Palette name (used to refer to it in `general.palette` or `general.palette_cycle`).
    pub name: String,

    /// Palette kind: `"lut"` or `"gradient"`.
    #[serde(rename = "type")]
    pub kind: String,

    /// Path to a PNG file (`type = "lut"`). Tilde expansion is performed by the caller.
    pub path: Option<String>,

    /// Gradient stops (`type = "gradient"`).
    pub stops: Option<Vec<GradientStopConfig>>,
}

// ---------------------------------------------------------------------------
// Per-monitor config — [[monitor]] table-array
// ---------------------------------------------------------------------------

/// Per-monitor shader, palette, and playlist overrides.
///
/// Example TOML:
/// ```toml
/// [[monitor]]
/// name = "DP-1"
/// shader = "cycle"
/// palette = "cycle"
/// shader_playlist = "chill"
/// palette_playlist = "default"
///
/// [[monitor]]
/// name = "HDMI-A-1"
/// shader = "snowfall"
/// palette = "vaporwave"
/// ```
#[derive(Debug, Clone, Deserialize)]
pub struct MonitorConfig {
    /// Wayland output name (e.g. `"DP-1"`, `"HDMI-A-1"`). Must match the
    /// `wl_output.name` reported by the compositor (`hyprctl monitors`).
    pub name: String,

    /// Shader override for this monitor. `None` = use global `[general].shader`.
    pub shader: Option<String>,

    /// Palette override for this monitor. `None` = use global `[general].palette`.
    pub palette: Option<String>,

    /// Shader playlist override for this monitor. `None` = use global `[general].shader_playlist`.
    pub shader_playlist: Option<String>,

    /// Palette playlist override for this monitor. `None` = use global `[general].palette_playlist`.
    pub palette_playlist: Option<String>,
}

// ---------------------------------------------------------------------------
// [render_preview]
// ---------------------------------------------------------------------------

/// Configuration for the `render-preview` subcommand.
///
/// Example TOML:
/// ```toml
/// [render_preview.palettes]
/// blob      = "marsha"
/// fireflies = "achilles"
/// mobius    = "cahun"
/// ```
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RenderPreviewConfig {
    /// Intentional shader→palette pairings for `render-preview`.
    ///
    /// Any shader not listed falls back to the hash-based default selection.
    /// Invalid entries (unknown shader or palette name) cause `render-preview`
    /// to fail at startup with a clear error message.
    #[serde(default)]
    pub palettes: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// Config path resolution
// ---------------------------------------------------------------------------

/// Outcome of resolving the default config file path.
///
/// Priority:
/// 1. `$XDG_CONFIG_HOME/hypr/hyprsaver.toml` (new path)
/// 2. `$XDG_CONFIG_HOME/hyprsaver/config.toml` (legacy — deprecated)
#[derive(Debug, PartialEq)]
pub enum ConfigPathOutcome {
    /// Found at `$XDG_CONFIG_HOME/hypr/hyprsaver.toml`.
    New(PathBuf),
    /// Found only at the legacy path `$XDG_CONFIG_HOME/hyprsaver/config.toml`.
    /// Caller should log a deprecation warning.
    Legacy(PathBuf),
    /// Both paths exist. Caller should use the new path and warn about the old one.
    Both { new: PathBuf, legacy: PathBuf },
    /// Neither path exists; caller should use built-in defaults.
    NotFound,
}

/// Resolve the default config path, checking the new Hyprland-ecosystem location
/// first and falling back to the legacy location.
/// Inner implementation that accepts explicit paths for testability.
fn resolve_config_path_impl(new_path: PathBuf, legacy_path: PathBuf) -> ConfigPathOutcome {
    match (new_path.exists(), legacy_path.exists()) {
        (true, true) => ConfigPathOutcome::Both {
            new: new_path,
            legacy: legacy_path,
        },
        (true, false) => ConfigPathOutcome::New(new_path),
        (false, true) => ConfigPathOutcome::Legacy(legacy_path),
        (false, false) => ConfigPathOutcome::NotFound,
    }
}

// ---------------------------------------------------------------------------
// Config loading
// ---------------------------------------------------------------------------

/// Honor explicit Saver choices, including cycle, playlists, and a user palette named hyprcube.
fn with_shared_palette(source: &str) -> Result<Config, toml::de::Error> {
    let shared = dirs::config_dir()
        .and_then(|dir| crate::shared_colors::SharedColors::read(&dir))
        .or_else(crate::shared_colors::SharedColors::installed_default);
    resolve_palette_config(source, shared)
}

fn resolve_palette_config(
    source: &str,
    shared: Option<crate::shared_colors::SharedColors>,
) -> Result<Config, toml::de::Error> {
    let mut cfg: Config = toml::from_str(source)?;
    let doc: toml::Table = toml::from_str(source)?;
    let explicit = doc.get("general").is_some_and(|g| {
        ["palette", "palette_cycle", "palette_playlist"]
            .iter()
            .any(|key| g.get(*key).is_some())
    });
    let default_playlist = cfg
        .playlists
        .get("default")
        .is_some_and(|pl| !pl.palettes.is_empty())
        || cfg.palette_playlists.contains_key("default");
    cfg.inherited_palette = !explicit && !default_playlist;
    let Some(colors) = shared else {
        return Ok(cfg);
    };
    if !cfg.palettes.contains_key("hyprcube")
        && !cfg.palette_entries.iter().any(|p| p.name == "hyprcube")
    {
        let roles = [
            colors.background,
            colors.surface,
            colors.accent,
            colors.emphasis.unwrap_or(colors.urgent),
            colors.foreground,
        ];
        let stops = roles
            .into_iter()
            .enumerate()
            .map(|(i, s)| GradientStopConfig {
                position: i as f32 / 4.0,
                color: format!("#{}", &s.trim_start_matches('#')[..6]),
            })
            .collect();
        cfg.palette_entries.push(PaletteConfigEntry {
            name: "hyprcube".into(),
            kind: "gradient".into(),
            path: None,
            stops: Some(stops),
        });
    }
    if cfg.inherited_palette {
        cfg.general.palette = "hyprcube".into();
    }
    Ok(cfg)
}

/// Load configuration and retain its destination for subsequent preview saves.
pub fn load_config(path: Option<&Path>) -> anyhow::Result<(Config, PathBuf)> {
    let config_dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config"));
    load_config_in(path, &config_dir)
}

fn load_config_in(path: Option<&Path>, config_dir: &Path) -> anyhow::Result<(Config, PathBuf)> {
    use anyhow::Context;

    let destination = if let Some(path) = path {
        path.to_path_buf()
    } else {
        let new = config_dir.join("hypr/hyprsaver.toml");
        match resolve_config_path_impl(new.clone(), config_dir.join("hyprsaver/config.toml")) {
            ConfigPathOutcome::New(path) => path,
            ConfigPathOutcome::Legacy(path) => {
                log::warn!(
                    "Deprecated config {}; migrate to {}",
                    path.display(),
                    new.display()
                );
                path
            }
            ConfigPathOutcome::Both { new, legacy } => {
                log::warn!(
                    "Using {}; ignoring deprecated {}",
                    new.display(),
                    legacy.display()
                );
                new
            }
            ConfigPathOutcome::NotFound => {
                log::info!("No config file found, using defaults");
                return Ok((with_shared_palette("")?, std::path::absolute(new)?));
            }
        }
    };

    // Follow existing profile symlinks so replacing the file preserves the link.
    let destination = destination
        .canonicalize()
        .with_context(|| format!("failed to resolve config file: {}", destination.display()))?;
    let source = std::fs::read_to_string(&destination)
        .with_context(|| format!("failed to read config file: {}", destination.display()))?;
    let config = with_shared_palette(&source)
        .with_context(|| format!("failed to parse config file: {}", destination.display()))?;
    Ok((config, destination))
}

/// CLI overrides that get applied on top of the TOML config.
#[derive(Debug, Default)]
pub struct CliOverrides<'a> {
    pub shader: Option<&'a str>,
    pub palette: Option<&'a str>,
    pub shader_cycle_interval: Option<u64>,
    pub palette_cycle_interval: Option<u64>,
    pub cycle_order: Option<&'a str>,
    pub synced: Option<bool>,
    pub playlist: Option<&'a str>,
}

impl Config {
    /// Override `general` fields from CLI arguments.
    pub fn apply_cli_overrides(&mut self, overrides: CliOverrides<'_>) {
        if let Some(s) = overrides.shader {
            self.general.shader = s.to_string();
        }
        if let Some(p) = overrides.palette {
            self.general.palette = p.to_string();
            self.inherited_palette = false;
        }
        if let Some(interval) = overrides.shader_cycle_interval {
            self.general.shader_cycle_interval = interval;
        }
        if let Some(interval) = overrides.palette_cycle_interval {
            self.general.palette_cycle_interval = interval;
        }
        if let Some(order) = overrides.cycle_order {
            self.general.cycle_order = order.to_string();
        }
        if let Some(s) = overrides.synced {
            self.general.synced = s;
        }
        if let Some(pl) = overrides.playlist {
            if self.inherited_palette && overrides.palette.is_none() {
                self.general.palette = "cycle".into();
                self.inherited_palette = false;
            }
            self.general.shader_playlist = pl.to_string();
            self.general.palette_playlist = pl.to_string();
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_profiles_produce_expected_preview_gradient() {
        let fixtures = [
            (
                include_str!("../tests/fixtures/palette-v1-current.toml"),
                ["#102030", "#253545", "#1456ab", "#1456ab", "#e3e6e9"],
            ),
            (
                include_str!("../tests/fixtures/palette-v1-legacy.toml"),
                ["#010203", "#202a3b", "#1166cc", "#bb2233", "#e5efff"],
            ),
        ];
        for (fixture, expected) in fixtures {
            let config =
                resolve_palette_config("", crate::shared_colors::SharedColors::parse(fixture))
                    .unwrap();
            assert_eq!(config.general.palette, "hyprcube");
            let stops = config.palette_entries[0].stops.as_ref().unwrap();
            assert!(stops.iter().map(|stop| stop.color.as_str()).eq(expected));
        }
    }

    #[test]
    fn shared_defaults_yield_to_explicit_palette_and_playlists() {
        let colors = || crate::shared_colors::SharedColors {
            background: "#123456".into(),
            surface: "#bbaacc".into(),
            accent: "#ed7601".into(),
            foreground: "#eeeeee".into(),
            urgent: "#ff0000".into(),
            overlay: "#454545".into(),
            ..Default::default()
        };
        let base = resolve_palette_config("", Some(colors())).unwrap();
        assert_eq!(base.general.palette, "hyprcube");
        assert_eq!(
            base.palette_entries[0].stops.as_ref().unwrap()[2].color,
            "#ed7601"
        );
        for input in [
            "[general]\npalette='cycle'",
            "[general]\npalette_playlist='warm'",
            "[playlists.default]\npalettes=['frost']",
        ] {
            assert_eq!(
                resolve_palette_config(input, Some(colors()))
                    .unwrap()
                    .general
                    .palette,
                "cycle"
            );
        }
        assert_eq!(
            resolve_palette_config("[general]\npalette='frost'", Some(colors()))
                .unwrap()
                .general
                .palette,
            "frost"
        );
        assert_eq!(
            resolve_palette_config("", None).unwrap().general.palette,
            "cycle"
        );
        let mut cfg = base;
        cfg.apply_cli_overrides(CliOverrides {
            playlist: Some("warm"),
            ..Default::default()
        });
        assert_eq!(cfg.general.palette, "cycle");
    }
    #[test]
    fn test_default_config() {
        let cfg = Config::default();
        assert_eq!(cfg.general.fps, 30);
        assert_eq!(cfg.general.shader, "cycle");
        assert_eq!(cfg.general.palette, "cycle");
        assert_eq!(cfg.general.shader_cycle_interval, 300);
        assert_eq!(cfg.general.palette_cycle_interval, 60);
        assert!(cfg.general.palette_cycle.is_empty());
        assert_eq!(cfg.general.palette_transition_duration, 0.0);
        assert_eq!(cfg.general.shader_playlist, "default");
        assert_eq!(cfg.general.palette_playlist, "default");
        assert_eq!(cfg.general.cycle_order, "random");
        assert!(cfg.general.synced);
        assert_eq!(cfg.behavior.fade_in_ms, 800);
        assert_eq!(cfg.behavior.fade_out_ms, 400);
        assert!(cfg.behavior.dismiss_on.contains(&DismissEvent::Key));
        assert!(cfg.palettes.is_empty());
        assert!(cfg.palette_entries.is_empty());
        assert!(cfg.monitors.is_empty());
        assert!(cfg.playlists.is_empty());
        assert!(cfg.shader_playlists.is_empty());
        assert!(cfg.palette_playlists.is_empty());
        assert!(cfg.render_preview.palettes.is_empty());
    }

    #[test]
    fn test_parse_minimal_toml() {
        let cfg: Config = toml::from_str("").expect("empty TOML must parse");
        assert_eq!(cfg.general.fps, 30);
        assert_eq!(cfg.general.shader, "cycle");
        assert_eq!(cfg.general.palette, "cycle");
        assert_eq!(cfg.general.cycle_order, "random");
        assert_eq!(cfg.general.shader_playlist, "default");
        assert_eq!(cfg.general.palette_playlist, "default");
        assert_eq!(cfg.behavior.fade_in_ms, 800);
        assert_eq!(cfg.behavior.fade_out_ms, 400);
        assert_eq!(cfg.behavior.dismiss_on.len(), 4);
        assert!(cfg.behavior.exclusive_keyboard);
    }

    #[test]
    fn test_parse_full_toml() {
        let toml_str = r#"
[general]
fps = 60
shader = "julia"
palette = "vaporwave"
shader_cycle_interval = 120
palette_cycle = ["rainbow", "frost"]
palette_transition_duration = 1.5

[behavior]
fade_in_ms = 200
fade_out_ms = 100
dismiss_on = ["key", "touch"]
exclusive_keyboard = false
"#;
        let cfg: Config = toml::from_str(toml_str).expect("full TOML must parse");
        assert_eq!(cfg.general.fps, 60);
        assert_eq!(cfg.general.shader, "julia");
        assert_eq!(cfg.general.palette, "vaporwave");
        assert_eq!(cfg.general.shader_cycle_interval, 120);
        assert_eq!(cfg.general.palette_cycle, vec!["rainbow", "frost"]);
        assert_eq!(cfg.general.palette_transition_duration, 1.5);
        assert_eq!(cfg.behavior.fade_in_ms, 200);
        assert_eq!(cfg.behavior.fade_out_ms, 100);
        assert!(!cfg.behavior.exclusive_keyboard);
        assert_eq!(
            cfg.behavior.dismiss_on,
            vec![DismissEvent::Key, DismissEvent::Touch]
        );
    }

    #[test]
    fn test_parse_custom_cosine_palette() {
        let toml_str = r#"
[palettes.neon]
a = [0.1, 0.2, 0.3]
b = [0.4, 0.5, 0.6]
c = [1.0, 2.0, 3.0]
d = [0.0, 0.1, 0.2]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("palette TOML must parse");
        let neon = cfg.palettes.get("neon").expect("neon palette must exist");
        assert_eq!(neon.a, [0.1, 0.2, 0.3]);
        assert_eq!(neon.b, [0.4, 0.5, 0.6]);
        assert_eq!(neon.c, [1.0, 2.0, 3.0]);
        assert_eq!(neon.d, [0.0, 0.1, 0.2]);
    }

    #[test]
    fn test_parse_lut_palette_entry() {
        let toml_str = r#"
[[palette]]
name = "fire"
type = "lut"
path = "~/.config/hypr/hyprsaver/palettes/fire.png"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("lut TOML must parse");
        assert_eq!(cfg.palette_entries.len(), 1);
        let entry = &cfg.palette_entries[0];
        assert_eq!(entry.name, "fire");
        assert_eq!(entry.kind, "lut");
        assert_eq!(
            entry.path.as_deref(),
            Some("~/.config/hypr/hyprsaver/palettes/fire.png")
        );
    }

    #[test]
    fn test_parse_gradient_palette_entry() {
        // Use r##"..."## so that "#RRGGBB" hex colors don't close the raw string.
        let toml_str = r##"
[[palette]]
name = "sunset"
type = "gradient"
stops = [
  { position = 0.0, color = "#0d0221" },
  { position = 0.3, color = "#ff6b35" },
  { position = 1.0, color = "#efefd0" },
]
"##;
        let cfg: Config = toml::from_str(toml_str).expect("gradient TOML must parse");
        assert_eq!(cfg.palette_entries.len(), 1);
        let entry = &cfg.palette_entries[0];
        assert_eq!(entry.name, "sunset");
        assert_eq!(entry.kind, "gradient");
        let stops = entry.stops.as_ref().expect("stops must be present");
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[0].color, "#0d0221");
    }

    #[test]
    fn test_parse_monitor_config() {
        let toml_str = r#"
[[monitor]]
name = "DP-1"
shader = "donut"
palette = "frost"

[[monitor]]
name = "HDMI-A-1"
shader = "snowfall"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("monitor TOML must parse");
        assert_eq!(cfg.monitors.len(), 2);
        assert_eq!(cfg.monitors[0].name, "DP-1");
        assert_eq!(cfg.monitors[0].shader.as_deref(), Some("donut"));
        assert_eq!(cfg.monitors[0].palette.as_deref(), Some("frost"));
        assert_eq!(cfg.monitors[0].shader_playlist, None);
        assert_eq!(cfg.monitors[0].palette_playlist, None);
        assert_eq!(cfg.monitors[1].name, "HDMI-A-1");
        assert_eq!(cfg.monitors[1].shader.as_deref(), Some("snowfall"));
        assert_eq!(cfg.monitors[1].palette, None); // falls back to global
    }

    #[test]
    fn test_parse_monitor_with_playlists() {
        let toml_str = r#"
[[monitor]]
name = "DP-1"
shader = "cycle"
palette = "cycle"
shader_playlist = "chill"
palette_playlist = "default"

[[monitor]]
name = "HDMI-A-1"
shader = "cycle"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("monitor TOML must parse");
        assert_eq!(cfg.monitors.len(), 2);
        assert_eq!(cfg.monitors[0].shader_playlist.as_deref(), Some("chill"));
        assert_eq!(cfg.monitors[0].palette_playlist.as_deref(), Some("default"));
        assert_eq!(cfg.monitors[1].shader_playlist, None); // falls back to global
        assert_eq!(cfg.monitors[1].palette_playlist, None);
    }

    /// A bare v0.2.0 config with just `shader = "plasma"` must continue to work
    /// identically — no cycling, no playlists, just plasma.
    #[test]
    fn test_v020_backward_compat() {
        let toml_str = r#"
[general]
shader = "plasma"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("v0.2.0 TOML must parse");
        assert_eq!(cfg.general.shader, "plasma");
        assert_eq!(cfg.general.palette, "cycle"); // new default is cycle
        assert_eq!(cfg.general.shader_playlist, "default");
        assert_eq!(cfg.general.palette_playlist, "default");
        assert!(cfg.playlists.is_empty());
        assert!(cfg.shader_playlists.is_empty());
        assert!(cfg.palette_playlists.is_empty());
    }

    #[test]
    fn test_default_has_no_monitors() {
        let cfg = Config::default();
        assert!(cfg.monitors.is_empty());
    }

    #[test]
    fn test_parse_partial_toml() {
        let toml_str = "[general]\nfps = 60\n";
        let cfg: Config = toml::from_str(toml_str).expect("partial TOML must parse");
        assert_eq!(cfg.general.fps, 60);
        assert_eq!(cfg.general.shader, "cycle");
        assert_eq!(cfg.general.palette, "cycle");
        assert_eq!(cfg.general.cycle_order, "random");
        assert_eq!(cfg.general.shader_playlist, "default");
        assert_eq!(cfg.general.palette_playlist, "default");
        assert_eq!(cfg.behavior.fade_in_ms, 800);
        assert_eq!(cfg.behavior.fade_out_ms, 400);
    }

    #[test]
    fn test_cli_overrides() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            shader: Some("julia"),
            palette: Some("vaporwave"),
            ..Default::default()
        });
        assert_eq!(cfg.general.shader, "julia");
        assert_eq!(cfg.general.palette, "vaporwave");
    }

    #[test]
    fn test_cli_overrides_partial() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            shader: Some("julia"),
            ..Default::default()
        });
        assert_eq!(cfg.general.shader, "julia");
        assert_eq!(cfg.general.palette, "cycle"); // unchanged default
    }

    #[test]
    fn test_cli_overrides_cycle_intervals() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            shader_cycle_interval: Some(120),
            palette_cycle_interval: Some(45),
            ..Default::default()
        });
        assert_eq!(cfg.general.shader_cycle_interval, 120);
        assert_eq!(cfg.general.palette_cycle_interval, 45);
    }

    #[test]
    fn test_cli_overrides_cycle_intervals_partial() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            shader_cycle_interval: Some(90),
            ..Default::default()
        });
        assert_eq!(cfg.general.shader_cycle_interval, 90);
        assert_eq!(cfg.general.palette_cycle_interval, 60); // unchanged default
    }

    #[test]
    fn test_cli_overrides_cycle_order() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            cycle_order: Some("sequential"),
            ..Default::default()
        });
        assert_eq!(cfg.general.cycle_order, "sequential");
    }

    #[test]
    fn test_cli_overrides_playlist() {
        let mut cfg = Config::default();
        cfg.apply_cli_overrides(CliOverrides {
            playlist: Some("chill"),
            ..Default::default()
        });
        assert_eq!(cfg.general.shader_playlist, "chill");
        assert_eq!(cfg.general.palette_playlist, "chill");
    }

    #[test]
    fn test_parse_cycle_order() {
        let toml_str = "[general]\ncycle_order = \"sequential\"\n";
        let cfg: Config = toml::from_str(toml_str).expect("must parse");
        assert_eq!(cfg.general.cycle_order, "sequential");
    }

    #[test]
    fn test_default_synced_is_true() {
        let cfg = Config::default();
        assert!(cfg.general.synced, "synced must default to true");
    }

    #[test]
    fn test_parse_synced_false() {
        let toml_str = "[general]\nsynced = false\n";
        let cfg: Config = toml::from_str(toml_str).expect("must parse");
        assert!(!cfg.general.synced);
    }

    #[test]
    fn test_cli_override_synced() {
        let mut cfg = Config::default();
        assert!(cfg.general.synced);
        cfg.apply_cli_overrides(CliOverrides {
            synced: Some(false),
            ..Default::default()
        });
        assert!(!cfg.general.synced);
        cfg.apply_cli_overrides(CliOverrides {
            synced: Some(true),
            ..Default::default()
        });
        assert!(cfg.general.synced);
    }

    #[test]
    fn test_parse_legacy_playlists() {
        let toml_str = r#"
[general]
shader_playlist = "my_favorites"
palette_playlist = "warm_tones"

[shader_playlists.my_favorites]
shaders = ["mandelbrot", "julia", "plasma"]

[shader_playlists.chill]
shaders = ["plasma", "tunnel"]

[palette_playlists.warm_tones]
palettes = ["ember", "autumn", "groovy"]

[palette_playlists.cool_vibes]
palettes = ["frost", "ocean", "vaporwave"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("playlist TOML must parse");
        assert_eq!(cfg.general.shader_playlist, "my_favorites");
        assert_eq!(cfg.general.palette_playlist, "warm_tones");

        assert_eq!(cfg.shader_playlists.len(), 2);
        let fav = cfg
            .shader_playlists
            .get("my_favorites")
            .expect("my_favorites must exist");
        assert_eq!(fav.shaders, vec!["mandelbrot", "julia", "plasma"]);
        let chill = cfg.shader_playlists.get("chill").expect("chill must exist");
        assert_eq!(chill.shaders, vec!["plasma", "tunnel"]);

        assert_eq!(cfg.palette_playlists.len(), 2);
        let warm = cfg
            .palette_playlists
            .get("warm_tones")
            .expect("warm_tones must exist");
        assert_eq!(warm.palettes, vec!["ember", "autumn", "groovy"]);
    }

    #[test]
    fn test_parse_unified_playlists() {
        let toml_str = r#"
[general]
shader_playlist = "chill"
palette_playlist = "chill"

[playlists.default]
shaders = ["all"]
palettes = ["all"]

[playlists.chill]
shaders = ["plasma", "marble", "bezier"]
palettes = ["vaporwave", "frost", "ocean"]

[playlists.intense]
shaders = ["mandelbrot", "julia", "tesla"]
palettes = ["rainbow", "ember"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("unified playlist TOML must parse");
        assert_eq!(cfg.general.shader_playlist, "chill");
        assert_eq!(cfg.general.palette_playlist, "chill");

        assert_eq!(cfg.playlists.len(), 3);
        let default_pl = cfg.playlists.get("default").expect("default must exist");
        assert_eq!(default_pl.shaders, vec!["all"]);
        assert_eq!(default_pl.palettes, vec!["all"]);

        let chill = cfg.playlists.get("chill").expect("chill must exist");
        assert_eq!(chill.shaders, vec!["plasma", "marble", "bezier"]);
        assert_eq!(chill.palettes, vec!["vaporwave", "frost", "ocean"]);

        let intense = cfg.playlists.get("intense").expect("intense must exist");
        assert_eq!(intense.shaders, vec!["mandelbrot", "julia", "tesla"]);
        assert_eq!(intense.palettes, vec!["rainbow", "ember"]);
    }

    #[test]
    fn test_parse_no_playlists_backward_compat() {
        let cfg: Config = toml::from_str("").expect("empty TOML must parse");
        assert!(cfg.playlists.is_empty());
        assert!(cfg.shader_playlists.is_empty());
        assert!(cfg.palette_playlists.is_empty());
        assert_eq!(cfg.general.shader_playlist, "default");
        assert_eq!(cfg.general.palette_playlist, "default");
    }

    #[test]
    fn test_parse_palette_cycle_interval() {
        let toml_str = "[general]\npalette_cycle_interval = 30\n";
        let cfg: Config = toml::from_str(toml_str).expect("must parse");
        assert_eq!(cfg.general.palette_cycle_interval, 30);
    }

    #[test]
    fn preview_destination_follows_loaded_profile() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let new = root.join("hypr/hyprsaver.toml");
        let legacy = root.join("hyprsaver/config.toml");
        let custom = root.join("custom.toml");

        assert!(load_config_in(Some(&custom), root).is_err());
        let (cfg, destination) = load_config_in(None, root)?;
        assert_eq!(cfg.general.fps, 30);
        assert_eq!(destination, new);
        crate::preview_config::save_window_size(&destination, 900, 600)?;

        std::fs::create_dir_all(legacy.parent().unwrap())?;
        std::fs::write(&legacy, "[general]\nfps = 21")?;
        assert_eq!(load_config_in(None, root)?.1, new);
        std::fs::remove_file(&new)?;
        let (cfg, destination) = load_config_in(None, root)?;
        assert_eq!(cfg.general.fps, 21);
        assert_eq!(destination, legacy);

        let link = root.join("linked.toml");
        std::fs::write(&custom, "[general]\nfps = 35")?;
        std::os::unix::fs::symlink(&custom, &link)?;
        let (cfg, destination) = load_config_in(Some(&link), root)?;
        assert_eq!(cfg.general.fps, 35);
        assert_eq!(destination, custom);
        crate::preview_config::save_window_size(&destination, 901, 601)?;
        assert!(link.is_symlink());
        assert_eq!(
            load_config_in(Some(&link), root)?.0.general.preview_width,
            901
        );
        assert_eq!(std::fs::read_to_string(&legacy)?, "[general]\nfps = 21");

        std::fs::write(&custom, "[general]\nfps = 'invalid'")?;
        assert!(load_config_in(Some(&custom), root).is_err());
        Ok(())
    }

    // ---------------------------------------------------------------------------
    // resolve_config_path tests
    // ---------------------------------------------------------------------------

    #[test]
    fn test_resolve_config_path_new_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let new_path = tmp.path().join("hyprsaver.toml");
        let legacy_path = tmp.path().join("legacy_config.toml"); // does not exist
        std::fs::write(&new_path, "").expect("write new path");

        let outcome = resolve_config_path_impl(new_path.clone(), legacy_path);
        assert_eq!(outcome, ConfigPathOutcome::New(new_path));
    }

    #[test]
    fn test_resolve_config_path_legacy_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let new_path = tmp.path().join("hyprsaver.toml"); // does not exist
        let legacy_path = tmp.path().join("config.toml");
        std::fs::write(&legacy_path, "").expect("write legacy path");

        let outcome = resolve_config_path_impl(new_path, legacy_path.clone());
        assert_eq!(outcome, ConfigPathOutcome::Legacy(legacy_path));
    }

    #[test]
    fn test_resolve_config_path_both_exist() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let new_path = tmp.path().join("hyprsaver.toml");
        let legacy_path = tmp.path().join("config.toml");
        std::fs::write(&new_path, "").expect("write new path");
        std::fs::write(&legacy_path, "").expect("write legacy path");

        let outcome = resolve_config_path_impl(new_path.clone(), legacy_path.clone());
        assert_eq!(
            outcome,
            ConfigPathOutcome::Both {
                new: new_path,
                legacy: legacy_path,
            }
        );
    }

    #[test]
    fn test_resolve_config_path_neither_exists() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let new_path = tmp.path().join("hyprsaver.toml");
        let legacy_path = tmp.path().join("config.toml");

        let outcome = resolve_config_path_impl(new_path, legacy_path);
        assert_eq!(outcome, ConfigPathOutcome::NotFound);
    }

    // ---------------------------------------------------------------------------
    // render_preview config tests
    // ---------------------------------------------------------------------------

    #[test]
    fn test_render_preview_default_empty() {
        let cfg = Config::default();
        assert!(cfg.render_preview.palettes.is_empty());
    }

    #[test]
    fn test_parse_render_preview_palettes() {
        let toml_str = r#"
[render_preview.palettes]
blob = "marsha"
mobius = "achilles"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("render_preview TOML must parse");
        assert_eq!(
            cfg.render_preview.palettes.get("blob").map(String::as_str),
            Some("marsha")
        );
        assert_eq!(
            cfg.render_preview
                .palettes
                .get("mobius")
                .map(String::as_str),
            Some("achilles")
        );
        assert_eq!(cfg.render_preview.palettes.len(), 2);
    }

    #[test]
    fn test_parse_empty_render_preview_palettes_section() {
        let toml_str = "[render_preview.palettes]\n";
        let cfg: Config = toml::from_str(toml_str).expect("empty render_preview TOML must parse");
        assert!(cfg.render_preview.palettes.is_empty());
    }

    #[test]
    fn test_no_render_preview_section_gives_empty() {
        let cfg: Config = toml::from_str("").expect("empty TOML must parse");
        assert!(cfg.render_preview.palettes.is_empty());
    }

    #[test]
    fn test_render_preview_does_not_affect_other_fields() {
        let toml_str = r#"
[general]
fps = 60

[render_preview.palettes]
blob = "marsha"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("mixed TOML must parse");
        assert_eq!(cfg.general.fps, 60);
        assert_eq!(
            cfg.render_preview.palettes.get("blob").map(String::as_str),
            Some("marsha")
        );
        assert_eq!(cfg.general.shader, "cycle");
    }
}
