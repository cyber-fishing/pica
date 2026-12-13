//! Measure a dense Replace All, including exact undo and redo, in a fresh process.
//! Run under /usr/bin/time -v to include peak RSS. Arguments are hit count
//! (default 100000), fixture (plain, spaced, captures or delete), and an
//! optional "individual" to use the individual-edit reference path.
#![allow(clippy::print_stdout)]

use std::error::Error;
use std::time::Instant;

use pica_buffer::Timestamp;
use pica_editor::{DocumentSession, FindOptions, FindState, PreparedBulk, ReplaceScope};
use pica_markdown::DialectFlags;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let hits: usize = args.next().as_deref().unwrap_or("100000").parse()?;
    let fixture = args.next().unwrap_or_else(|| "plain".to_owned());
    let (unit, pattern, replacement, result) = match fixture.as_str() {
        "plain" => ("a", "a", "b", "b"),
        "spaced" => ("ab ", "ab", "d", "d "),
        "captures" => ("猫 ", "(猫)", "${1}x", "猫x "),
        "delete" => ("a", "a", "", ""),
        _ => return Err("unknown fixture".into()),
    };
    let mut doc = DocumentSession::from_bytes(unit.repeat(hits).as_bytes(), DialectFlags::gfm())?;
    let pane = doc.attach_pane();
    let mut find = FindState::new();
    find.set_query(
        pattern,
        FindOptions {
            case_sensitive: true,
            regex: fixture == "captures",
            ..FindOptions::default()
        },
    )?;
    let rev = doc.revision();
    find.search(doc.text(), rev);
    assert_eq!(find.match_count(), hits);
    let start = Instant::now();
    let time = Timestamp::from_millis(1);
    let (prepared, count) = if args.next().as_deref() == Some("individual") {
        let txn = find
            .replace_all(doc.text(), replacement)
            .ok_or("no edits")?;
        let prepared = Instant::now();
        doc.commit(Some(pane), &txn, Some(rev), time)?;
        (prepared, txn.edits.len())
    } else {
        let edit = find
            .replace_batch(doc.text(), replacement, ReplaceScope::All, usize::MAX)?
            .ok_or("no edits")?;
        let count = edit.write_count();
        let edit = PreparedBulk::new(doc.syntax(), edit);
        let prepared = Instant::now();
        doc.commit_bulk(Some(pane), edit, rev)?;
        (prepared, count)
    };
    let committed = Instant::now();
    assert_eq!(doc.text().to_string(), result.repeat(hits));
    let start_undo = Instant::now();
    doc.undo(Some(pane))?.ok_or("no undo")?;
    let undo = start_undo.elapsed();
    assert_eq!(doc.text().to_string(), unit.repeat(hits));
    let start_redo = Instant::now();
    doc.redo(Some(pane))?.ok_or("no redo")?;
    let redo = start_redo.elapsed();
    assert_eq!(doc.text().to_string(), result.repeat(hits));
    println!(
        "{fixture} hits={hits} edits={count} prepare={:?} commit={:?} undo={undo:?} redo={redo:?}",
        prepared - start,
        committed - prepared
    );
    Ok(())
}
