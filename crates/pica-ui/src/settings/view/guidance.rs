//! What each settings category tells the user besides its controls: what can
//! be configured today, when a change applies, and which preferences are
//! planned but missing. The texts are also what settings search matches.

use gpui::SharedString;

use super::SettingsSection;
use crate::i18n;

/// The maintained capability list, opened from About. There is no web docs
/// site, so it is the file on the default branch.
pub const STATUS_PAGE_URL: &str =
    "https://github.com/shihuaidexianyu/pica/blob/main/docs/feature-status.zh-CN.md";

/// Version and platform of this build, as shown in About.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildInfo {
    /// The `pica-ui` crate version, shared by the whole workspace.
    pub version: &'static str,
    /// The operating system this binary was built for.
    pub os: &'static str,
    /// The CPU architecture this binary was built for.
    pub arch: &'static str,
}

impl BuildInfo {
    /// The running build.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }

    /// `os arch`, for example `macos aarch64`.
    #[must_use]
    pub fn platform(self) -> String {
        format!("{} {}", self.os, self.arch)
    }
}

impl SettingsSection {
    /// One line on what can be configured here today.
    pub(super) fn state(self) -> Option<SharedString> {
        let key = match self {
            Self::General => "settings.state_general",
            Self::Appearance => "settings.state_appearance",
            Self::Typography => "settings.state_typography",
            Self::Editor => "settings.state_editor",
            Self::Files => "settings.state_files",
            Self::Export => "settings.state_export",
            Self::Keybindings => "keybindings.state",
            Self::Agent => "settings.state_agent",
            Self::Mcp => "settings.state_mcp",
            Self::About => return None,
        };
        Some(i18n::tr(key))
    }

    /// When a change here takes effect and what it reaches.
    pub(super) fn scope(self) -> Option<SharedString> {
        let key = match self {
            Self::General => "settings.scope_general",
            Self::Appearance => "settings.scope_appearance",
            Self::Typography => "settings.scope_typography",
            Self::Files => "settings.scope_files",
            Self::Export => "settings.scope_export",
            Self::Keybindings => "keybindings.scope",
            Self::Editor | Self::Agent | Self::Mcp | Self::About => return None,
        };
        Some(i18n::tr(key))
    }

    /// The planned preferences of a category that has none yet, each naming
    /// the issue that tracks it. `None` for categories with real controls.
    pub(super) fn planned(self) -> Option<Vec<SharedString>> {
        let keys: &[&str] = match self {
            Self::Editor => &[
                "settings.planned_editor_code",
                "settings.planned_editor_format",
            ],
            Self::Agent => &[
                "settings.planned_agent_mode",
                "settings.planned_agent_feedback",
            ],
            Self::Mcp => &[
                "settings.planned_mcp_client",
                "settings.planned_mcp_approval",
            ],
            _ => return None,
        };
        Some(keys.iter().map(|key| i18n::tr(key)).collect())
    }

    /// Every guidance text of the category, for settings search.
    pub(super) fn guidance_texts(self) -> Vec<SharedString> {
        let mut texts: Vec<SharedString> = self.state().into_iter().chain(self.scope()).collect();
        if let Some(planned) = self.planned() {
            texts.push(i18n::tr("settings.planned_title"));
            texts.extend(planned);
        }
        if self == Self::About {
            texts.extend(
                [
                    "settings.about",
                    "settings.about_version",
                    "settings.about_platform",
                    "settings.about_status",
                    "settings.about_status_page",
                ]
                .map(i18n::tr),
            );
            let build = BuildInfo::current();
            texts.extend([build.version.into(), build.platform().into()]);
        }
        texts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_page_is_a_url_the_link_policy_opens() {
        assert!(pica_markdown::is_safe_url(STATUS_PAGE_URL, false));
        assert!(STATUS_PAGE_URL.ends_with("docs/feature-status.zh-CN.md"));
    }

    #[test]
    fn the_build_reports_its_version_and_platform() {
        let build = BuildInfo::current();
        assert_eq!(build.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            build.platform(),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        );
    }

    #[test]
    fn only_categories_without_controls_list_planned_preferences() {
        for section in SettingsSection::ALL {
            let has_controls = matches!(
                section,
                SettingsSection::General
                    | SettingsSection::Appearance
                    | SettingsSection::Typography
                    | SettingsSection::Files
                    | SettingsSection::Export
                    | SettingsSection::Keybindings
                    | SettingsSection::About
            );
            assert_eq!(section.planned().is_none(), has_controls, "{section:?}");
        }
    }
}
