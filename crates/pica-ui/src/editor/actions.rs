//! The editor's actions, their default key bindings and their handlers.

use gpui::{Action, App, Context, Div, InteractiveElement, KeyBinding, Window};
use pica_editor::commands::InlineFormat;

use super::EditorView;
use super::motion::Motion;
use crate::keymap::{CURRENT_PLATFORM, ShortcutPlatform};

/// The key context the bindings apply in; the view sets it on its root.
pub const KEY_CONTEXT: &str = "PicaEditor";

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates undocumented unit structs"
)]
mod defs {
    gpui::actions!(
        pica_editor,
        [
            MoveLeft,
            MoveRight,
            MoveUp,
            MoveDown,
            MoveWordLeft,
            MoveWordRight,
            MoveLineStart,
            MoveLineEnd,
            MoveDocStart,
            MoveDocEnd,
            PageUp,
            PageDown,
            SelectLeft,
            SelectRight,
            SelectUp,
            SelectDown,
            SelectWordLeft,
            SelectWordRight,
            SelectLineStart,
            SelectLineEnd,
            SelectDocStart,
            SelectDocEnd,
            SelectPageUp,
            SelectPageDown,
            SelectAll,
            Backspace,
            DeleteForward,
            Enter,
            Indent,
            Outdent,
            ToggleBold,
            ToggleItalic,
            ToggleCode,
            ToggleStrikethrough,
            Heading0,
            Heading1,
            Heading2,
            Heading3,
            Heading4,
            Heading5,
            Heading6,
            Undo,
            Redo,
            Copy,
            Cut,
            Paste,
            InsertImage,
            FormatDocument,
            OpenTableMenu,
            FocusNextPlayer,
            FocusPreviousPlayer
        ]
    );
}

pub use defs::*;

/// Binds the platform's default keys for the editor.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings_for(CURRENT_PLATFORM));
}

/// The editor bindings for one platform (#37): the primary modifier is Cmd
/// on macOS and Ctrl elsewhere; word motion uses Alt on macOS and Ctrl on
/// the others, which use Home/End and Ctrl+Home/End instead of Cmd+arrows.
#[must_use]
pub fn bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let ctx = Some(KEY_CONTEXT);
    let mac = platform == ShortcutPlatform::Mac;
    let p = move |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    let mut bindings = vec![
        KeyBinding::new("left", MoveLeft, ctx),
        KeyBinding::new("right", MoveRight, ctx),
        KeyBinding::new("up", MoveUp, ctx),
        KeyBinding::new("down", MoveDown, ctx),
        KeyBinding::new("home", MoveLineStart, ctx),
        KeyBinding::new("end", MoveLineEnd, ctx),
        KeyBinding::new("pageup", PageUp, ctx),
        KeyBinding::new("pagedown", PageDown, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("shift-home", SelectLineStart, ctx),
        KeyBinding::new("shift-end", SelectLineEnd, ctx),
        KeyBinding::new("shift-pageup", SelectPageUp, ctx),
        KeyBinding::new("shift-pagedown", SelectPageDown, ctx),
        KeyBinding::new(p("cmd-a", "ctrl-a"), SelectAll, ctx),
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", DeleteForward, ctx),
        KeyBinding::new("enter", Enter, ctx),
        KeyBinding::new("tab", Indent, ctx),
        KeyBinding::new("shift-tab", Outdent, ctx),
        KeyBinding::new("shift-f10", OpenTableMenu, ctx),
        KeyBinding::new("f6", FocusNextPlayer, ctx),
        KeyBinding::new("shift-f6", FocusPreviousPlayer, ctx),
        KeyBinding::new(p("cmd-b", "ctrl-b"), ToggleBold, ctx),
        KeyBinding::new(p("cmd-i", "ctrl-i"), ToggleItalic, ctx),
        KeyBinding::new(p("cmd-e", "ctrl-e"), ToggleCode, ctx),
        KeyBinding::new(p("cmd-shift-x", "ctrl-shift-x"), ToggleStrikethrough, ctx),
        KeyBinding::new(p("cmd-alt-0", "ctrl-alt-0"), Heading0, ctx),
        KeyBinding::new(p("cmd-alt-1", "ctrl-alt-1"), Heading1, ctx),
        KeyBinding::new(p("cmd-alt-2", "ctrl-alt-2"), Heading2, ctx),
        KeyBinding::new(p("cmd-alt-3", "ctrl-alt-3"), Heading3, ctx),
        KeyBinding::new(p("cmd-alt-4", "ctrl-alt-4"), Heading4, ctx),
        KeyBinding::new(p("cmd-alt-5", "ctrl-alt-5"), Heading5, ctx),
        KeyBinding::new(p("cmd-alt-6", "ctrl-alt-6"), Heading6, ctx),
        KeyBinding::new(p("cmd-z", "ctrl-z"), Undo, ctx),
        KeyBinding::new(p("cmd-shift-z", "ctrl-shift-z"), Redo, ctx),
        KeyBinding::new(p("cmd-c", "ctrl-c"), Copy, ctx),
        KeyBinding::new(p("cmd-x", "ctrl-x"), Cut, ctx),
        KeyBinding::new(p("cmd-v", "ctrl-v"), Paste, ctx),
        KeyBinding::new(p("alt-left", "ctrl-left"), MoveWordLeft, ctx),
        KeyBinding::new(p("alt-right", "ctrl-right"), MoveWordRight, ctx),
        KeyBinding::new(p("alt-shift-left", "ctrl-shift-left"), SelectWordLeft, ctx),
        KeyBinding::new(
            p("alt-shift-right", "ctrl-shift-right"),
            SelectWordRight,
            ctx,
        ),
        KeyBinding::new(p("cmd-up", "ctrl-home"), MoveDocStart, ctx),
        KeyBinding::new(p("cmd-down", "ctrl-end"), MoveDocEnd, ctx),
        KeyBinding::new(p("cmd-shift-up", "ctrl-shift-home"), SelectDocStart, ctx),
        KeyBinding::new(p("cmd-shift-down", "ctrl-shift-end"), SelectDocEnd, ctx),
    ];
    if mac {
        bindings.extend([
            KeyBinding::new("cmd-left", MoveLineStart, ctx),
            KeyBinding::new("cmd-right", MoveLineEnd, ctx),
            KeyBinding::new("cmd-shift-left", SelectLineStart, ctx),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, ctx),
        ]);
    } else {
        bindings.extend([KeyBinding::new("ctrl-y", Redo, ctx)]);
    }
    bindings
}

