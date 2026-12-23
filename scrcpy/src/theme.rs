//! The desktop app's design system: fonts, both palettes and every shared widget.
//! Pages take colors from `pal(ui)` and controls from here, never from literals.
use eframe::egui::*;
pub use egui_phosphor::regular as icon;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub struct Palette {
    pub bg: Color32,
    pub side: Color32,
    pub surface: Color32,
    /// Resting fill of buttons and inputs.
    pub raised: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub accent_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    /// Terminal-like surfaces and live previews.
    pub console: Color32,
}

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(244, 247, 248),
    side: Color32::from_rgb(255, 255, 255),
    surface: Color32::from_rgb(255, 255, 255),
    raised: Color32::from_rgb(243, 246, 247),
    hover: Color32::from_rgb(231, 237, 239),
    border: Color32::from_rgb(220, 227, 230),
    text: Color32::from_rgb(20, 32, 36),
    muted: Color32::from_rgb(88, 104, 111),
    accent: Color32::from_rgb(8, 122, 104),
    accent_hover: Color32::from_rgb(6, 101, 86),
    on_accent: Color32::from_rgb(255, 255, 255),
    accent_soft: Color32::from_rgb(222, 243, 238),
    danger: Color32::from_rgb(184, 42, 48),
    danger_soft: Color32::from_rgb(252, 232, 232),
    warn: Color32::from_rgb(143, 86, 0),
    warn_soft: Color32::from_rgb(255, 241, 214),
    console: Color32::from_rgb(247, 249, 250),
};
const DARK: Palette = Palette {
    bg: Color32::from_rgb(13, 19, 21),
    side: Color32::from_rgb(17, 25, 28),
    surface: Color32::from_rgb(21, 30, 33),
    raised: Color32::from_rgb(30, 41, 45),
    hover: Color32::from_rgb(41, 54, 59),
    border: Color32::from_rgb(42, 55, 60),
    text: Color32::from_rgb(229, 237, 239),
    muted: Color32::from_rgb(147, 166, 173),
    accent: Color32::from_rgb(52, 211, 178),
    accent_hover: Color32::from_rgb(98, 226, 198),
    on_accent: Color32::from_rgb(4, 32, 27),
    accent_soft: Color32::from_rgb(20, 56, 50),
    danger: Color32::from_rgb(255, 133, 133),
    danger_soft: Color32::from_rgb(66, 30, 33),
    warn: Color32::from_rgb(245, 190, 92),
    warn_soft: Color32::from_rgb(62, 47, 20),
    console: Color32::from_rgb(10, 15, 17),
};

pub const RADIUS: u8 = 8;
pub const CARD_RADIUS: u8 = 12;

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}
impl Mode {
    pub fn apply(self, ctx: &Context) {
        ctx.set_theme(match self {
            Self::System => ThemePreference::System,
            Self::Light => ThemePreference::Light,
            Self::Dark => ThemePreference::Dark,
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    Neutral,
    Warn,
    Bad,
}
impl Tone {
    /// Foreground and soft background.
    pub fn colors(self, p: &Palette) -> (Color32, Color32) {
        match self {
            Self::Good => (p.accent, p.accent_soft),
            Self::Neutral => (p.muted, p.hover),
            Self::Warn => (p.warn, p.warn_soft),
            Self::Bad => (p.danger, p.danger_soft),
        }
    }
}

pub fn pal(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}
pub fn pal_ctx(ctx: &Context) -> &'static Palette {
    if ctx.style().visuals.dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Must run before the first frame: widgets here use the semibold family.
pub fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_default()).join("Fonts");
    let mut semi = fonts.families[&FontFamily::Proportional].clone();
    for (file, family) in [
        ("segoeui.ttf", Some(FontFamily::Proportional)),
        ("consola.ttf", Some(FontFamily::Monospace)),
        ("seguisb.ttf", None),
    ] {
        // Missing system fonts fall back to the ones built into egui.
        let Ok(bytes) = std::fs::read(dir.join(file)) else {
            continue;
        };
        fonts
            .font_data
            .insert(file.into(), Arc::new(FontData::from_owned(bytes)));
        match family {
            Some(family) => fonts.families.get_mut(&family).unwrap(),
            None => &mut semi,
        }
        .insert(0, file.into());
    }
    fonts.families.insert(semibold(), semi);
    fonts.font_data.insert(
        "phosphor".into(),
        Arc::new(egui_phosphor::Variant::Regular.font_data()),
    );
    for list in fonts.families.values_mut() {
        list.insert(1, "phosphor".into());
    }
    ctx.set_fonts(fonts);
    for (theme, p) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.set_style_of(theme, style(theme, p));
    }
}

