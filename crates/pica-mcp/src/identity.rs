//! Identity assertions originate in the Live desktop host, outside JSON-RPC.

/// The host's current authorization of a Live connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LiveAgent {
    /// Compatibility connection with an identity scoped to this socket.
    #[default]
    Anonymous,
    /// Author bound to a registered principal.
    Author(String),
    /// Reviewer bound to a registered principal.
    Reviewer(String),
    /// A previously registered connection whose binding was revoked.
    Revoked,
}

impl LiveAgent {
    pub(crate) fn principal(&self) -> Option<&str> {
        match self {
            Self::Author(principal) | Self::Reviewer(principal) => Some(principal),
            Self::Anonymous | Self::Revoked => None,
        }
    }

    pub(crate) fn is_reviewer(&self) -> bool {
        matches!(self, Self::Reviewer(_))
    }
}

/// Proposal ownership is independent of the model's display name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProposalOwner {
    pub(crate) session: Option<u64>,
    pub(crate) principal: Option<String>,
}

impl ProposalOwner {
    pub(crate) fn can_be_reviewed_by(&self, reviewer: &Self) -> bool {
        matches!(
            (&self.principal, &reviewer.principal),
            (Some(author), Some(reviewer)) if author != reviewer
        )
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        match &self.principal {
            Some(principal) => other.principal.as_ref() == Some(principal),
            None => other.principal.is_none() && self.session == other.session,
        }
    }
}
