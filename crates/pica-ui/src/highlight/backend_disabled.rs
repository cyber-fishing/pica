//! Plain-monospace fallback when `syntax-highlighting` is disabled.

use super::store::HighlightError;
use super::{HighlightRequest, ScopeResult};

pub(super) fn canonical_language(_: &str) -> Option<&'static str> {
    None
}

pub(super) fn render(request: &HighlightRequest) -> ScopeResult {
    let _requested_source = &request.source;
    Err(HighlightError::Unsupported)
}
