//! The account menu: who is signed in, signing out, and the GitHub page that
//! manages Pica's access.

use gpui::App;

use super::state::AccountPhase;
use super::{AccountInfo, CreateRepository, PublishDocsSite, flow, links};
use crate::components::{Icon, Menu};
use crate::i18n;

/// The menu the account control opens. It is empty when nobody is signed in.
pub(super) fn account_menu(cx: &App) -> Menu {
    let Some(info) = signed_in_info(cx) else {
        return Menu::new();
    };
    let mut menu = Menu::new()
        .disabled_item(menu_header(&info))
        .separator()
        .item_with_icon(
            Icon::GitBranch,
            i18n::tr("github.create_repository"),
            |window, cx| {
                window.dispatch_action(Box::new(CreateRepository), cx);
            },
        );
    if crate::shell::site_publish::PLUGIN.enabled(cx) {
        menu = menu.item_with_icon(
            Icon::Export,
            i18n::tr("github.publish_docs"),
            |window, cx| {
                window.dispatch_action(Box::new(PublishDocsSite), cx);
            },
        );
    }
    menu.separator()
        .item_with_icon(
            Icon::SignOut,
            i18n::tr("github.menu_sign_out"),
            flow::sign_out,
        )
        .item_with_icon(
            Icon::ExternalLink,
            i18n::tr("github.manage_access"),
            |window, cx| links::open_or_refuse(&links::manage_access_url(), window, cx),
        )
}

/// The menu for a saved sign-in that could not be read: why, a retry of the read,
/// and a new sign-in.
pub(super) fn unreadable_menu() -> Menu {
    Menu::new()
        .disabled_item(i18n::tr("github.unreadable"))
        .separator()
        .item(i18n::tr("github.restore_saved"), |_, cx| {
            super::read_saved_sign_in(super::Restore::OnRequest, cx);
        })
        .item(i18n::tr("github.menu_sign_in_again"), |window, cx| {
            flow::begin_sign_in(window, cx, None);
        })
}

fn signed_in_info(cx: &App) -> Option<AccountInfo> {
    match super::phase(cx)? {
        AccountPhase::SignedIn(info) => Some(info),
        _ => None,
    }
}

/// The disabled header row: the display name, or the login when there is no
/// usable name, followed by the login handle.
pub(super) fn menu_header(info: &AccountInfo) -> String {
    let name = info
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(info.login.as_str());
    format!("{name} (@{})", info.login)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(login: &str, name: Option<&str>) -> AccountInfo {
        AccountInfo {
            login: login.to_owned(),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn the_header_names_the_account_and_its_login() {
        assert_eq!(
            menu_header(&info("zhangsan", Some("张三"))),
            "张三 (@zhangsan)"
        );
        assert_eq!(
            menu_header(&info("octo cat", Some("The Octocat 🐙"))),
            "The Octocat 🐙 (@octo cat)"
        );
    }

    #[test]
    fn the_login_stands_in_for_a_missing_or_blank_name() {
        assert_eq!(menu_header(&info("octocat", None)), "octocat (@octocat)");
        assert_eq!(
            menu_header(&info("octocat", Some("   "))),
            "octocat (@octocat)"
        );
    }
}
