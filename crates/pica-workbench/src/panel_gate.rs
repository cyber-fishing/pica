//! Deferred derived work for sidebar panels that are currently hidden.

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

/// Whether a panel may perform derived work now, plus what it owes while hidden.
#[derive(Clone, Debug)]
pub struct PanelGate {
    visible: bool,
    pending: Option<Pending>,
    runs: usize,
}

impl PanelGate {
    /// Creates a visible gate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            visible: true,
            pending: None,
            runs: 0,
        }
    }

    /// Creates a gate starting in the given visibility state.
    #[must_use]
    pub fn with_visible(visible: bool) -> Self {
        Self {
            visible,
            pending: None,
            runs: 0,
        }
    }

    /// Whether the panel is currently visible.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// How many times derived work ran.
    #[must_use]
    pub fn runs(&self) -> usize {
        self.runs
    }

    /// Admits a change immediately if visible; records only the latest when hidden.
    pub fn admit(&mut self, document: Option<DocumentId>, revision: Option<Revision>) -> bool {
        if self.visible {
            return true;
        }
        self.pending = Some(Pending { document, revision });
        false
    }

    /// Marks derived work as completed and clears any pending catch-up.
    pub fn ran(&mut self) {
        self.pending = None;
        self.runs += 1;
    }

    /// Updates visibility, returning pending work if the panel just became visible.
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
    fn hidden_gate_coalesces_changes_until_shown() {
        let mut gate = PanelGate::with_visible(false);
        assert!(!gate.admit(None, Some(Revision::default())));
        assert!(!gate.admit(None, None));
        assert_eq!(gate.runs(), 0);
        assert_eq!(
            gate.set_visible(true),
            Some(Pending {
                document: None,
                revision: None,
            })
        );
        gate.ran();
        assert_eq!(gate.runs(), 1);
        assert_eq!(gate.set_visible(true), None);
    }
}
