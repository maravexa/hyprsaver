//! A private-consumer-friendly raw frame stream. It never binds a display.
use std::io::{self, Write};
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::config::Config;
use crate::cycle::{CycleConfig, CycleEvent, CycleManager, CycleOrder};
use crate::palette::{resolve_palette_name, PaletteManager};
use crate::renderer::{OffscreenTarget, Renderer};
use crate::shaders::{resolve_shader_alias, ShaderManager};

pub(crate) const MAGIC: &[u8; 8] = b"HSPR\x01\x00\x00\x00";
pub(crate) const SIDE: u32 = 128;

#[derive(clap::Args, Debug)]
pub struct StreamArgs {
    #[command(flatten)]
    pub(crate) selection: crate::preview_catalog::PreviewSelection,
    /// Stop after this many frames. With no limit, stream until stdout closes.
    #[arg(long)]
    frames: Option<u32>,
}

fn select_shader(config: &Config, manager: &ShaderManager) -> String {
    let name = config.general.shader.as_str();
    match name {
        "random" => manager.random().0.to_owned(),
        "cycle" => manager.current_cycle_name().unwrap_or("julia").to_owned(),
        name if manager.get(name).is_some() => name.to_owned(),
        name => resolve_shader_alias(name).unwrap_or("julia").to_owned(),
    }
}

fn vertical_swap(rgba: &mut [u8]) {
    let stride = SIDE as usize * 4;
    for row in 0..SIDE as usize / 2 {
        let other = (SIDE as usize - row - 1) * stride;
        let (top, bottom) = rgba.split_at_mut(other);
        top[row * stride..(row + 1) * stride].swap_with_slice(&mut bottom[..stride]);
    }
}

fn load_shader(renderer: &mut Renderer, manager: &ShaderManager, name: &str) -> anyhow::Result<()> {
    renderer.load_shader(
        manager
            .get_compiled(name)
            .with_context(|| format!("unknown shader {name:?}"))?,
    )
}

pub fn run(
    args: &StreamArgs,
    config: &Config,
    shaders: &ShaderManager,
    palettes: &PaletteManager,
) -> anyhow::Result<()> {
    let general = &config.general;
    let shader = select_shader(config, shaders);
    let palette = resolve_palette_name(&general.palette, palettes, true);
    let mut shader_playlist = if general.shader == "cycle" {
        shaders.effective_playlist()
    } else {
        vec![]
    };
    if shader_playlist.is_empty() {
        shader_playlist.push(shader);
    }
    let mut palette_playlist = if general.palette == "cycle" {
        palettes.effective_playlist()
    } else {
        vec![]
    };
    if palette_playlist.is_empty() {
        palette_playlist.push(palette);
    }
    let mut cycle = CycleManager::new(CycleConfig {
        shader_playlist,
        palette_playlist,
        shader_interval: Duration::from_secs(general.shader_cycle_interval.max(1)),
        palette_interval: Duration::from_secs(general.palette_cycle_interval.max(1)),
        order: CycleOrder::from_str(&general.cycle_order),
    });
    let (gl, _egl) = crate::headless_egl::init().context("headless EGL unavailable")?;
    let mut renderer = Renderer::new(gl).context("initialising the preview renderer")?;
    let target = OffscreenTarget::new(renderer.gl(), SIDE, SIDE);
    let mut stdout = io::stdout().lock();
    let result = (|| -> anyhow::Result<()> {
        load_shader(&mut renderer, shaders, cycle.current_shader())?;
        let palette = palettes
            .get(cycle.current_palette())
            .context("preview palette unavailable")?;
        renderer.set_palette(palette)?;
        renderer.set_alpha(1.);
        stdout.write_all(MAGIC)?;
        stdout.flush()?;
        let interval = Duration::from_secs_f64(1. / f64::from(general.fps.clamp(1, 24)));
        let mut time_zero = Instant::now();
        let mut frame = 0_u64;
        let mut total = 0_u64;
        let mut palette_transition = None::<(Instant, String)>;
        let blend_seconds = general.palette_transition_duration.max(0.);
        loop {
            if args.frames.is_some_and(|limit| total >= u64::from(limit)) {
                return Ok(());
            }
            let now = Instant::now();
            for event in cycle.tick(now) {
                match event {
                    CycleEvent::ShaderChange(name) => {
                        load_shader(&mut renderer, shaders, &name)?;
                        time_zero = now;
                        frame = 0;
                    }
                    CycleEvent::PaletteChange(name) => {
                        let next = palettes.get(&name).context("preview palette unavailable")?;
                        if blend_seconds > 0. {
                            renderer.begin_transition(next)?;
                            palette_transition = Some((now, name));
                        } else {
                            renderer.set_palette(next)?;
                        }
                    }
                }
            }
            if let Some((started, next)) = &palette_transition {
                let blend = now.saturating_duration_since(*started).as_secs_f32() / blend_seconds;
                if blend >= 1. {
                    renderer
                        .set_palette(palettes.get(next).context("preview palette unavailable")?)?;
                    palette_transition = None;
                } else {
                    renderer.set_blend(blend);
                }
            }
            let mut rgba = renderer.render_and_capture(
                target.fbo,
                [SIDE, SIDE],
                now.saturating_duration_since(time_zero).as_secs_f32(),
                frame,
            )?;
            vertical_swap(&mut rgba);
            stdout.write_all(&rgba)?;
            stdout.flush()?;
            frame += 1;
            total += 1;
            std::thread::sleep(interval.saturating_sub(now.elapsed()));
        }
    })();
    target.destroy(renderer.gl());
    renderer.destroy();
    if result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<io::Error>())
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
    {
        return Ok(());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream_rows_are_top_first_without_reordering_their_pixels() {
        let stride = SIDE as usize * 4;
        let mut rgba: Vec<u8> = (0..SIDE)
            .flat_map(|row| std::iter::repeat_n(row as u8, stride))
            .collect();
        vertical_swap(&mut rgba);
        assert!(rgba[..stride].iter().all(|c| *c == 127));
        assert!(rgba[127 * stride..].iter().all(|c| *c == 0));
    }
}
