//! How published sites look: the built-in themes, themes the user made, and
//! the choice of name and theme for the docs home and every site on a branch.
//!
//! Every page links one stylesheet under a fixed name ([`SITE_STYLE_PATH`])
//! after all others. Changing a theme therefore replaces a single file and
//! never needs the notes the site was built from.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The stylesheet holding a site's theme, below the site's root.
pub const SITE_STYLE_PATH: &str = "assets/pica-style.css";

/// The stylesheet of a page without a chosen theme.
pub(super) const DEFAULT_STYLE: &str = "/* Pica theme */\n";

const SCHEMA: u32 = 1;
/// The most text an appearance file may have.
const APPEARANCE_MAX_BYTES: usize = 512 * 1024;
const NAME_MAX: usize = 120;
/// The most custom themes one branch may have.
pub const CUSTOM_THEMES_MAX: usize = 32;
/// The most CSS one custom theme may have.
pub const CUSTOM_CSS_MAX_BYTES: usize = 64 * 1024;

/// A theme that ships with Pica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SiteTheme {
    /// Stable id, as stored in an appearance file.
    pub id: &'static str,
    /// English name.
    pub name_en: &'static str,
    /// Simplified Chinese name.
    pub name_zh: &'static str,
    /// Background, card and accent colours (`0xRRGGBB`) for a swatch.
    pub swatch: [u32; 3],
    /// Always dark; the other themes are light and follow the visitor.
    pub dark: bool,
    css: &'static str,
}

/// The built-in themes, the plain default first.
pub const SITE_THEMES: &[SiteTheme] = &[
    SiteTheme {
        id: "classic",
        name_en: "Classic",
        name_zh: "经典",
        swatch: [0xf7f6f3, 0xe2dac9, 0x2f6fd0],
        dark: false,
        css: "",
    },
    SiteTheme {
        id: "aurora",
        name_en: "Aurora",
        name_zh: "极光",
        swatch: [0x0b1026, 0x1c2550, 0x5eead4],
        dark: true,
        css: include_str!("themes/aurora.css"),
    },
    SiteTheme {
        id: "ink",
        name_en: "Ink Wash",
        name_zh: "水墨",
        swatch: [0xf5f0e4, 0xe3dac6, 0xb23a2a],
        dark: false,
        css: include_str!("themes/ink.css"),
    },
    SiteTheme {
        id: "sunset",
        name_en: "Sunset",
        name_zh: "落日",
        swatch: [0xffe9dc, 0xffb48f, 0xc2417c],
        dark: false,
        css: include_str!("themes/sunset.css"),
    },
    SiteTheme {
        id: "botanic",
        name_en: "Botanic",
        name_zh: "植物园",
        swatch: [0xf1f4ea, 0xbfcfae, 0x2f6b45],
        dark: false,
        css: include_str!("themes/botanic.css"),
    },
    SiteTheme {
        id: "mono",
        name_en: "Mono",
        name_zh: "黑白",
        swatch: [0xffffff, 0x111111, 0xe4002b],
        dark: false,
        css: include_str!("themes/mono.css"),
    },
    SiteTheme {
        id: "neon",
        name_en: "Neon",
        name_zh: "霓虹",
        swatch: [0x0d0221, 0x241046, 0xff3ea5],
        dark: true,
        css: include_str!("themes/neon.css"),
    },
];

fn built_in(id: &str) -> Option<&'static SiteTheme> {
    SITE_THEMES.iter().find(|theme| theme.id == id)
}

/// A theme the user made: a built-in one with other colours and extra CSS.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomTheme {
    /// Unique among the custom themes; never a built-in id.
    pub id: String,
    /// The name shown in the theme list.
    pub name: String,
    /// The built-in theme it starts from.
    pub base: String,
    /// Background colour as `#rrggbb`, or empty to keep the base's.
    pub background: String,
    /// Accent colour as `#rrggbb`, or empty to keep the base's.
    pub accent: String,
    /// CSS added after everything else.
    pub css: String,
}

/// Whether `text` is `#rrggbb`.
#[must_use]
pub fn is_hex_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Relative luminance of a `#rrggbb` colour, as WCAG defines it.
fn luminance(color: &str) -> Option<f64> {
    let hex = color.strip_prefix('#').filter(|_| is_hex_color(color))?;
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    let channel = |shift: u32| {
        let value = f64::from((rgb >> shift) & 0xff) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0))
}

