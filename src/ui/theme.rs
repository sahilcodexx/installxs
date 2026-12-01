use gpui::{
    div, img, prelude::*, px, rgb, BoxShadow, FontWeight, Hsla, IntoElement, ParentElement,
    Styled,
};
use gpui_m3::{Icon, Scheme, SchemeVariant};
use gpui_m3::theme::alpha;
use std::path::{Path, PathBuf};

use crate::models::{AppSource, InstalledApp, ThemeStyle};

pub const ACCENT_PRESETS: [Option<u32>; 5] = [
    None,           // Refined Obsidian + Lavender
    Some(0x4c8df6), // Electric Azure
    Some(0x4fd19e), // Mint Jade
    Some(0xf28b82), // Amber Rose
    Some(0xf2b84b), // Solar Gold
];

pub fn accent_swatch_colors() -> Vec<Hsla> {
    ACCENT_PRESETS
        .iter()
        .map(|seed| match seed {
            Some(hex) => rgb(*hex).into(),
            None => rgb(0xd0bcff).into(),
        })
        .collect()
}

pub fn scheme_for_prefs(dark: bool, accent_seed: Option<u32>, style: ThemeStyle) -> Scheme {
    if accent_seed.is_none() && style == ThemeStyle::TonalSpot {
        return desktop_scheme(dark);
    }
    let hex = accent_seed.unwrap_or(0x9b7bf7);
    let variant = match style {
        ThemeStyle::TonalSpot => SchemeVariant::TonalSpot,
        ThemeStyle::Expressive => SchemeVariant::Expressive,
        ThemeStyle::Vibrant => SchemeVariant::Vibrant,
        ThemeStyle::Monochrome => SchemeVariant::Monochrome,
    };
    Scheme::from_seed_variant(rgb(hex).into(), dark, variant, 0.0)
}

pub fn desktop_scheme(dark: bool) -> Scheme {
    let mut s = if dark {
        Scheme::baseline_dark()
    } else {
        Scheme::baseline_light()
    };
    let c = |hex| rgb(hex).into();

    if dark {
        // Refined low-chroma neutral obsidian surfaces with crisp lavender/sky Material 3 accents.
        s.primary = c(0xd0bcff);
        s.on_primary = c(0x2b145c);
        s.primary_container = c(0x432b7c);
        s.on_primary_container = c(0xede4ff);
        s.secondary = c(0xc8c4dc);
        s.on_secondary = c(0x2a263b);
        s.secondary_container = c(0x2a2838);
        s.on_secondary_container = c(0xe6e2f5);
        s.tertiary = c(0x7dd3fc);
        s.on_tertiary = c(0x0c2c3d);
        s.tertiary_container = c(0x1b384d);
        s.on_tertiary_container = c(0xd0f0ff);
        s.surface_dim = c(0x0b0c10);
        s.surface = c(0x101116);
        s.surface_bright = c(0x282b37);
        s.surface_container_lowest = c(0x090a0d);
        s.surface_container_low = c(0x15171e);
        s.surface_container = c(0x1b1d26);
        s.surface_container_high = c(0x222531);
        s.surface_container_highest = c(0x2c3040);
        s.on_surface = c(0xf0f1f6);
        s.on_surface_variant = c(0xa8adc0);
        s.outline = c(0x6d7285);
        s.outline_variant = c(0x272a36);
        s.inverse_surface = c(0xeaebf2);
        s.inverse_on_surface = c(0x15171e);
        s.inverse_primary = c(0x654ba5);
        s.scrim = c(0x000000);
        s.success = c(0x74d99f);
        s.warning = c(0xf2c66d);
    } else {
        s.primary = c(0x5d449d);
        s.surface_dim = c(0xebe4f3);
        s.surface = c(0xf8f4fc);
        s.surface_container_lowest = c(0xffffff);
        s.surface_container_low = c(0xf3edf9);
        s.surface_container = c(0xede6f5);
        s.surface_container_high = c(0xe5ddef);
        s.surface_container_highest = c(0xddd4ea);
        s.outline_variant = c(0xd2c8df);
        s.success = c(0x1c6b34);
        s.warning = c(0x8a5800);
    }

    s
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else if bytes > 0 {
        format!("{bytes} B")
    } else {
        "0 B".to_string()
    }
}

