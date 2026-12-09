//! Read the optional HyprDeck palette provider without changing either profile.
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::palette::{gradient_to_lut, parse_hex_color, GradientStop, PaletteEntry};

pub(crate) const ID: &str = "vexa-midnight";
const DEADLINE: Duration = Duration::from_millis(600);
const MAX_REPLY: usize = 512;

#[derive(Deserialize)]
struct Export {
    version: u32,
    id: String,
    colors: [String; 4],
}

fn parse(source: &str) -> Option<PaletteEntry> {
    let export: Export = toml::from_str(source).ok()?;
    if export.version != 1 || export.id != ID {
        return None;
    }
    let mut stops = Vec::with_capacity(export.colors.len());
    for (index, color) in export.colors.iter().enumerate() {
        // Deck uses optional RGBA for UI; a shader LUT stores RGB.
        let hex = color.strip_prefix('#').unwrap_or(color);
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        stops.push(GradientStop {
            position: index as f32 / 3.0,
            color: parse_hex_color(&format!("#{}", &hex[..6])).ok()?,
        });
    }
    gradient_to_lut(&stops).ok().map(PaletteEntry::Lut)
}

pub(crate) fn read() -> Option<PaletteEntry> {
    let started = Instant::now();
    let (mut input, output) = UnixStream::pair().ok()?;
    let output: OwnedFd = output.into();
    let mut child = Command::new("hyprdeck")
        .args(["--export-palette", ID])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(output))
        .spawn()
        .ok()?;
    let result = (|| {
        let mut bytes = Vec::new();
        let mut buffer = [0; MAX_REPLY];
        loop {
            let remaining = DEADLINE.checked_sub(started.elapsed())?;
            input.set_read_timeout(Some(remaining)).ok()?;
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) if bytes.len() + count <= MAX_REPLY => {
                    bytes.extend_from_slice(&buffer[..count]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                _ => return None,
            }
        }
        while started.elapsed() < DEADLINE {
            if let Some(status) = child.try_wait().ok()? {
                if status.success() {
                    return parse(std::str::from_utf8(&bytes).ok()?);
                }
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_palette_is_opt_in_and_accepts_only_v1_with_the_expected_id() {
        let payload = r##"version=1
id="vexa-midnight"
colors=["#000000", "#11223388", "#abcdef", "#ffffff"]
"##;
        let entry = parse(payload).unwrap();
        assert!(parse(&payload.replace("version=1", "version=2")).is_none());
        assert!(parse(&payload.replace(ID, "unrelated")).is_none());
        assert!(parse(&payload.replace("#11223388", "#112233zz")).is_none());

        let mut manager = crate::palette::PaletteManager::default();
        manager.insert_provided(entry);
        assert!(manager.get(ID).is_some() && manager.list().contains(&ID));
        assert!(!manager.automatic_names().any(|name| name == ID));
        assert!(!manager.effective_playlist().contains(&ID.to_owned()));
        manager.set_playlist(vec![ID.into()]);
        assert_eq!(manager.current_cycle_name(), Some(ID));
        manager.insert_cosine(ID.into(), crate::palette::Palette::default());
        assert!(!manager.provided_only(ID));
        assert!(manager.automatic_names().any(|name| name == ID));
    }
}
