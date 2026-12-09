use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, Default)]
pub(crate) struct SharedColors {
    pub background: String,
    pub foreground: String,
    pub accent: String,
    pub urgent: String,
    pub surface: String,
    pub overlay: String,
    pub emphasis: Option<String>,
    pub muted: Option<String>,
    pub selection: Option<String>,
    pub panel_background: Option<String>,
    pub panel_foreground: Option<String>,
    pub panel_accent: Option<String>,
    pub panel_separator: Option<String>,
    pub panel_active: Option<String>,
    pub panel_inactive: Option<String>,
    pub panel_active_text: Option<String>,
    pub card_background: Option<String>,
    pub control_border: Option<String>,
    pub control_primary_ink: Option<String>,
}

impl SharedColors {
    pub fn read(config_home: &Path) -> Option<Self> {
        let file = std::fs::read_to_string(config_home.join("hypr/hyprcube-palette.toml")).ok()?;
        Self::parse(&file)
    }

    /// The HyprCube installation owns the canonical Vexa preset.
    pub fn installed_default() -> Option<Self> {
        Self::installed_default_in(
            std::env::var_os("XDG_DATA_HOME"),
            std::env::var_os("HOME"),
            std::env::var_os("XDG_DATA_DIRS"),
        )
    }

    fn installed_default_in(
        data_home: Option<std::ffi::OsString>,
        home: Option<std::ffi::OsString>,
        data_dirs: Option<std::ffi::OsString>,
    ) -> Option<Self> {
        let home = data_home
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                home.as_deref()
                    .map(Path::new)
                    .filter(|path| path.is_absolute())
                    .map(|path| path.join(".local/share"))
            });
        let dirs = data_dirs
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        home.into_iter()
            .chain(std::env::split_paths(&dirs))
            .filter(|path| path.is_absolute())
            .filter_map(|dir| std::fs::read_to_string(dir.join("hyprcube/palettes/vexa.toml")).ok())
            .find_map(|file| Self::parse(&file))
    }

    pub(crate) fn parse(file: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct Document {
            #[serde(default = "legacy_version")]
            version: u32,
            colors: SharedColors,
        }
        fn legacy_version() -> u32 {
            1
        }
        let doc: Document = toml::from_str(file).ok()?;
        let c = doc.colors;
        let valid = [
            &c.background,
            &c.foreground,
            &c.accent,
            &c.urgent,
            &c.surface,
            &c.overlay,
        ]
        .into_iter()
        .chain(
            [
                c.emphasis.as_ref(),
                c.muted.as_ref(),
                c.selection.as_ref(),
                c.panel_background.as_ref(),
                c.panel_foreground.as_ref(),
                c.panel_accent.as_ref(),
                c.panel_separator.as_ref(),
                c.panel_active.as_ref(),
                c.panel_inactive.as_ref(),
                c.panel_active_text.as_ref(),
                c.card_background.as_ref(),
                c.control_border.as_ref(),
                c.control_primary_ink.as_ref(),
            ]
            .into_iter()
            .flatten(),
        )
        .all(|s| {
            let hex = s.strip_prefix('#').unwrap_or(s);
            matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
        });
        (doc.version == 1 && valid).then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LEGACY: &str = include_str!("../tests/fixtures/palette-v1-legacy.toml");
    const VEXA: &str = include_str!("../tests/fixtures/palette-v1-current.toml");

    #[test]
    fn covers_the_shared_document_contract() {
        assert_eq!(SharedColors::parse(LEGACY).unwrap().accent, "#1166cc88");
        let explicit = format!("version=1\n{LEGACY}");
        assert!(SharedColors::parse(&explicit).is_some());
        let vexa = SharedColors::parse(VEXA).unwrap();
        assert_eq!(vexa.emphasis.as_deref(), Some("#1456ab"));
        assert_eq!(vexa.panel_active_text.as_deref(), Some("#102030"));

        for prefix in ["version=2", "version=0", "version='one'"] {
            assert!(SharedColors::parse(&format!("{prefix}\n{LEGACY}")).is_none());
        }
        assert!(SharedColors::parse(&LEGACY.replace("#1166cc88", "invalid")).is_none());
        assert!(SharedColors::parse(
            &VEXA.replace("emphasis = \"#1456ab\"", "emphasis = \"invalid\"")
        )
        .is_none());
        assert!(SharedColors::parse("").is_none());
    }

    #[test]
    fn installed_lookup_uses_valid_absolute_paths_in_order() -> anyhow::Result<()> {
        let fixture = tempfile::tempdir()?;
        let home = fixture.path().join("home");
        let first = fixture.path().join("first");
        let second = fixture.path().join("second");
        for base in [&home.join(".local/share"), &first, &second] {
            std::fs::create_dir_all(base.join("hyprcube/palettes"))?;
        }
        let relative = "hyprcube/palettes/vexa.toml";
        std::fs::write(first.join(relative), "invalid")?;
        std::fs::write(second.join(relative), VEXA)?;
        let dirs = std::env::join_paths([&first, &second])?;
        let resolve = |data_home: &str| {
            SharedColors::installed_default_in(
                Some(data_home.into()),
                Some(home.clone().into_os_string()),
                Some(dirs.clone()),
            )
        };
        assert_eq!(resolve("").unwrap().accent, "#1456ab");
        std::fs::write(home.join(".local/share").join(relative), LEGACY)?;
        assert_eq!(resolve("relative").unwrap().accent, "#1166cc88");
        Ok(())
    }
}
