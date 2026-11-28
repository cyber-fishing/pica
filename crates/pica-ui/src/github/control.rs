//! The account control at the bottom of the activity bar: a GitHub mark while
//! nobody is signed in, and the account's initials in a circle once signed in.

use crate::components::{Button, Icon, icon_button};
use crate::i18n;

use super::state::AccountPhase;
use super::{flow, menu, text};

/// The element id of the control. Each window draws its own.
const ID: &str = "github-account";

/// The control for `phase`. Signed out, a click starts a sign-in; signed in, a
/// click opens the account menu.
pub(super) fn button(phase: &AccountPhase) -> Button {
    match phase {
        AccountPhase::SignedIn(info) => Button::new(ID)
            .ghost()
            .activity_icon()
            .tooltip(text::signed_in_as(&info.login))
            .avatar(initials(&info.login))
            .dropdown_menu(|_, cx| menu::account_menu(cx)),
        AccountPhase::Unreadable => Button::new(ID)
            .ghost()
            .activity_icon()
            .icon(Icon::GitHub)
            .tooltip(i18n::tr("github.sign_in"))
            .dropdown_menu(|_, _| menu::unreadable_menu()),
        _ => icon_button(ID, Icon::GitHub, i18n::tr("github.sign_in"))
            .activity_icon()
            .on_click(|_, window, cx| flow::begin_sign_in(window, cx, None)),
    }
}

/// The letters shown in the circle: the first letter of each of the first two
/// words of the login, or the first two characters when it is a single word.
/// A login without any letters or digits keeps its first two characters.
#[must_use]
pub(super) fn initials(login: &str) -> String {
    let words: Vec<&str> = login
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let initials: String = match words.as_slice() {
        [] => login.chars().take(2).collect(),
        [only] => only.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    initials.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_come_from_the_first_two_words() {
        assert_eq!(initials("octo-cat"), "OC");
        assert_eq!(initials("octo_cat.dev"), "OC");
        assert_eq!(initials("a-b-c"), "AB");
    }

    #[test]
    fn a_single_word_keeps_its_first_two_characters() {
        assert_eq!(initials("octocat"), "OC");
        assert_eq!(initials("a"), "A");
        assert_eq!(initials("张三"), "张三");
        assert_eq!(initials("张"), "张");
    }

    #[test]
    fn a_login_without_letters_or_digits_is_kept_whole_up_to_two_characters() {
        assert_eq!(initials("🙂🙃🙂"), "🙂🙃");
        assert_eq!(initials(""), "");
    }
}
