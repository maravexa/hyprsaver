//! Validated playlist IDs shared by both embedded and fullscreen previews.
use anyhow::{bail, ensure, Context};
use std::io::{self, Write};

use crate::{config::Config, palette::PaletteManager, shaders::ShaderManager};

const MAX_ENTRIES: usize = 128;
const MAX_NAME_BYTES: usize = 96;

#[derive(clap::Args, Debug)]
pub(crate) struct PreviewSelection {
    /// Shader ID from preview-catalog.
    #[arg(long, value_name = "ID")]
    pub shader: Option<String>,

    /// Palette ID from preview-catalog.
    #[arg(long, value_name = "ID")]
    pub palette: Option<String>,
}

impl PreviewSelection {
    pub(crate) fn specified(&self) -> bool {
        self.shader.is_some() || self.palette.is_some()
    }
}

pub(crate) struct Catalog {
    shaders: Vec<String>,
    palettes: Vec<String>,
    shader: String,
    palette: String,
}

impl Catalog {
    pub(crate) fn resolve(
        cfg: &Config,
        shaders: &ShaderManager,
        palettes: &PaletteManager,
    ) -> anyhow::Result<Self> {
        let shader_names = entries(
            crate::resolve_shader_playlist(cfg, &cfg.general.shader_playlist).with_context(
                || format!("unknown shader playlist {:?}", cfg.general.shader_playlist),
            )?,
            shaders.list(),
            &cfg.general.shader,
            "shader",
        )?;
        let mut playlist = crate::resolve_palette_playlist(cfg, &cfg.general.palette_playlist)
            .with_context(|| {
                format!(
                    "unknown palette playlist {:?}",
                    cfg.general.palette_playlist
                )
            })?;
        // A saved playlist can outlive its optional provider. Fall back to the
        // normal catalog when the provider was its only entry.
        if !playlist.is_empty()
            && playlist
                .iter()
                .all(|name| name == crate::palette_provider::ID)
            && palettes.get(crate::palette_provider::ID).is_none()
        {
            playlist = vec!["all".into()];
        }
        let palette_names = entries(playlist, palettes.list(), &cfg.general.palette, "palette")?;
        let default = |items: &[String], configured: &str| {
            items
                .iter()
                .find(|name| name.as_str() == configured)
                .unwrap_or(&items[0])
                .clone()
        };
        Ok(Self {
            shader: default(&shader_names, &cfg.general.shader),
            palette: palette_names
                .iter()
                .find(|name| name.as_str() == cfg.general.palette)
                .or_else(|| {
                    palette_names
                        .iter()
                        .find(|name| name.as_str() != crate::palette_provider::ID)
                })
                .unwrap_or(&palette_names[0])
                .clone(),
            shaders: shader_names,
            palettes: palette_names,
        })
    }

    pub(crate) fn print(&self) -> anyhow::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(b"{\"shaders\":")?;
        json_array(&mut out, &self.shaders)?;
        out.write_all(b",\"palettes\":")?;
        json_array(&mut out, &self.palettes)?;
        out.write_all(b",\"shader\":")?;
        json_string(&mut out, &self.shader)?;
        out.write_all(b",\"palette\":")?;
        json_string(&mut out, &self.palette)?;
        out.write_all(b"}\n")?;
        Ok(())
    }

    pub(crate) fn select(
        &self,
        cfg: &mut Config,
        choices: &PreviewSelection,
    ) -> anyhow::Result<()> {
        let shader = choices.shader.as_deref().unwrap_or(&self.shader);
        let palette = choices.palette.as_deref().unwrap_or(&self.palette);
        ensure!(
            self.shaders.iter().any(|name| name == shader),
            "shader {shader:?} is not in the active playlist"
        );
        ensure!(
            self.palettes.iter().any(|name| name == palette),
            "palette {palette:?} is not in the active playlist"
        );
        cfg.general.shader = shader.to_owned();
        cfg.general.palette = palette.to_owned();
        Ok(())
    }
}

