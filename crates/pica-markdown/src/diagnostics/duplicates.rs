//! `VMD103` duplicate definitions and the unused half of `VMD102`.
//!
//! Both are judged on the facts of the whole document, because a definition
//! is only a duplicate or unused relative to the others.

use std::collections::HashSet;

use super::facts::{Definition, Facts};
use super::{Diagnostic, DiagnosticCode};

/// Appends the document-level diagnostics for `facts`.
pub(super) fn analyse(facts: &Facts, out: &mut Vec<Diagnostic>) {
    duplicate_definitions(&facts.links, "link", out);
    duplicate_definitions(&facts.footnotes, "footnote", out);
    unused_footnotes(facts, out);
}

/// Flags every definition after the first with the same normalised label.
fn duplicate_definitions(definitions: &[Definition], kind: &str, out: &mut Vec<Diagnostic>) {
    let mut seen: HashSet<&str> = HashSet::new();
    for definition in definitions {
        if seen.insert(definition.key.as_str()) {
            continue;
        }
        out.push(Diagnostic::new(
            DiagnosticCode::Vmd103,
            definition.span.clone(),
            definition.owning.clone(),
            vec![
                ("kind".to_owned(), kind.to_owned()),
                ("label".to_owned(), definition.label.clone()),
            ],
            format!("Duplicate {kind} definition `{}`", definition.label),
        ));
    }
}

/// Flags a footnote whose id no footnote reference uses. Only the first
/// definition of an id is flagged; later ones are duplicates already.
fn unused_footnotes(facts: &Facts, out: &mut Vec<Diagnostic>) {
    let mut seen: HashSet<&str> = HashSet::new();
    for definition in &facts.footnotes {
        if !seen.insert(definition.key.as_str())
            || facts.referenced_footnotes.contains(&definition.key)
        {
            continue;
        }
        out.push(Diagnostic::new(
            DiagnosticCode::Vmd102,
            definition.span.clone(),
            definition.owning.clone(),
            vec![
                ("kind".to_owned(), "unused".to_owned()),
                ("id".to_owned(), definition.label.clone()),
            ],
            format!("Footnote `{}` is never referenced", definition.label),
        ));
    }
}