impl CustomTheme {
    /// Whether text of the base theme stays readable on the chosen background.
    #[must_use]
    pub fn background_fits(&self) -> bool {
        let Some(light) = luminance(&self.background) else {
            return true;
        };
        if built_in(&self.base).is_some_and(|theme| theme.dark) {
            light < 0.1
        } else {
            light > 0.6
        }
    }

    fn stylesheet(&self) -> String {
        let mut css = built_in(&self.base)
            .map_or("", |theme| theme.css)
            .to_owned();
        let mut tokens = String::new();
        if is_hex_color(&self.background) {
            tokens.push_str(&format!(" --bg: {};", self.background));
        }
        if is_hex_color(&self.accent) {
            tokens.push_str(&format!(" --accent: {};", self.accent));
        }
        if !tokens.is_empty() {
            // One `:root` more than the built-in themes use, so these win. A
            // light theme keeps its own colours for visitors in dark mode.
            let scheme = if built_in(&self.base).is_some_and(|theme| theme.dark) {
                "screen"
            } else {
                "screen and (prefers-color-scheme: light)"
            };
            css.push_str(&format!(
                "\n@media {scheme} {{ :root:root:root:root {{{tokens} }} }}\n"
            ));
        }
        if !self.css.trim().is_empty() {
            css.push('\n');
            css.push_str(self.css.trim());
            css.push('\n');
        }
        css
    }
}

/// The name and theme of one site, or of the docs home.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SiteLook {
    /// The name; empty for the default one.
    pub title: String,
    /// A theme id; empty to follow the docs home.
    pub theme: String,
}

/// The looks of everything on a docs branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocsAppearance {
    schema: u32,
    /// The docs home, and the theme of sites that choose none.
    pub home: SiteLook,
    /// Sites by folder.
    pub sites: BTreeMap<String, SiteLook>,
    /// Themes the user made.
    pub themes: Vec<CustomTheme>,
}

impl Default for DocsAppearance {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            home: SiteLook::default(),
            sites: BTreeMap::new(),
            themes: Vec::new(),
        }
    }
}

/// An appearance file that cannot be used, and must not be overwritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppearanceError {
    /// Not an appearance file, or larger than any Pica writes.
    Unreadable,
    /// Written by a newer version of Pica.
    Newer,
}

impl std::fmt::Display for AppearanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "the appearance file on the branch is not readable",
            Self::Newer => "the appearance file was written by a newer version of Pica",
        })
    }
}

impl std::error::Error for AppearanceError {}

impl DocsAppearance {
    /// Reads the file found on a branch. Names and CSS are bounded and themes
    /// that could shadow a built-in one are dropped.
    ///
    /// # Errors
    ///
    /// [`AppearanceError`] for a file this version must leave alone.
    pub fn parse(text: &str) -> Result<Self, AppearanceError> {
        if text.len() > APPEARANCE_MAX_BYTES {
            return Err(AppearanceError::Unreadable);
        }
        let mut appearance: Self =
            serde_json::from_str(text).map_err(|_| AppearanceError::Unreadable)?;
        if appearance.schema > SCHEMA {
            return Err(AppearanceError::Newer);
        }
        appearance.normalize();
        Ok(appearance)
    }

    /// The text to store: stable order and one trailing newline.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    /// Bounds every field and drops entries that say nothing.
    pub fn normalize(&mut self) {
        let bound = |text: &mut String| {
            *text = text
                .chars()
                .filter(|c| !c.is_control())
                .take(NAME_MAX)
                .collect::<String>()
                .trim()
                .to_owned();
        };
        for look in std::iter::once(&mut self.home).chain(self.sites.values_mut()) {
            bound(&mut look.title);
            bound(&mut look.theme);
        }
        let mut seen = std::collections::BTreeSet::new();
        self.themes.retain_mut(|theme| {
            bound(&mut theme.id);
            bound(&mut theme.name);
            theme.css.len() <= CUSTOM_CSS_MAX_BYTES
                && !theme.id.is_empty()
                && built_in(&theme.id).is_none()
                && seen.insert(theme.id.clone())
        });
        self.themes.truncate(CUSTOM_THEMES_MAX);
        self.sites.retain(|_, look| *look != SiteLook::default());
    }

    /// The name chosen for the docs home.
    #[must_use]
    pub fn home_title(&self) -> Option<&str> {
        Some(self.home.title.as_str()).filter(|title| !title.is_empty())
    }

    /// The name chosen for the site in `folder`.
    #[must_use]
    pub fn site_title(&self, folder: &str) -> Option<&str> {
        self.sites
            .get(folder)
            .map(|look| look.title.as_str())
            .filter(|title| !title.is_empty())
    }