type Handler = fn(&mut EditorView, &mut Window, &mut Context<EditorView>);

fn on<A: Action>(el: Div, cx: &mut Context<EditorView>, handler: Handler) -> Div {
    el.on_action(cx.listener(move |view, _: &A, window, cx| handler(view, window, cx)))
}

/// Registers a handler for every editor action on `el`.
pub(crate) fn register(mut el: Div, cx: &mut Context<EditorView>) -> Div {
    el = on::<OpenTableMenu>(el, cx, EditorView::open_table_menu);
    macro_rules! motion {
        ($($action:ident => $motion:ident, $extend:expr;)+) => {$(
            el = on::<$action>(el, cx, |view, window, cx| {
                view.apply_motion(Motion::$motion, $extend, window, cx);
            });
        )+};
    }
    macro_rules! edit {
        ($($action:ident => |$view:ident, $cx:ident| $body:expr;)+) => {$(
            el = on::<$action>(el, cx, |$view, _, $cx| $body);
        )+};
    }
    motion! {
        MoveLeft => Left, false; MoveRight => Right, false; MoveUp => Up, false;
        MoveDown => Down, false; MoveWordLeft => WordLeft, false;
        MoveWordRight => WordRight, false; MoveLineStart => LineStart, false;
        MoveLineEnd => LineEnd, false; MoveDocStart => DocStart, false;
        MoveDocEnd => DocEnd, false; PageUp => PageUp, false; PageDown => PageDown, false;
        SelectLeft => Left, true; SelectRight => Right, true; SelectUp => Up, true;
        SelectDown => Down, true; SelectWordLeft => WordLeft, true;
        SelectWordRight => WordRight, true; SelectLineStart => LineStart, true;
        SelectLineEnd => LineEnd, true; SelectDocStart => DocStart, true;
        SelectDocEnd => DocEnd, true; SelectPageUp => PageUp, true;
        SelectPageDown => PageDown, true;
    }
    edit! {
        SelectAll => |view, cx| view.select_all(cx);
        Backspace => |view, cx| view.backspace(cx);
        DeleteForward => |view, cx| view.delete_forward(cx);
        Enter => |view, cx| view.enter(cx);
        Indent => |view, cx| view.indent(cx);
        Outdent => |view, cx| view.outdent(cx);
        ToggleBold => |view, cx| view.toggle(InlineFormat::Strong, cx);
        ToggleItalic => |view, cx| view.toggle(InlineFormat::Emphasis, cx);
        ToggleCode => |view, cx| view.toggle(InlineFormat::Code, cx);
        ToggleStrikethrough => |view, cx| view.toggle(InlineFormat::Strikethrough, cx);
        Heading0 => |view, cx| view.set_heading(0, cx);
        Heading1 => |view, cx| view.set_heading(1, cx);
        Heading2 => |view, cx| view.set_heading(2, cx);
        Heading3 => |view, cx| view.set_heading(3, cx);
        Heading4 => |view, cx| view.set_heading(4, cx);
        Heading5 => |view, cx| view.set_heading(5, cx);
        Heading6 => |view, cx| view.set_heading(6, cx);
        Undo => |view, cx| view.undo(cx);
        Redo => |view, cx| view.redo(cx);
        Copy => |view, cx| view.copy(cx);
        Cut => |view, cx| view.cut(cx);
        Paste => |view, cx| view.paste(cx);
        FormatDocument => |view, cx| view.format_document(cx);
    }
    el = on::<InsertImage>(el, cx, |view, window, cx| view.choose_media(window, cx));
    el = on::<FocusNextPlayer>(el, cx, |view, _, cx| {
        view.focus_adjacent_player(false, cx);
    });
    el = on::<FocusPreviousPlayer>(el, cx, |view, _, cx| {
        view.focus_adjacent_player(true, cx);
    });
    el
}