fn style(theme: Theme, p: &Palette) -> Style {
    let mut style = Style {
        visuals: theme.default_visuals(),
        ..Default::default()
    };
    let v = &mut style.visuals;
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1_f32, p.border);
    v.window_corner_radius = CARD_RADIUS.into();
    v.menu_corner_radius = RADIUS.into();
    v.extreme_bg_color = p.raised;
    v.faint_bg_color = p.raised;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.danger;
    v.warn_fg_color = p.warn;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.5_f32, p.accent);
    v.slider_trailing_fill = true;
    for (w, fill, edge) in [
        (&mut v.widgets.noninteractive, p.surface, p.border),
        (&mut v.widgets.inactive, p.raised, p.border),
        (&mut v.widgets.hovered, p.hover, p.muted),
        (&mut v.widgets.active, p.hover, p.accent),
        (&mut v.widgets.open, p.hover, p.accent),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1_f32, edge);
        w.fg_stroke = Stroke::new(1_f32, p.text);
        w.corner_radius = RADIUS.into();
        w.expansion = 0.;
    }
    let s = &mut style.spacing;
    s.button_padding = vec2(12., 7.);
    s.item_spacing = vec2(8., 8.);
    s.interact_size.y = 32.;
    s.icon_width = 18.;
    s.combo_width = 120.;
    s.menu_margin = Margin::same(6);
    s.scroll = style::ScrollStyle::thin();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(17., semibold())),
        (TextStyle::Body, FontId::proportional(14.)),
        (TextStyle::Button, FontId::proportional(14.)),
        (TextStyle::Small, FontId::proportional(12.5)),
        (TextStyle::Monospace, FontId::monospace(13.)),
    ]
    .into();
    style
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, semibold()))
}

pub fn card(ui: &Ui) -> Frame {
    let p = pal(ui);
    Frame::new()
        .fill(p.surface)
        .corner_radius(CARD_RADIUS)
        .inner_margin(16)
        .stroke(Stroke::new(1_f32, p.border))
}

/// A card as wide as its parent.
pub fn panel<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let frame = card(ui);
    let r = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(4.);
    r
}

/// Card heading: icon, title, and an optional line that explains the section.
pub fn section(ui: &mut Ui, glyph: &str, title: &str, hint: &str) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(18.).color(p.accent));
        ui.label(RichText::new(title).heading());
    });
    if !hint.is_empty() {
        ui.add(Label::new(RichText::new(hint).small().color(p.muted)).wrap());
    }
    ui.add_space(4.);
}

fn caption(glyph: &str, label: &str) -> String {
    match (glyph, label) {
        ("", _) => label.into(),
        (_, "") => glyph.into(),
        _ => format!("{glyph}  {label}"),
    }
}

/// The one main action of a section. Pass "" for no icon.
pub fn primary(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    primary_if(ui, true, glyph, label)
}

