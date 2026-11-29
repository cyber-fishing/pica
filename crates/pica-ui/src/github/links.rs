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

/// Whether the address of a published site may leave the app: http or https
/// (a Pages site on a custom domain can answer with http), through the same
/// safe-URL policy.
#[must_use]
pub(super) fn is_site_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && pica_markdown::is_safe_url(url, false)
}

/// Opens the address of a published site when [`is_site_link`] allows it;
/// otherwise nothing opens and the user is told the link is refused.
pub(super) fn open_site_or_refuse(url: &str, window: &mut Window, cx: &mut App) {
    open_if(is_site_link(url), url, window, cx);
}

/// Opens `url` in the browser when [`is_https_link`] allows it. Otherwise it
/// opens nothing and tells the user the link is refused.
pub(super) fn open_or_refuse(url: &str, window: &mut Window, cx: &mut App) {
    open_if(is_https_link(url), url, window, cx);
}

fn open_if(allowed: bool, url: &str, window: &mut Window, cx: &mut App) {
    if allowed {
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

    #[test]
    fn a_published_site_may_be_http_on_a_custom_domain_but_never_a_script_or_file() {
        assert!(is_site_link("http://pku-cs-cjw.top/docs/"));
        assert!(is_site_link("https://octo-cat.github.io/docs/"));
        assert!(!is_site_link("javascript:alert(1)"));
        assert!(!is_site_link("file:///etc/passwd"));
        assert!(!is_site_link("ftp://example.com/docs/"));
        assert!(!is_site_link("pku-cs-cjw.top/docs/"));
        assert!(
            !is_https_link("http://pku-cs-cjw.top/docs/"),
            "the sign-in links stay https"
        );
    }
}
