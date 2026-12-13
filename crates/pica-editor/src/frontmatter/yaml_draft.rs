//! Lossless draft-field edits using the YAML parser's source locations.

use pica_buffer::{BufferOffset, TextEdit};
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

use super::FrontmatterError;

#[derive(Default)]
struct YamlDrafts {
    mapping_depth: usize,
    sequence_depth: usize,
    expecting_key: bool,
    key: Option<String>,
    values: Vec<(Marker, String, TScalarStyle)>,
    documents: usize,
}

impl MarkedEventReceiver for YamlDrafts {
    fn on_event(&mut self, event: Event, mark: Marker) {
        match event {
            Event::DocumentStart => self.documents += 1,
            Event::MappingStart(_, _) => {
                self.mapping_depth += 1;
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::MappingEnd => {
                self.mapping_depth = self.mapping_depth.saturating_sub(1);
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::SequenceStart(_, _) => self.sequence_depth += 1,
            Event::SequenceEnd => {
                self.sequence_depth = self.sequence_depth.saturating_sub(1);
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::Scalar(value, style, _, _)
                if self.mapping_depth == 1 && self.sequence_depth == 0 =>
            {
                if self.expecting_key {
                    self.key = Some(value);
                    self.expecting_key = false;
                } else {
                    if self
                        .key
                        .as_ref()
                        .is_some_and(|key| key.eq_ignore_ascii_case("draft"))
                    {
                        self.values.push((mark, value, style));
                    }
                    self.expecting_key = true;
                }
            }
            Event::Alias(_) if self.mapping_depth == 1 && self.sequence_depth == 0 => {
                self.expecting_key = true;
            }
            _ => {}
        }
    }
}

pub(super) fn yaml_draft_edits(
    body: &str,
    body_origin: BufferOffset,
    draft: bool,
) -> Result<(Vec<TextEdit>, bool, usize), FrontmatterError> {
    let mut receiver = YamlDrafts::default();
    Parser::new_from_str(body)
        .load(&mut receiver, true)
        .map_err(|_| FrontmatterError::InvalidExisting)?;
    if receiver.documents > 1 {
        return Err(FrontmatterError::InvalidExisting);
    }
    let explicit_document_end = body.lines().any(|line| {
        line.strip_prefix("...").is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_whitespace() || character == '#')
        })
    });
    let value_count = receiver.values.len();
    let edits = receiver
        .values
        .into_iter()
        .map(|(marker, value, style)| {
            let range = yaml_scalar_range(body, marker, &value, style)
                .ok_or(FrontmatterError::InvalidDraft)?;
            let start = body_origin + range.start;
            Ok(TextEdit::replace(
                start..body_origin + range.end,
                draft.to_string(),
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((edits, explicit_document_end, value_count))
}

fn yaml_scalar_range(
    source: &str,
    marker: Marker,
    value: &str,
    style: TScalarStyle,
) -> Option<std::ops::Range<usize>> {
    let start = source
        .char_indices()
        .nth(marker.index())
        .map_or(source.len(), |(index, _)| index);
    let tail = source.get(start..)?;
    let len = match style {
        TScalarStyle::Plain => {
            let len = tail
                .char_indices()
                .take_while(|(_, character)| character.is_ascii_alphanumeric())
                .map(|(index, character)| index + character.len_utf8())
                .last()?;
            tail.get(..len)?
                .eq_ignore_ascii_case(value)
                .then_some(len)?
        }
        TScalarStyle::SingleQuoted => quoted_scalar_len(tail, '\'')?,
        TScalarStyle::DoubleQuoted => quoted_scalar_len(tail, '"')?,
        _ => return None,
    };
    Some(start..start + len)
}

fn quoted_scalar_len(source: &str, quote: char) -> Option<usize> {
    if !source.starts_with(quote) {
        return None;
    }
    let mut escaped = false;
    let mut characters = source.char_indices().skip(1).peekable();
    while let Some((index, character)) = characters.next() {
        if quote == '"' && character == '\\' && !escaped {
            escaped = true;
            continue;
        }
        if character == quote && !escaped {
            // YAML escapes a single quote by doubling it.
            if quote == '\'' && characters.peek().is_some_and(|(_, next)| *next == quote) {
                characters.next();
                continue;
            }
            return Some(index + character.len_utf8());
        }
        escaped = false;
    }
    None
}
