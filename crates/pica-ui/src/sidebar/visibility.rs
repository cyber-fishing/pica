//! Deferred work for sidebar panels that are not on screen.
//!
//! A hidden Outline, Problems or Review panel must not rebuild derived rows on
//! every edit. While hidden it only remembers the latest change it was told
//! about; the workbench flips it visible and the panel catches up once.

use pica_buffer::Revision;
use pica_workspace::DocumentId;

/// The latest change a hidden panel has not yet caught up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    /// The document that changed, if the change concerned one.
    pub document: Option<DocumentId>,
    /// Its revision when the change was recorded.
    pub revision: Option<Revision>,
}

/// Whether a panel may do derived work now, plus what it owes while hidden.
#[derive(Debug)]
pub struct PanelGate {
    visible: bool,
    pending: Option<Pending>,
    runs: usize,
}

impl PanelGate {
    /// A visible gate: a panel used on its own, outside the workbench sidebar,
    /// behaves as before.
    #[must_use]
    pub fn new() -> Self {
        Self {
            visible: true,
            pending: None,
            runs: 0,
        }
    }

    /// Whether the panel is on screen.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// How many times the panel did its derived work.
    #[must_use]
    pub fn runs(&self) -> usize {
        self.runs
    }

    /// Reports a change. Returns `true` when the panel should do its work now;
    /// while hidden the change is only recorded, replacing any older one.
    pub fn admit(&mut self, document: Option<DocumentId>, revision: Option<Revision>) -> bool {
        if self.visible {
            return true;
        }
        self.pending = Some(Pending { document, revision });
        false
    }

    /// Notes that the derived work ran, clearing what was owed.
    pub fn ran(&mut self) {
        self.pending = None;
        self.runs += 1;
    }

    /// Changes visibility. Returns the change the panel owes when it just
    /// became visible, so the caller must catch up now.
    pub fn set_visible(&mut self, visible: bool) -> Option<Pending> {
        let shown = visible && !self.visible;
        self.visible = visible;
        self.pending.filter(|_| shown)
    }
}

impl Default for PanelGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visible_gate_admits_every_change() {
        let mut gate = PanelGate::new();
        assert!(gate.admit(None, None));
        assert_eq!(gate.set_visible(true), None);
    }

    #[test]
    fn a_hidden_gate_keeps_only_the_latest_change() {
        let mut gate = PanelGate::new();
        gate.set_visible(false);
        assert!(!gate.admit(None, Some(Revision::default())));
        assert!(!gate.admit(None, None));
        assert_eq!(gate.runs(), 0);
        assert_eq!(
            gate.set_visible(true),
            Some(Pending {
                document: None,
                revision: None
            })
        );
    }

    #[test]
    fn showing_a_panel_that_owes_work_asks_for_one_catch_up() {
        let mut gate = PanelGate::new();
        gate.set_visible(false);
        gate.admit(None, None);
        assert!(gate.set_visible(true).is_some());
        gate.ran();
        assert_eq!(gate.runs(), 1);
        assert_eq!(gate.set_visible(true), None, "already visible");
        gate.set_visible(false);
        assert_eq!(
            gate.set_visible(true),
            None,
            "nothing owed after catching up"
        );
    }

    #[test]
    fn showing_an_up_to_date_panel_does_nothing() {
        let mut gate = PanelGate::new();
        gate.set_visible(false);
        assert_eq!(gate.set_visible(true), None);
    }
}