pub fn clean_app_description(app: &InstalledApp) -> String {
    if let Some(ref comment) = app.comment {
        let trimmed = comment.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("local:brave-")
            && !trimmed.starts_with("local:chrome-")
            && !trimmed.starts_with("local:msedge-")
            && trimmed != &app.id
        {
            return trimmed.to_string();
        }
    }

    if app.id.starts_with("brave-") || app.id.contains("Default") || app.id.contains("Profile") {
        "Web application".to_string()
    } else {
        match app.source {
            AppSource::Pacman => "Official Arch package".to_string(),
            AppSource::Apt => "APT / Debian package".to_string(),
            AppSource::Dnf => "DNF / Fedora package".to_string(),
            AppSource::Zypper => "Zypper / openSUSE package".to_string(),
            AppSource::Aur => "Arch User Repository package".to_string(),
            AppSource::Flatpak => "Sandboxed Flatpak app".to_string(),
            AppSource::Snap => "Snapcraft package".to_string(),
            AppSource::AppImage => "Portable AppImage bundle".to_string(),
            AppSource::InstallXs => "Managed by InstallXS".to_string(),
            AppSource::Manual | AppSource::Tarball | AppSource::Deb => {
                "Local desktop application".to_string()
            }
        }
    }
}

pub fn source_badge_colors(source: &AppSource, s: Scheme) -> (Hsla, Hsla, Hsla) {
    match source {
        AppSource::Pacman | AppSource::Apt | AppSource::Dnf | AppSource::Zypper => {
            (alpha(s.success, 0.16), s.success, s.success)
        }
        AppSource::Aur | AppSource::Snap => (s.tertiary_container, s.on_tertiary_container, s.tertiary),
        AppSource::Flatpak => (alpha(s.primary, 0.14), s.primary, s.primary),
        AppSource::AppImage | AppSource::InstallXs => {
            (s.primary_container, s.on_primary_container, s.primary)
        }
        AppSource::Manual | AppSource::Tarball | AppSource::Deb => {
            (s.surface_container_highest, s.on_surface_variant, s.outline)
        }
    }
}

pub fn render_source_badge(source: &AppSource, s: Scheme) -> impl IntoElement {
    let (bg, fg, dot) = source_badge_colors(source, s);
    div()
        .px_2p5()
        .py_0p5()
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .child(div().size(px(6.)).rounded_full().bg(dot))
        .child(
            div()
                .text_color(fg)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(source.label()),
        )
}

pub fn render_app_icon_sized(
    icon_path: Option<&String>,
    name: &str,
    s: &Scheme,
    size: f32,
) -> impl IntoElement {
    if let Some(path_str) = icon_path {
        let p = Path::new(path_str);
        if p.exists() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            if matches!(ext.as_str(), "png" | "svg" | "webp" | "jpg" | "jpeg") {
                return div()
                    .size(px(size))
                    .rounded(px(size * 0.25))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(s.surface_container_high)
                    .p(px(3.))
                    .child(img(PathBuf::from(path_str)).size(px(size - 6.)))
                    .into_any_element();
            }
        }
    }

    let initial = name
        .chars()
        .next()
        .unwrap_or('A')
        .to_uppercase()
        .to_string();
    div()
        .size(px(size))
        .rounded(px(size * 0.25))
        .flex_shrink_0()
        .bg(s.primary_container)
        .text_color(s.on_primary_container)
        .flex()
        .items_center()
        .justify_center()
        .font_weight(FontWeight::BOLD)
        .text_size(px(size * 0.4))
        .child(initial)
        .into_any_element()
}

pub fn render_page_heading(
    title: impl Into<gpui::SharedString>,
    subtitle: impl Into<gpui::SharedString>,
    action: Option<gpui::AnyElement>,
    s: Scheme,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(22.))
                        .text_color(s.on_surface)
                        .child(title.into().to_string()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(s.on_surface_variant)
                        .child(subtitle.into().to_string()),
                ),
        )
        .when_some(action, |el, action| el.child(action))
}

pub fn modal_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui::hsla(0., 0., 0., 0.38),
        offset: gpui::point(px(0.), px(12.)),
        blur_radius: px(32.),
        spread_radius: px(-6.),
    }]
}

pub fn hero_banner_bg(s: &Scheme) -> gpui::Background {
    let is_dark = s.surface.l < 0.4;
    let start = if is_dark {
        gpui_m3::theme::mix(s.surface_container, s.primary_container, 0.28)
    } else {
        gpui_m3::theme::mix(s.surface_container_low, s.primary_container, 0.36)
    };
    let end = if is_dark {
        gpui_m3::theme::mix(s.surface_container_high, s.primary_container, 0.56)
    } else {
        gpui_m3::theme::mix(s.surface_container_high, s.primary_container, 0.62)
    };
    gpui::linear_gradient(
        115.,
        gpui::linear_color_stop(start, 0.),
        gpui::linear_color_stop(end, 1.),
    )
}

pub fn icon_button_tile(icon: &'static str, s: Scheme) -> impl IntoElement {
    div()
        .size(px(36.))
        .rounded(px(10.))
        .bg(s.surface_container_high)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(18.)).color(s.primary))
}
