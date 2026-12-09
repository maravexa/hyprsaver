//! Persistence for the profile opened by the windowed preview.
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{ensure, Context, Result};
use toml::{Table, Value};

use crate::{config::Config, palette::Palette};

pub struct PlaylistEdit<'a> {
    pub shader_name: &'a str,
    pub palette_name: &'a str,
    pub shaders: &'a [String],
    pub palettes: &'a [String],
    pub shader_interval: u64,
    pub palette_interval: u64,
    pub random: bool,
}

fn read_profile(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(source) => Ok(Some(source)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn update_profile(path: &Path, edit: impl FnOnce(&mut Table) -> Result<()>) -> Result<String> {
    let source = read_profile(path).with_context(|| format!("read {}", path.display()))?;
    let mut doc = source.as_deref().unwrap_or_default().parse::<Table>()?;
    toml::from_str::<Config>(source.as_deref().unwrap_or_default())?;
    edit(&mut doc)?;
    let updated = toml::to_string_pretty(&doc)?;
    toml::from_str::<Config>(&updated)?;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(updated.as_bytes())?;
    if source.is_some() {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            metadata.is_file(),
            "{} is no longer a regular file",
            path.display()
        );
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.as_file().sync_all()?;

    if source.is_some() {
        ensure!(
            read_profile(path)? == source,
            "{} changed during save; retry",
            path.display()
        );
        file.persist(path).map_err(|error| error.error)?;
    } else {
        file.persist_noclobber(path).map_err(|error| error.error)?;
    }
    Ok(path.display().to_string())
}

fn table<'a>(doc: &'a mut Table, key: &str) -> Result<&'a mut Table> {
    doc.entry(key.to_owned())
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .with_context(|| format!("{key} must be a TOML table"))
}

fn merge_playlist(doc: &mut Table, playlist: &PlaylistEdit<'_>, clear: (bool, bool)) -> Result<()> {
    let general = table(doc, "general")?;
    general.insert(
        "shader_cycle_interval".into(),
        i64::try_from(playlist.shader_interval)?.into(),
    );
    general.insert(
        "palette_cycle_interval".into(),
        i64::try_from(playlist.palette_interval)?.into(),
    );
    general.insert(
        "cycle_order".into(),
        if playlist.random {
            "random"
        } else {
            "sequential"
        }
        .into(),
    );
    let mut entries = Vec::new();
    for (kind, name, items, list_key, allow_empty) in [
        (
            "shader",
            playlist.shader_name,
            playlist.shaders,
            "shaders",
            clear.0,
        ),
        (
            "palette",
            playlist.palette_name,
            playlist.palettes,
            "palettes",
            clear.1,
        ),
    ] {
        if items.is_empty() && !allow_empty {
            continue;
        }
        let name = name.trim();
        let name = if name.is_empty() { "custom" } else { name };
        general.insert(format!("{kind}_playlist"), name.into());
        general.insert(kind.into(), "cycle".into());
        entries.push((name, items, list_key));
    }
    for (name, items, key) in entries {
        let playlists = table(doc, "playlists")?;
        table(playlists, name)?.insert(key.into(), items.to_vec().into());
    }
    Ok(())
}

pub fn save_playlist(
    path: &Path,
    playlist: &PlaylistEdit<'_>,
    clear: (bool, bool),
) -> Result<String> {
    update_profile(path, |doc| merge_playlist(doc, playlist, clear))
}

pub fn save_palette(path: &Path, name: &str, palette: &Palette) -> Result<String> {
    let name = name.trim();
    ensure!(!name.is_empty(), "palette name cannot be empty");
    ensure!(
        !name
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '.' | '[' | ']')),
        "palette name cannot contain whitespace or . [ ]"
    );
    update_profile(path, |doc| {
        let entry = table(table(doc, "palettes")?, name)?;
        for (key, vector) in [
            ("a", palette.a),
            ("b", palette.b),
            ("c", palette.c),
            ("d", palette.d),
        ] {
            entry.insert(key.into(), vector.map(f64::from).to_vec().into());
        }
        Ok(())
    })
}