fn json_array(out: &mut impl Write, values: &[String]) -> io::Result<()> {
    out.write_all(b"[")?;
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.write_all(b",")?;
        }
        json_string(out, value)?;
    }
    out.write_all(b"]")
}

fn json_string(out: &mut impl Write, value: &str) -> io::Result<()> {
    out.write_all(b"\"")?;
    for ch in value.chars() {
        match ch {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(br#"\\"#)?,
            c if c <= '\u{1f}' => write!(out, "\\u{:04x}", u32::from(c))?,
            c => write!(out, "{c}")?,
        }
    }
    out.write_all(b"\"")
}

fn entries(
    configured: Vec<String>,
    known: Vec<&str>,
    default: &str,
    kind: &str,
) -> anyhow::Result<Vec<String>> {
    let mut result = Vec::new();
    let valid_id = |candidate: &str| {
        !candidate.is_empty()
            && candidate.len() <= MAX_NAME_BYTES
            && !candidate.chars().any(char::is_control)
            && !matches!(candidate, "random" | "cycle" | "all")
    };
    let all = configured.iter().any(|name| name == "all");
    let candidates = if all {
        known.clone()
    } else {
        configured.iter().map(String::as_str).collect()
    };
    for candidate in candidates {
        if known.contains(&candidate)
            && valid_id(candidate)
            && !result.iter().any(|name| name == candidate)
        {
            if result.len() == MAX_ENTRIES {
                break;
            }
            result.push(candidate.to_owned());
        }
    }
    if result.is_empty() {
        bail!("the active {kind} playlist has no usable entries");
    }
    // If the implicit-all catalog reaches its bound, keep an explicitly named
    // active entry available instead of arbitrarily changing the initial choice.
    if all
        && !result.iter().any(|name| name == default)
        && known.contains(&default)
        && valid_id(default)
    {
        if result.len() == MAX_ENTRIES {
            result.pop();
        }
        result.push(default.to_owned());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_playlist_preserves_valid_order_and_cannot_leak_stock_entries() {
        let known = vec!["julia", "kaleidoscope", "sunset", "frost"];
        assert_eq!(
            entries(
                vec![
                    "frost".into(),
                    "missing".into(),
                    "sunset".into(),
                    "frost".into()
                ],
                known.clone(),
                "julia",
                "shader"
            )
            .unwrap(),
            ["frost", "sunset"]
        );
        assert!(entries(vec!["unknown".into()], known, "julia", "shader").is_err());
    }

    #[test]
    fn all_list_enumerates_only_known_safe_ids_with_a_bound() {
        let known: Vec<String> = (0..MAX_ENTRIES + 10)
            .map(|i| format!("shader-{i:04}"))
            .collect();
        let known_names: Vec<&str> = known.iter().map(String::as_str).collect();
        let default = known.last().unwrap();
        let output = entries(vec!["all".into()], known_names, default, "shader").unwrap();
        assert_eq!(output.len(), MAX_ENTRIES);
        assert_eq!(output.last(), Some(default));
    }

    #[test]
    fn selections_are_literal_ids_and_invalid_pairs_leave_config_unchanged() {
        let catalog = Catalog {
            shaders: vec!["julia".into()],
            palettes: vec!["rainbow".into()],
            shader: "julia".into(),
            palette: "rainbow".into(),
        };
        let mut cfg = Config::default();
        let invalid = PreviewSelection {
            shader: Some("/tmp/a.frag".into()),
            palette: None,
        };
        assert!(catalog.select(&mut cfg, &invalid).is_err());
        let choice = PreviewSelection {
            shader: Some("julia".into()),
            palette: None,
        };
        catalog.select(&mut cfg, &choice).unwrap();
        assert_eq!(cfg.general.shader, "julia");
        assert_eq!(cfg.general.palette, "rainbow");
    }
}
