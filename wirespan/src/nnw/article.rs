// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! NetNewsWire's article themes as NetNewsWire draws them on a Mac, in
//! this appearance: each theme in its own fonts, at its own text size and
//! with its own line spacing.
//!
//! The theme stylesheets are NetNewsWire's, unchanged. They name Mac
//! fonts (Charter, Avenir, Verdana, Georgia and the system font), which a
//! Linux desktop rarely has, so every theme fell back to the same sans
//! serif. `article-fonts.css` maps those names to free stand-ins served
//! from the binary, never to whatever the desktop has; a theme's
//! `linux_fonts` sheet maps its Mac system-font keywords. NetNewsWire
//! sets the text size with a class on the article body (`mediumText` by
//! default), which each theme sizes itself (16 to 24 px); Wirespan's text
//! size and line spacing then scale the theme's own values, so at 100%
//! an article reads as it does in NetNewsWire.
//!
//! Called from `ui/article_renderer.rs::render_themed` while [`super::enabled`].

use crate::ui::article_renderer::Theme;

/// A font the article pane loads from `wirespan-font://<family>/<variant>`.
pub struct BundledFont {
    pub family: &'static str,
    pub variant: &'static str,
    pub bytes: &'static [u8],
    pub mime: &'static str,
}

macro_rules! font {
    ($family:literal, $variant:literal, $file:literal, $mime:literal) => {
        BundledFont {
            family: $family,
            variant: $variant,
            bytes: include_bytes!(concat!("../../../data/fonts/", $file)),
            mime: $mime,
        }
    };
}

/// The stand-ins `article-fonts.css` serves. Licenses beside each family
/// in `data/fonts/` (Inter and Source Serif 4: ATTRIBUTIONS.md).
pub const FONTS: &[BundledFont] = &[
    font!(
        "charis",
        "regular",
        "charis/CharisSIL-Regular.woff2",
        "font/woff2"
    ),
    font!(
        "charis",
        "bold",
        "charis/CharisSIL-Bold.woff2",
        "font/woff2"
    ),
    font!(
        "charis",
        "italic",
        "charis/CharisSIL-Italic.woff2",
        "font/woff2"
    ),
    font!(
        "charis",
        "bolditalic",
        "charis/CharisSIL-BoldItalic.woff2",
        "font/woff2"
    ),
    font!("lato", "regular", "lato/Lato-Regular.woff2", "font/woff2"),
    font!("lato", "bold", "lato/Lato-Bold.woff2", "font/woff2"),
    font!("lato", "italic", "lato/Lato-Italic.woff2", "font/woff2"),
    font!(
        "lato",
        "bolditalic",
        "lato/Lato-BoldItalic.woff2",
        "font/woff2"
    ),
    font!("dejavu", "regular", "dejavu/DejaVuSans.woff2", "font/woff2"),
    font!(
        "dejavu",
        "bold",
        "dejavu/DejaVuSans-Bold.woff2",
        "font/woff2"
    ),
    font!(
        "dejavu",
        "italic",
        "dejavu/DejaVuSans-Oblique.woff2",
        "font/woff2"
    ),
    font!(
        "dejavu",
        "bolditalic",
        "dejavu/DejaVuSans-BoldOblique.woff2",
        "font/woff2"
    ),
    font!("bedstead", "regular", "bedstead/Bedstead.otf", "font/otf"),
    font!(
        "dejavu",
        "mono",
        "dejavu/DejaVuSansMono.woff2",
        "font/woff2"
    ),
    font!(
        "dejavu",
        "monobold",
        "dejavu/DejaVuSansMono-Bold.woff2",
        "font/woff2"
    ),
    // Installed with Wirespan too (`fonts.rs`), but served from the binary
    // so the article pane never depends on what the desktop has.
    BundledFont {
        family: "inter",
        variant: "regular",
        bytes: crate::fonts::INTER_REGULAR,
        mime: "font/ttf",
    },
    BundledFont {
        family: "inter",
        variant: "semibold",
        bytes: crate::fonts::INTER_SEMIBOLD,
        mime: "font/ttf",
    },
    BundledFont {
        family: "inter",
        variant: "bold",
        bytes: crate::fonts::INTER_BOLD,
        mime: "font/ttf",
    },
    BundledFont {
        family: "sourceserif",
        variant: "regular",
        bytes: crate::fonts::SOURCE_SERIF_REGULAR,
        mime: "font/ttf",
    },
    BundledFont {
        family: "sourceserif",
        variant: "bold",
        bytes: crate::fonts::SOURCE_SERIF_BOLD,
        mime: "font/ttf",
    },
];

/// The bytes and type of `wirespan-font://<family>/<variant>`, if it is
/// one of [`FONTS`].
pub fn font(family: &str, variant: &str) -> Option<(&'static [u8], &'static str)> {
    FONTS
        .iter()
        .find(|font| font.family == family && font.variant == variant)
        .map(|font| (font.bytes, font.mime))
}