pub fn primary_if(ui: &mut Ui, enabled: bool, glyph: &str, label: &str) -> Response {
    let p = pal(ui);
    // Not a child scope: inside a wrapped row that would squeeze instead of wrapping.
    let before = ui.visuals().widgets.clone();
    let w = &mut ui.visuals_mut().widgets;
    for (state, fill) in [
        (&mut w.inactive, p.accent),
        (&mut w.hovered, p.accent_hover),
        (&mut w.active, p.accent_hover),
        (&mut w.noninteractive, p.accent),
    ] {
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1_f32, fill);
    }
    let text = strong(caption(glyph, label), 14.).color(p.on_accent);
    let r = ui.add_enabled(enabled, Button::new(text).wrap_mode(TextWrapMode::Extend));
    ui.visuals_mut().widgets = before;
    r
}

pub fn button(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    button_if(ui, true, glyph, label)
}

pub fn button_if(ui: &mut Ui, enabled: bool, glyph: &str, label: &str) -> Response {
    let button = Button::new(caption(glyph, label)).wrap_mode(TextWrapMode::Extend);
    ui.add_enabled(enabled, button)
}

/// Interrupts or removes something.
pub fn danger(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    let p = pal(ui);
    ui.add(Button::new(RichText::new(caption(glyph, label)).color(p.danger)).fill(p.danger_soft))
}

/// Icon-only button. `name` is both the tooltip and the accessible name.
pub fn icon_button(ui: &mut Ui, glyph: &str, name: &str) -> Response {
    let r = ui
        .add(Button::new(RichText::new(glyph).size(17.)).min_size(vec2(34., 32.)))
        .on_hover_text(name);
    let enabled = r.enabled();
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, name));
    r
}

pub fn pill(ui: &mut Ui, tone: Tone, text: &str) -> Response {
    let (fg, bg) = tone.colors(pal(ui));
    let galley = WidgetText::from(strong(text, 12.)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    let (rect, r) = ui.allocate_exact_size(galley.size() + vec2(18., 6.), Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    ui.painter().rect_filled(rect, 11, bg);
    ui.painter()
        .galley_with_override_text_color(rect.min + vec2(9., 3.), galley, fg);
    r
}

/// Muted icon and value, for facts under a title.
pub fn meta(ui: &mut Ui, glyph: &str, text: &str) -> Response {
    let color = pal(ui).muted;
    ui.add(Label::new(RichText::new(caption(glyph, text)).small().color(color)).extend())
}

pub fn muted(ui: &mut Ui, text: &str) -> Response {
    let color = pal(ui).muted;
    ui.add(Label::new(RichText::new(text).small().color(color)).wrap())
}

/// Tabs within a page. Returns true when the choice changed.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    items: &[(T, &str, &str)],
) -> bool {
    let p = pal(ui);
    let mut changed = false;
    Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1_f32, p.border))
        .corner_radius(RADIUS + 2)
        .inner_margin(3)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(3., 3.);
            ui.horizontal_wrapped(|ui| {
                for (item, glyph, label) in items {
                    let on = value == item;
                    let text = caption(glyph, label);
                    let text = if on {
                        strong(text, 14.).color(p.accent)
                    } else {
                        RichText::new(text).color(p.muted)
                    };
                    let r = ui.add(
                        Button::new(text)
                            .fill(if on { p.surface } else { Color32::TRANSPARENT })
                            .stroke(if on {
                                Stroke::new(1_f32, p.border)
                            } else {
                                Stroke::NONE
                            }),
                    );
                    r.widget_info(|| {
                        WidgetInfo::selected(WidgetType::SelectableLabel, true, on, *label)
                    });
                    if r.clicked() && !on {
                        *value = *item;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Checkbox without a visible label. `name` is its tooltip and accessible name.
pub fn check(ui: &mut Ui, enabled: bool, on: &mut bool, name: &str) -> Response {
    let p = pal(ui);
    let (glyph, color) = if *on {
        (egui_phosphor::regular::CHECK_SQUARE, p.accent)
    } else {
        (egui_phosphor::regular::SQUARE, p.muted)
    };
    let text = RichText::new(glyph).size(22.).color(color);
    let mut r = ui
        .add_enabled(enabled, Button::new(text).frame(false))
        .on_hover_text(name);
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, *on, name));
    r
}

/// Labelled switch, for a setting that applies at once.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str, hint: &str) -> Response {
    ui.horizontal(|ui| {
        let p = pal(ui);
        let (rect, mut r) = ui.allocate_exact_size(vec2(38., 22.), Sense::click());
        let text = ui.add(Label::new(label).sense(Sense::click()));
        let text = if hint.is_empty() {
            text
        } else {
            text.on_hover_text(hint)
        };
        if r.clicked() || text.clicked() {
            *on = !*on;
            r.mark_changed();
        }
        let enabled = ui.is_enabled();
        r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, *on, label));
        let t = ui.ctx().animate_bool_responsive(r.id, *on);
        let fill = p.hover.lerp_to_gamma(p.accent, t);
        let edge = if r.has_focus() {
            p.text
        } else {
            p.muted.lerp_to_gamma(p.accent, t)
        };
        ui.painter()
            .rect(rect, 11, fill, Stroke::new(1_f32, edge), StrokeKind::Inside);
        let x = lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
        let knob = p.muted.lerp_to_gamma(p.on_accent, t);
        ui.painter()
            .circle_filled(pos2(x, rect.center().y), 7., knob);
        r
    })
    .inner
}

