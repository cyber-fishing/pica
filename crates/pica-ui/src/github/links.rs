//! The web pages the account UI opens, and the rule for opening them.

use gpui::{App, Window};

use crate::components::{self, ToastKind};
use crate::i18n;

/// Where the user reviews or removes Pica's authorisation on GitHub: the
/// settings page of the OAuth app, named by its client id.
pub(super) fn manage_access_url() -> String {
    format!(
        "https://github.com/settings/connections/applications/{}",
        pica_github::CLIENT_ID
    )
}

/// Whether `url` may leave the app: an https address that the same safe-URL
/// policy the Markdown links use accepts.
#[must_use]
pub(super) fn is_https_link(url: &str) -> bool {
    url.starts_with("https://") && pica_markdown::is_safe_url(url, false)
}

/// Opens `url` in the browser when [`is_https_link`] allows it. Otherwise it
/// opens nothing and tells the user the link is refused.
pub(super) fn open_or_refuse(url: &str, window: &mut Window, cx: &mut App) {
    if is_https_link(url) {
        cx.open_url(url);
    } else {
        components::toast(
            window,
            cx,
            ToastKind::Error,
            i18n::tr("github.link_refused"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_addresses_leave_the_app() {
        assert!(is_https_link(&manage_access_url()));
        assert!(is_https_link("https://github.com/login/device"));
        assert!(!is_https_link("http://github.com/login/device"));
        assert!(!is_https_link("javascript:alert(1)"));
        assert!(!is_https_link("file:///etc/passwd"));
        assert!(!is_https_link("github.com/login/device"));
    }
}