const FONT_FACES: &str = include_str!("article-fonts.css");

/// Point the article pane's generic `serif` at Source Serif 4, which
/// Wirespan installs (`fonts.rs`), rather than fontconfig's choice. Every
/// theme's font list ends in a generic name, reached only when the fonts
/// before it can't load; on some desktops (Fedora with URW's fonts)
/// fontconfig answers `serif` with Standard Symbols PS, which draws Latin
/// text as Greek letters. Called from `ArticleRenderer::bootstrap`.
pub fn guard_generic_fonts(view: &webkit6::WebView) {
    if let Some(settings) = webkit6::prelude::WebViewExt::settings(view) {
        settings.set_serif_font_family("Source Serif 4");
    }
}

/// WebKit sizes the whole page by GTK's `gtk-xft-dpi`, and draws nothing
/// when that isn't above zero. GTK has no value for it where the desktop
/// doesn't say how large text is: 0 on Wayland when the settings portal
/// leaves it out, as KDE's does without GTK's portal beside it. There this
/// sets the size GTK falls back to itself, 96 dots per inch. Call it before
/// a web view exists: WebKit scales from the old size to a new one, and
/// from nothing it never recovers.
pub fn guard_text_size() {
    if let Some(settings) = gtk::Settings::default()
        && settings.gtk_xft_dpi() <= 0
    {
        settings.set_gtk_xft_dpi(96 * 1024);
    }
}

/// The class NetNewsWire puts on the article body for its default text
/// size, which every theme sizes for itself.
pub const TEXT_SIZE_CLASS: &str = "mediumText";

/// Wirespan's default line spacing (the `article-line-height` setting,
/// 150 = 1.5): here it means the theme's own spacing.
const DEFAULT_LINE_HEIGHT: f32 = 1.5;

/// The article scrolls up under the toolbar strip that floats over it
/// (`nnw/scroll_edge.rs`): the page starts below the strip, anchors and
/// paging stop short of it, and the scroll bar runs below it. 53 px is
/// `scroll_edge::INSET` (WebKit's zoom stays at 1).
pub const TOOLBAR_INSET_CSS: &str = "
html { padding-top: 53px !important; scroll-padding-top: 53px; }
::-webkit-scrollbar-track:vertical { margin-top: 53px; }
";

/// What WebView2 needs beyond WebKit: the page's scroll bar alone. It counts
/// the last paragraph's margin as more than the body holds, so a body that
/// scrolls got a bar of its own beside the page's.
#[cfg(windows)]
pub const ENGINE_CSS: &str = "\nbody { overflow: visible !important; }\n";
#[cfg(not(windows))]
pub const ENGINE_CSS: &str = "";

/// CSS for `theme` that goes after its stylesheet: the font mapping, the
/// theme's keyword fonts, then text size and line spacing scaled from the
/// theme's own, written only when they differ from it. `font_scale` is
/// the text size setting as a fraction (1.0 = 100%); `line_height` the
/// line spacing setting (1.5 = the theme's own).
pub fn theme_css(theme: &Theme, font_scale: f32, line_height: f32) -> String {
    let mut css = String::from(FONT_FACES);
    if let Some(fonts) = theme.linux_fonts {
        css.push('\n');
        css.push_str(fonts);
    }
    if (font_scale - 1.0).abs() > 0.001 {
        let px = text_size(theme.stylesheet) * font_scale;
        // `--article-text-size` drives the Default theme's size and its
        // line length; `.mediumText` the other themes' size.
        css.push_str(&format!(
            "\n:root {{ --article-text-size: {px:.2}px !important; }}\n\
             .{TEXT_SIZE_CLASS} {{ font-size: {px:.2}px !important; }}\n"
        ));
    }
    let ratio = line_height / DEFAULT_LINE_HEIGHT;
    if (ratio - 1.0).abs() > 0.001 {
        let spacing = body_line_height(theme.stylesheet) * ratio;
        css.push_str(&format!(
            "\n.articleBody, .article-body {{ line-height: {spacing:.3} !important; }}\n"
        ));
    }
    css
}

/// The theme's text size for [`TEXT_SIZE_CLASS`] on a Mac, in px: the
/// last rule naming the class (the macOS one), as `font-size` or the
/// Default theme's `--article-text-size`. 16 px, NetNewsWire's default,
/// when there is none.
pub fn text_size(stylesheet: &str) -> f32 {
    stylesheet
        .rmatch_indices(&format!(".{TEXT_SIZE_CLASS}"))
        .find_map(|(at, _)| {
            let block = rule_block(&stylesheet[at..])?;
            ["font-size", "--article-text-size"]
                .iter()
                .find_map(|property| declaration(block, property))
                .and_then(|value| value.strip_suffix("px")?.trim().parse().ok())
        })
        .unwrap_or(16.0)
}

