//! Visual vocabulary for the native Saver editor, independent of shader palettes.
use crate::shared_colors::SharedColors;
use egui::{Color32, Context, Stroke, Visuals};

pub(crate) fn install(ctx: &Context) {
    let shared = dirs::config_dir()
        .and_then(|dir| SharedColors::read(&dir))
        .or_else(SharedColors::installed_default);
    let visual = visuals(shared.as_ref());
    let primary_ink = shared
        .as_ref()
        .and_then(|c| color(c.control_primary_ink.as_deref().unwrap_or(&c.background)))
        .filter(|&ink| contrast(ink, visual.hyperlink_color) >= 4.5)
        .unwrap_or_else(|| on_color(visual.hyperlink_color));
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("primary-ink"), primary_ink));
    ctx.set_visuals(visual);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.interact_size.y = 24.0;
    });
}

/// Egui 0.29 draws selected buttons without interaction visuals. Draw a
/// separate outline so keyboard focus is visible even on the active tab.
pub(crate) fn focus_ring(ui: &egui::Ui, response: &egui::Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            5.0,
            Stroke::new(1.5_f32, action_accent(ui)),
        );
    }
}

pub(crate) fn action_accent(ui: &egui::Ui) -> Color32 {
    ui.visuals().hyperlink_color
}

pub(crate) fn tab(ui: &mut egui::Ui, text: &str, selected: bool, width: f32) -> egui::Response {
    let button = egui::Button::new(text)
        .min_size(egui::vec2(width, 29.0))
        .rounding(5.0);
    let response = ui.add(if selected {
        button.fill(ui.visuals().selection.bg_fill)
    } else {
        button
    });
    if selected {
        let rect = response.rect;
        ui.painter().line_segment(
            [
                egui::pos2(rect.left() + 12.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 12.0, rect.bottom() - 2.0),
            ],
            Stroke::new(2.0_f32, action_accent(ui)),
        );
    }
    focus_ring(ui, &response);
    response
}

pub(crate) fn button(
    ui: &mut egui::Ui,
    text: &str,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    let ink = ui
        .ctx()
        .data(|data| data.get_temp(egui::Id::new("primary-ink")))
        .unwrap_or_else(|| on_color(action_accent(ui)));
    let mut button = egui::Button::new(if primary && enabled {
        egui::RichText::new(text).strong().color(ink)
    } else {
        egui::RichText::new(text)
    })
    .min_size(egui::vec2(0.0, 29.0))
    .rounding(5.0);
    if primary && enabled {
        button = button.fill(action_accent(ui));
    }
    let response = ui.add_enabled(enabled, button);
    focus_ring(ui, &response);
    response
}

fn color(value: &str) -> Option<Color32> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    let rgb = match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok()?,
        // The editor is opaque to keep controls readable over bright shaders.
        8 => u32::from_str_radix(hex, 16).ok()? >> 8,
        _ => return None,
    };
    Some(Color32::from_rgb(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
    ))
}

/// Choose the higher WCAG contrast against an opaque action fill.
fn lightness(fill: Color32) -> f64 {
    fn channel(v: u8) -> f64 {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(fill.r()) + 0.7152 * channel(fill.g()) + 0.0722 * channel(fill.b())
}

fn contrast(a: Color32, b: Color32) -> f64 {
    let (a, b) = (lightness(a), lightness(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn on_color(fill: Color32) -> Color32 {
    if contrast(fill, Color32::BLACK) >= contrast(fill, Color32::WHITE) {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

fn visuals(shared: Option<&SharedColors>) -> Visuals {
    let select = |get: fn(&SharedColors) -> &str, fallback| {
        shared.and_then(|s| color(get(s))).unwrap_or(fallback)
    };
    let surface = select(|s| &s.surface, Color32::from_rgb(36, 40, 50));
    let panel = select(
        |s| s.card_background.as_deref().unwrap_or(&s.background),
        Color32::from_rgb(18, 18, 24),
    );
    let accent = select(|s| &s.accent, Color32::from_rgb(131, 172, 250));
    let foreground = select(|s| &s.foreground, Color32::from_gray(235));
    let separator = select(
        |s| s.control_border.as_deref().unwrap_or(&s.overlay),
        Color32::from_gray(95),
    );
    let selection = shared
        .and_then(|s| s.selection.as_deref())
        .and_then(color)
        .unwrap_or(Color32::from_rgb(39, 61, 92));
    let mut visual = Visuals::dark();
    visual.panel_fill = panel;
    visual.hyperlink_color = accent;
    visual.window_fill = panel;
    visual.faint_bg_color = surface;
    visual.override_text_color = Some(foreground);
    visual.selection.bg_fill = selection;
    visual.selection.stroke = Stroke::new(1.0_f32, on_color(selection));
    visual.widgets.inactive.weak_bg_fill = surface;
    visual.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, separator);
    visual.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, separator);
    visual.widgets.hovered.weak_bg_fill = surface.lerp_to_gamma(foreground, 0.075);
    visual.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, separator);
    visual.widgets.active.weak_bg_fill = surface.lerp_to_gamma(panel, 0.58);
    visual.widgets.active.bg_stroke = Stroke::new(1.0_f32, separator);
    visual.widgets.open.weak_bg_fill = surface;
    visual.widgets.open.bg_stroke = Stroke::new(1.0_f32, separator);
    visual
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_shared_panel_tokens_without_alpha() {
        let shared =
            SharedColors::parse(include_str!("../tests/fixtures/palette-v1-current.toml")).unwrap();
        let v = visuals(Some(&shared));
        assert_eq!(v.panel_fill, color(&shared.background).unwrap());
        assert_eq!(
            v.selection.bg_fill,
            color(shared.selection.as_deref().unwrap()).unwrap()
        );
        assert_eq!(v.hyperlink_color, color(&shared.accent).unwrap());
        assert_ne!(v.widgets.hovered.weak_bg_fill, v.hyperlink_color);
        assert_ne!(v.widgets.active.weak_bg_fill, v.hyperlink_color);
        assert_eq!(color("#6adefa10"), Some(Color32::from_rgb(106, 222, 250)));
    }

    #[test]
    fn action_labels_automatically_contrast_with_dark_or_bright_brand_colors() {
        assert_eq!(on_color(Color32::from_rgb(106, 222, 250)), Color32::BLACK);
        assert_eq!(on_color(Color32::from_rgb(11, 21, 43)), Color32::WHITE);
        let fallback = visuals(None);
        assert_ne!(fallback.panel_fill, fallback.selection.bg_fill);
        assert_eq!(
            fallback.selection.stroke.color,
            on_color(fallback.selection.bg_fill)
        );
    }
}
