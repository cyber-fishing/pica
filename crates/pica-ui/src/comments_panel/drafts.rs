//! Unsubmitted comments belong to the open document and never enter its Markdown.
use super::*;

pub(super) enum Draft {
    Comment(CapturedCommentAnchor, TextEdit),
    Reply(String, TextEdit),
}

impl CommentsPanelState {
    pub(crate) fn has_draft_for(&self, id: DocumentId, active: Option<DocumentId>) -> bool {
        self.drafts.contains_key(&id)
            || (self.writing().is_some()
                && self.composer_anchor.as_ref().map(|a| a.doc_id).or(active) == Some(id))
    }

    pub(crate) fn writing(&self) -> Option<&'static str> {
        if self.composer_open && !self.composer_body.text.trim().is_empty() {
            Some(COMMENTS_COMPOSER_INPUT_KEY)
        } else if self.replying_thread.is_some() && !self.reply_body.text.trim().is_empty() {
            Some("comments-reply-input")
        } else {
            None
        }
    }

    pub(crate) fn reveal(&mut self, id: &str, threads: &[ResolvedCommentThread]) {
        if let Some(thread) = threads.iter().find(|t| t.thread.id == id) {
            if !self.filter.includes(thread.thread.status) {
                self.filter = match thread.thread.status {
                    CommentStatus::Open => CommentFilter::Open,
                    CommentStatus::Resolved => CommentFilter::Resolved,
                };
            }
            self.page = threads
                .iter()
                .rev()
                .filter(|t| self.filter.includes(t.thread.status))
                .position(|t| t.thread.id == id)
                .unwrap_or(0)
                / PAGE_SIZE;
            self.selected_thread = Some(id.to_owned());
        }
    }

    pub(crate) fn open_composer(&mut self, anchor: CapturedCommentAnchor) {
        self.close_reply();
        self.confirming_delete = None;
        self.composer_open = true;
        self.composer_anchor = Some(anchor);
        self.composer_body = TextEdit::default();
    }

    pub(crate) fn close_composer(&mut self) {
        self.composer_open = false;
        self.composer_anchor = None;
        self.composer_body = TextEdit::default();
    }

    pub(crate) fn start_reply(&mut self, thread_id: String) {
        self.close_composer();
        self.confirming_delete = None;
        self.replying_thread = Some(thread_id.clone());
        self.selected_thread = Some(thread_id);
        self.reply_body = TextEdit::default();
    }

    pub(crate) fn close_reply(&mut self) {
        self.replying_thread = None;
        self.reply_body = TextEdit::default();
    }

    pub(crate) fn switch_document(
        &mut self,
        previous: Option<DocumentId>,
        next: Option<DocumentId>,
        is_open: impl Fn(DocumentId) -> bool,
    ) {
        if let Some(id) = previous
            && self.writing().is_some()
        {
            if let Some(anchor) = self.composer_anchor.take() {
                self.drafts.insert(
                    id,
                    Draft::Comment(anchor, std::mem::take(&mut self.composer_body)),
                );
            } else if let Some(tid) = self.replying_thread.take() {
                self.drafts
                    .insert(id, Draft::Reply(tid, std::mem::take(&mut self.reply_body)));
            }
        }
        self.selected_thread = None;
        self.page = 0;
        self.expanded_replies = None;
        self.confirming_delete = None;
        self.close_composer();
        self.close_reply();
        self.drafts.retain(|id, _| is_open(*id));
        match next.and_then(|id| self.drafts.remove(&id)) {
            Some(Draft::Comment(anchor, body)) => {
                self.open_composer(anchor);
                self.composer_body = body;
            }
            Some(Draft::Reply(tid, body)) => {
                self.start_reply(tid);
                self.reply_body = body;
            }
            None => {}
        }
    }
}