/// The theme's line spacing for article text, as a multiple of the font
/// size: the `line-height` of its first `.articleBody` (or Biblioteca's
/// `.article-body`) rule, in `em` or unitless, or the custom property it
/// names. NetNewsWire's 1.6 when there is none.
pub fn body_line_height(stylesheet: &str) -> f32 {
    [".articleBody {", ".article-body {"]
        .iter()
        .find_map(|selector| {
            let at = stylesheet.find(selector)?;
            let value = declaration(rule_block(&stylesheet[at..])?, "line-height")?;
            let value = match value.strip_prefix("var(") {
                Some(name) => {
                    let name = name.trim_end_matches(')').trim();
                    let at = stylesheet.find(&format!("{name}:"))?;
                    let rest = &stylesheet[at + name.len() + 1..];
                    rest[..rest.find(';')?].trim()
                }
                None => value,
            };
            value.trim_end_matches("em").trim().parse().ok()
        })
        .unwrap_or(1.6)
}

/// The declarations of the rule that starts in `css`: between its first
/// `{` and the next `}`.
fn rule_block(css: &str) -> Option<&str> {
    let open = css.find('{')?;
    let close = open + css[open..].find('}')?;
    Some(&css[open + 1..close])
}

/// The value of `property` in a rule's declarations.
fn declaration<'a>(block: &'a str, property: &str) -> Option<&'a str> {
    block.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        (name.trim() == property).then(|| value.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::article_renderer::{THEMES, theme_by_id};

    #[test]
    fn every_theme_has_its_mac_text_size() {
        let size = |id| text_size(theme_by_id(id).stylesheet);
        assert_eq!(size("default"), 16.0);
        assert_eq!(size("sepia"), 16.0);
        assert_eq!(size("biblioteca"), 18.0);
        assert_eq!(size("gray"), 17.0);
        assert_eq!(size("plum"), 17.0);
        assert_eq!(size("hyperlegible"), 24.0);
        assert_eq!(size("verdana_revival"), 16.0);
    }

    #[test]
    fn every_theme_has_its_own_line_spacing() {
        let spacing = |id| body_line_height(theme_by_id(id).stylesheet);
        assert_eq!(spacing("default"), 1.6);
        assert_eq!(spacing("verdana_revival"), 1.8);
        assert_eq!(spacing("gray"), 1.7);
        assert_eq!(spacing("biblioteca"), 1.475);
        for theme in THEMES {
            let value = body_line_height(theme.stylesheet);
            assert!((1.2..=2.0).contains(&value), "{}: {value}", theme.id);
        }
    }

    #[test]
    fn the_page_starts_below_the_toolbar_strip() {
        let inset = format!("{}px", crate::nnw::scroll_edge::INSET);
        assert_eq!(TOOLBAR_INSET_CSS.matches(&inset).count(), 3);
    }

    #[test]
    fn no_font_is_looked_up_on_the_desktop() {
        // A local() lookup by name can return an unrelated font, such as
        // a symbol font that draws Latin text as Greek letters.
        assert!(!FONT_FACES.contains("local(\""));
        for theme in THEMES {
            for sheet in [theme.linux_fonts, theme.dark_overlay]
                .into_iter()
                .flatten()
            {
                assert!(!sheet.contains("local(\""), "{}", theme.id);
            }
        }
    }

    #[test]
    fn defaults_leave_the_theme_as_it_is() {
        let css = theme_css(&theme_by_id("sepia"), 1.0, 1.5);
        assert!(!css.contains("!important"));
        assert!(css.contains("font-family: \"Charter\""));
    }

    #[test]
    fn settings_scale_the_themes_own_values() {
        let css = theme_css(&theme_by_id("biblioteca"), 1.5, 1.8);
        assert!(css.contains("font-size: 27.00px !important"), "{css}");
        assert!(css.contains("line-height: 1.770 !important"), "{css}");
    }

    #[test]
    fn every_bundled_font_is_served() {
        assert!(font("dejavu", "mono").is_some());
        for family in ["charis", "lato", "dejavu"] {
            for variant in ["regular", "bold", "italic", "bolditalic"] {
                let (bytes, mime) = font(family, variant).expect("bundled");
                assert_eq!(&bytes[..4], b"wOF2", "{family} {variant}");
                assert_eq!(mime, "font/woff2");
            }
        }
        assert!(font("bedstead", "regular").is_some());
        for url in FONT_FACES.split("url(\"wirespan-font://").skip(1) {
            let path = &url[..url.find('"').unwrap()];
            let (family, variant) = path.split_once('/').unwrap();
            assert!(font(family, variant).is_some(), "{path}");
        }
    }
}