pub fn input<'a>(text: &'a mut String, hint: &str, width: f32) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .hint_text(hint.to_owned())
        .desired_width(width)
        .margin(Margin::symmetric(10, 7))
        .vertical_align(Align::Center)
}

/// Shown in place of a list that has nothing in it.
pub fn empty(ui: &mut Ui, glyph: &str, title: &str, text: &str) {
    let p = pal(ui);
    ui.vertical_centered(|ui| {
        ui.add_space(24.);
        ui.label(RichText::new(glyph).size(40.).color(p.accent));
        ui.label(strong(title, 16.));
        ui.label(RichText::new(text).color(p.muted));
        ui.add_space(24.);
    });
}

/// Outcome or warning that needs reading.
pub fn banner(ui: &mut Ui, tone: Tone, text: &str) {
    let (fg, bg) = tone.colors(pal(ui));
    let glyph = match tone {
        Tone::Good => icon::CHECK_CIRCLE,
        Tone::Neutral => icon::INFO,
        Tone::Warn => icon::WARNING,
        Tone::Bad => icon::WARNING_CIRCLE,
    };
    Frame::new()
        .fill(bg)
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(glyph).size(17.).color(fg));
                ui.add(Label::new(RichText::new(text).color(fg)).wrap());
            });
        });
}

/// Selectable read-only text in a terminal surface.
pub fn console(ui: &mut Ui, id: &str, text: &str, max_height: f32) {
    let p = pal(ui);
    Frame::new()
        .fill(p.console)
        .stroke(Stroke::new(1_f32, p.border))
        .corner_radius(RADIUS)
        .inner_margin(10)
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(id)
                .max_height(max_height)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut &*text)
                            .font(TextStyle::Monospace)
                            .frame(false)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3),
                    );
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let l = |c: Color32| {
            let c = Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
        };
        let (a, b) = (l(a), l(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_stays_readable_in_both_palettes() {
        for p in [&LIGHT, &DARK] {
            for bg in [p.bg, p.side, p.surface, p.raised, p.console] {
                assert!(contrast(p.text, bg) >= 7.);
                assert!(contrast(p.muted, bg) >= 4.5);
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5);
            assert!(contrast(p.on_accent, p.accent_hover) >= 4.5);
            for tone in [Tone::Good, Tone::Neutral, Tone::Warn, Tone::Bad] {
                let (fg, bg) = tone.colors(p);
                assert!(contrast(fg, bg) >= 4.5);
                assert!(contrast(fg, p.surface) >= 4.5);
            }
        }
    }
}
