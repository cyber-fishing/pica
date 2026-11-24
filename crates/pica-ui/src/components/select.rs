//! Drop-down choice among a fixed set of values.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, SharedString,
    Subscription, Window,
};
use gpui_kit::component::IndexPath;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{
    Select as ComponentSelect, SelectEvent as ComponentSelectEvent, SelectState,
};

use super::UiStrings;

/// One choice: the value the owner stores and the label the user reads.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    value: SharedString,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

/// What a [`Select`] reports to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectEvent {
    /// The user chose the option with this value.
    Changed(SharedString),
}

/// A drop-down that picks one of a fixed list of `(value, label)` options.
pub struct Select {
    state: Entity<SelectState<Vec<Choice>>>,
    _subscription: Subscription,
}

impl EventEmitter<SelectEvent> for Select {}

impl Select {
    /// A select over `options`, showing the one whose value is `selected`.
    pub fn new(
        options: impl IntoIterator<Item = (SharedString, SharedString)>,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let choices: Vec<Choice> = options
            .into_iter()
            .map(|(value, label)| Choice { value, label })
            .collect();
        let index = selected
            .and_then(|selected| choices.iter().position(|choice| choice.value == selected))
            .map(IndexPath::new);
        let state = cx.new(|cx| SelectState::new(choices, index, window, cx));
        let subscription = cx.subscribe(
            &state,
            |_, _, event: &ComponentSelectEvent<Vec<Choice>>, cx| {
                let ComponentSelectEvent::Confirm(value) = event;
                if let Some(value) = value {
                    cx.emit(SelectEvent::Changed(value.clone()));
                }
            },
        );
        Self {
            state,
            _subscription: subscription,
        }
    }

    /// The value of the chosen option.
    #[must_use]
    pub fn selected(&self, cx: &App) -> Option<SharedString> {
        self.state.read(cx).selected_value().cloned()
    }

    /// Chooses the option whose value is `value` without reporting it.
    pub fn set_selected(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = SharedString::from(value.to_owned());
        self.state
            .update(cx, |state, cx| state.set_selected_value(&value, window, cx));
    }
}

impl Render for Select {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ComponentSelect::new(&self.state).placeholder(UiStrings::current(cx).select_placeholder)
    }
}
