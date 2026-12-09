# HyprSaver

HyprSaver renders animated GLSL screensavers across your Hyprland displays. Hypridle can start it on inactivity, and hyprlock handles authentication.

[![CI](https://img.shields.io/github/actions/workflow/status/maravexa/hyprsaver/ci.yml?label=CI)](https://github.com/maravexa/hyprsaver/actions)
[![Crates.io](https://img.shields.io/crates/v/hyprsaver)](https://crates.io/crates/hyprsaver)
[![AUR](https://img.shields.io/aur/version/hyprsaver)](https://aur.archlinux.org/packages/hyprsaver)

![Aurora shader in HyprSaver](https://maravexa.github.io/hyprsaver/gallery/aurora.webp)

[Browse the shader gallery](docs/shader-gallery.md).

## Requirements and quick start

The screensaver and preview window require a Wayland session with Hyprland
and working EGL/OpenGL ES drivers. Headless capture and benchmarks use
surfaceless EGL. Source builds need Rust 1.88 or newer, pkg-config, and
Wayland, EGL/OpenGL, and xkbcommon development libraries.

```sh
cargo install --locked hyprsaver
hyprsaver --preview --shader julia
```

Arch users can install `hyprsaver` from the AUR. See the
[installation guide](docs/guide.md#installation) for source, Debian, RPM, and
Nix instructions.

## Configuration

HyprSaver reads `$XDG_CONFIG_HOME/hypr/hyprsaver.toml`, normally under
`~/.config`. `--config PATH` selects a profile explicitly, and the legacy
`hyprsaver/config.toml` path is still accepted. The
[preview editor](docs/guide.md#preview-mode--control-panel) keeps the shader
visible while you edit and saves only the active tab to the profile it opened.
Start with the
[annotated example](examples/hyprsaver.toml) or run with defaults.

If available, HyprCube's saved palette or installed Vexa preset supplies the
automatic shader gradient. Explicit palettes, playlist settings and CLI
options take precedence. Reopen the app to reread palette TOML. Shader file
changes are picked up in a running preview.

When HyprDeck is installed and configured for Vexa, HyprSaver also offers
`vexa-midnight` in Preview and in named playlists. Select it explicitly.
HyprDeck reads the current HyprCube colors. Open a new preview after changing
Appearance to pick up the new gradient. Existing palette selections and any
local palette with the same ID take precedence.

## Integrations

Use [hypridle and hyprlock](docs/guide.md#integration-with-hyprland) for idle
activation and locking. HyprDeck can embed the
[preview stream](docs/guide.md#cli-reference), and HyprCube can edit settings.

## Documentation and license

- [Configuration and CLI](docs/guide.md#configuration)
- [Shader authoring](docs/guide.md#writing-custom-shaders)
- [Changelog](CHANGELOG.md) and [backlog](docs/backlog.md)
- [Contributing](CONTRIBUTING.md) and [acknowledgments](docs/acknowledgments.md)
- [MIT License](LICENSE)
