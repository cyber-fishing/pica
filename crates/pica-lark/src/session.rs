//! Applying an approved pull/merge through the shared editor transaction path.

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction, TransactionOrigin, UndoPolicy};
use pica_editor::{DocumentChange, DocumentSession};

use crate::error::LarkError;

/// Replaces the whole document with `text` as one undoable agent transaction,
/// then checks that the committed Rope is exactly `text`.
pub(crate) fn commit_full_text(
    session: &mut DocumentSession,
    text: &str,
    expected: pica_buffer::Revision,
    at: Timestamp,
) -> Result<DocumentChange, LarkError> {
    let transaction = Transaction::new(vec![TextEdit::replace(
        BufferOffset::ZERO..session.text().end(),
        text.to_owned(),
    )])
    .with_undo_policy(UndoPolicy::Boundary)
    .with_origin(TransactionOrigin::Agent {
        client: "feishu-sync".to_owned(),
    });
    let change = session.commit(None, &transaction, Some(expected), at)?;
    if session.text() != text {
        return Err(LarkError::InvalidOutput(
            "committed Rope differs from the approved result",
        ));
    }
    Ok(change)
}