    /// The name chosen for the site in `folder`, or for the docs home.
    #[must_use]
    pub fn title_of(&self, folder: Option<&str>) -> Option<&str> {
        match folder {
            Some(folder) => self.site_title(folder),
            None => self.home_title(),
        }
    }

    /// The theme id in effect for `folder`, or for the docs home.
    #[must_use]
    pub fn theme_of(&self, folder: Option<&str>) -> &str {
        folder
            .and_then(|folder| self.sites.get(folder))
            .map(|look| look.theme.as_str())
            .into_iter()
            .chain([self.home.theme.as_str()])
            .find(|id| self.has_theme(id))
            .unwrap_or("classic")
    }

    fn has_theme(&self, id: &str) -> bool {
        built_in(id).is_some() || self.themes.iter().any(|theme| theme.id == id)
    }

    /// The text of [`SITE_STYLE_PATH`] for `folder`, or for the docs home.
    #[must_use]
    pub fn stylesheet(&self, folder: Option<&str>) -> String {
        let id = self.theme_of(folder);
        let css = match self.themes.iter().find(|theme| theme.id == id) {
            Some(custom) => custom.stylesheet(),
            None => built_in(id).map_or("", |theme| theme.css).to_owned(),
        };
        format!("{DEFAULT_STYLE}{css}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(title: &str, theme: &str) -> SiteLook {
        SiteLook {
            title: title.to_owned(),
            theme: theme.to_owned(),
        }
    }

    #[test]
    fn a_site_follows_the_home_until_it_picks_a_theme() {
        let mut docs = DocsAppearance::default();
        assert_eq!(docs.theme_of(None), "classic");
        docs.home = look("我的文档 😀", "ink");
        docs.sites.insert("nav".to_owned(), look("导航", "neon"));
        docs.sites
            .insert("gone".to_owned(), look("", "deleted-theme"));
        assert_eq!(docs.theme_of(Some("other")), "ink");
        assert_eq!(docs.theme_of(Some("gone")), "ink");
        assert_eq!(docs.theme_of(Some("nav")), "neon");
        assert_eq!(docs.site_title("nav"), Some("导航"));
        assert_eq!(docs.site_title("other"), None);
        let read = DocsAppearance::parse(&docs.to_json()).expect("round trip");
        assert_eq!(read, docs);
    }

    #[test]
    fn a_custom_theme_layers_colours_and_css_over_its_base() {
        let mut docs = DocsAppearance::default();
        docs.themes.push(CustomTheme {
            id: "custom-1".to_owned(),
            name: "我的".to_owned(),
            base: "ink".to_owned(),
            background: "#FFEEDD".to_owned(),
            accent: "red; } body { display: none".to_owned(),
            css: "h1 { letter-spacing: 0 }\r\n".to_owned(),
        });
        docs.home.theme = "custom-1".to_owned();
        let css = docs.stylesheet(None);
        let at = |needle: &str| css.find(needle).unwrap_or_else(|| panic!("{needle}"));
        assert!(at("--bg: #FFEEDD") < at("h1 { letter-spacing: 0 }"));
        assert!(!css.contains("red; }"), "an invalid colour is ignored");
    }

    #[test]
    fn files_from_a_newer_pica_or_with_shadowing_themes_are_handled() {
        assert_eq!(
            DocsAppearance::parse(r#"{"schema":2}"#),
            Err(AppearanceError::Newer)
        );
        assert_eq!(
            DocsAppearance::parse("<html>"),
            Err(AppearanceError::Unreadable)
        );
        let text = r#"{"schema":1,"themes":[{"id":"ink","css":"x"},{"id":"a"},{"id":"a"}]}"#;
        let docs = DocsAppearance::parse(text).expect("valid");
        assert_eq!(docs.themes.len(), 1);
    }

    #[test]
    fn built_in_themes_are_self_contained() {
        for theme in SITE_THEMES {
            let css = theme.css.to_ascii_lowercase();
            for banned in ["@import", "http://", "https://", "javascript:", "</style"] {
                // The SVG namespace is an identifier, not a request.
                let css = css.replace("http://www.w3.org/2000/svg", "");
                assert!(!css.contains(banned), "{} has {banned}", theme.id);
            }
            assert_eq!(css.matches('{').count(), css.matches('}').count());
            assert!(css.len() <= 16 * 1024, "{} is too large", theme.id);
        }
    }
}