pub fn save_preview(
    path: &Path,
    shader: &str,
    palette: Option<&str>,
    speed: f32,
) -> Result<String> {
    update_profile(path, |doc| {
        let general = table(doc, "general")?;
        general.insert("shader".into(), shader.into());
        if let Some(palette) = palette {
            general.insert("palette".into(), palette.into());
        }
        general.insert("speed_scale".into(), f64::from(speed).into());
        Ok(())
    })
}

pub fn save_window_size(path: &Path, width: u32, height: u32) -> Result<String> {
    update_profile(path, |doc| {
        let general = table(doc, "general")?;
        general.insert("preview_width".into(), i64::from(width).into());
        general.insert("preview_height".into(), i64::from(height).into());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_merge_into_one_profile_without_pinning_an_inherited_palette() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("custom.toml");
        fs::write(&path, "[extension]\nkeep = true\n")?;
        let playlist = PlaylistEdit {
            shader_name: "test",
            palette_name: "test",
            shaders: &["julia".into()],
            palettes: &["frost".into()],
            shader_interval: 300,
            palette_interval: 60,
            random: false,
        };
        save_palette(&path, "custom", &Palette::default())?;
        save_preview(&path, "julia", None, 1.25)?;
        let doc = fs::read_to_string(&path)?.parse::<Table>()?;
        assert!(doc["general"].get("palette").is_none());
        assert!(doc["general"].get("palette_playlist").is_none());
        assert!(doc["general"].get("shader_playlist").is_none());
        assert!(doc.get("playlists").is_none());
        assert_eq!(doc["extension"]["keep"].as_bool(), Some(true));

        save_playlist(&path, &playlist, (false, false))?;
        save_window_size(&path, 1000, 600)?;
        let source = fs::read_to_string(&path)?;
        let config: Config = toml::from_str(&source)?;
        assert_eq!(config.general.preview_width, 1000);
        assert_eq!(config.general.palette, "cycle");
        assert_eq!(config.playlists["test"].palettes, ["frost"]);
        assert!(config.palettes.contains_key("custom"));
        Ok(())
    }

    #[test]
    fn each_save_preserves_other_profile_scopes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("custom.toml");
        let original = r#"
[general]
shader = "julia"
palette = "rainbow"
shader_playlist = "active"
palette_playlist = "active"
[playlists.active]
shaders = ["aurora"]
palettes = ["frost"]
[extension]
keep = true
"#;
        fs::write(&path, original)?;
        save_preview(&path, "oscilloscope", Some("groovy"), 1.5)?;
        let preview = fs::read_to_string(&path)?.parse::<Table>()?;
        let before = original.parse::<Table>()?;
        assert_eq!(preview["playlists"], before["playlists"]);
        assert_eq!(
            preview["general"]["shader"],
            Value::String("oscilloscope".into())
        );

        save_palette(&path, "custom", &Palette::default())?;
        let palette = fs::read_to_string(&path)?.parse::<Table>()?;
        assert_eq!(palette["general"], preview["general"]);
        assert_eq!(palette["playlists"], preview["playlists"]);

        let editing = PlaylistEdit {
            shader_name: "active",
            palette_name: "active",
            shaders: &[],
            palettes: &["frost".into(), "groovy".into()],
            shader_interval: 90,
            palette_interval: 30,
            random: false,
        };
        save_playlist(&path, &editing, (true, false))?;
        let list = fs::read_to_string(&path)?.parse::<Table>()?;
        assert!(list["playlists"]["active"]["shaders"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            list["playlists"]["active"]["palettes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(list["palettes"], palette["palettes"]);
        assert_eq!(list["extension"], before["extension"]);
        Ok(())
    }

    #[test]
    fn invalid_input_and_intervening_edit_are_preserved() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("custom.toml");
        for invalid in ["general=[", "general=42", "[general]\npreview_width='wide'"] {
            fs::write(&path, invalid)?;
            assert!(save_window_size(&path, 1000, 600).is_err());
            assert_eq!(fs::read_to_string(&path)?, invalid);
        }
        fs::write(&path, "external=1")?;
        assert!(update_profile(&path, |_| {
            fs::write(&path, "external=2")?;
            Ok(())
        })
        .is_err());
        assert_eq!(fs::read_to_string(&path)?, "external=2");
        Ok(())
    }
}
