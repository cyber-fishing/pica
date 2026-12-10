//! Pure-Rust multi-language lexical syntax highlighter covering 55+ programming,
//! markup, config, query, shader, and shell languages alongside Tree-sitter.
//!
//! Zero external dependencies, `#![forbid(unsafe_code)]`, linear-time UTF-8 safe
//! scanning with cooperative cancellation so Pica highlights 60+ fenced code
//! languages cleanly offline without shipping dozens of native C grammars.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::theme::CodeScope;

use super::highlight::{CANCELLED, HighlightError, ScopeSpan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommentStyle {
    CStyle,      // // and /* ... */
    Hash,        // #
    DashCBlock,  // -- and /* ... */
    DashLua,     // --
    DashHaskell, // -- and {- ... -}
    Percent,     // %
    Semicolon,   // ;
    Xml,         // <!-- ... -->
    Batch,       // REM / ::
    None,
}

#[derive(Clone, Copy, Debug)]
struct LangSpec {
    comment: CommentStyle,
    keywords: &'static [&'static str],
    constants: &'static [&'static str],
    types: &'static [&'static str],
    case_insensitive: bool,
    single_quote_string: bool,
    backtick_string: bool,
    dollar_vars: bool,
    at_attr: bool,
    hash_directive: bool,
}

/// Normalizes a fenced code language tag to a pure-Rust lexical highlighter ID.
///
/// Tree-sitter handles `rust`, `javascript`/`jsx`, `python`, and `json` first;
/// this covers 58 additional canonical languages (110+ aliases).
#[must_use]
pub(super) fn canonical_lex_language(lower: &str) -> Option<&'static str> {
    match lower {
        "typescript" | "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "c" | "h" => Some("c"),
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Some("cpp"),
        "csharp" | "c#" | "cs" => Some("csharp"),
        "objc" | "objective-c" | "objectivec" | "mm" => Some("objc"),
        "go" | "golang" => Some("go"),
        "java" => Some("java"),
        "kotlin" | "kt" | "kts" => Some("kotlin"),
        "swift" => Some("swift"),
        "zig" => Some("zig"),
        "odin" => Some("odin"),
        "v" | "vlang" => Some("v"),
        "d" | "dlang" => Some("d"),
        "nim" => Some("nim"),
        "dart" => Some("dart"),
        "scala" => Some("scala"),
        "groovy" | "gradle" => Some("groovy"),
        "ruby" | "rb" => Some("ruby"),
        "php" => Some("php"),
        "lua" => Some("lua"),
        "perl" | "pl" | "pm" => Some("perl"),
        "r" => Some("r"),
        "julia" | "jl" => Some("julia"),
        "elixir" | "ex" | "exs" => Some("elixir"),
        "erlang" | "erl" => Some("erlang"),
        "haskell" | "hs" => Some("haskell"),
        "ocaml" | "ml" | "mli" => Some("ocaml"),
        "fsharp" | "f#" | "fs" | "fsx" => Some("fsharp"),
        "clojure" | "clj" | "cljs" | "edn" => Some("clojure"),
        "lisp" | "scheme" | "scm" | "elisp" | "racket" | "rkt" => Some("lisp"),
        "gleam" => Some("gleam"),
        "fortran" | "f90" | "f95" | "f03" => Some("fortran"),
        "bash" | "sh" | "shell" | "zsh" | "ksh" | "shellscript" => Some("bash"),
        "fish" => Some("fish"),
        "powershell" | "ps1" | "pwsh" | "psm1" => Some("powershell"),
        "batch" | "bat" | "cmd" => Some("batch"),
        "sql" | "postgres" | "postgresql" | "pgsql" | "mysql" | "sqlite" | "plsql" | "tsql" => {
            Some("sql")
        }
        "html" | "htm" | "svelte" | "vue" | "astro" => Some("html"),
        "xml" | "svg" | "plist" | "xaml" | "xsl" => Some("xml"),
        "css" => Some("css"),
        "scss" | "sass" | "less" => Some("scss"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "ini" | "cfg" | "conf" | "dotenv" | "env" | "properties" => Some("ini"),
        "dockerfile" | "docker" => Some("dockerfile"),
        "makefile" | "make" | "mk" => Some("makefile"),
        "cmake" => Some("cmake"),
        "nix" => Some("nix"),
        "hcl" | "terraform" | "tf" | "tfvars" => Some("hcl"),
        "graphql" | "gql" => Some("graphql"),
        "protobuf" | "proto" => Some("protobuf"),
        "prisma" => Some("prisma"),
        "cue" => Some("cue"),
        "starlark" | "bzl" | "bazel" => Some("starlark"),
        "markdown" | "md" | "mdx" => Some("markdown"),
        "latex" | "tex" => Some("latex"),
        "diff" | "patch" => Some("diff"),
        "wgsl" => Some("wgsl"),
        "glsl" | "vert" | "frag" | "comp" => Some("glsl"),
        "hlsl" => Some("hlsl"),
        "solidity" | "sol" => Some("solidity"),
        "asm" | "assembly" | "nasm" | "s" => Some("asm"),
        "wasm" | "wat" | "wast" => Some("wasm"),
        _ => None,
    }
}

/// Highlights `source` for a canonical lexical language ID, respecting cooperative cancellation.
pub(super) fn highlight_lex(
    canonical: &str,
    source: &str,
    cancel: &AtomicUsize,
) -> Result<Vec<ScopeSpan>, HighlightError> {
    if cancel.load(Ordering::SeqCst) & CANCELLED != 0 {
        return Err(HighlightError::Cancelled);
    }
    let spans = match canonical {
        "diff" => lex_diff(source),
        "html" | "xml" => lex_markup(source),
        "css" | "scss" => lex_css(source, canonical == "scss"),
        "yaml" => lex_yaml(source),
        "toml" | "ini" => lex_toml_ini(source, canonical == "toml"),
        "markdown" => lex_markdown(source),
        "latex" => lex_latex(source),
        "makefile" => lex_makefile(source),
        "dockerfile" => lex_dockerfile(source),
        _ => {
            let Some(spec) = spec_for(canonical) else {
                return Err(HighlightError::Unsupported);
            };
            lex_generic(source, &spec, cancel)?
        }
    };
    Ok(spans)
}

fn push_span(out: &mut Vec<ScopeSpan>, start: usize, end: usize, scope: CodeScope) {
    if start >= end {
        return;
    }
    if let Some(prev) = out.last_mut()
        && prev.scope == scope
        && prev.range.end == start
    {
        prev.range.end = end;
    } else {
        out.push(ScopeSpan {
            range: start..end,
            scope,
        });
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn scan_line_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn scan_quoted(
    source: &str,
    start: usize,
    quote: u8,
    allow_newlines: bool,
    interpolate_dollar: bool,
    out: &mut Vec<ScopeSpan>,
) -> usize {
    let bytes = source.as_bytes();
    let mut i = start + 1;
    let mut seg_start = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            push_span(out, seg_start, i, CodeScope::String);
            let next_len = source[i + 1..].chars().next().map_or(0, char::len_utf8);
            let esc_end = (i + 1 + next_len).min(bytes.len());
            push_span(out, i, esc_end, CodeScope::Escape);
            i = esc_end;
            seg_start = i;
            continue;
        }
        if interpolate_dollar && quote == b'"' && b == b'$' && i + 1 < bytes.len() {
            let mut end = i + 1;
            if bytes[end] == b'{' {
                if let Some(close) = source[end + 1..].find('}') {
                    end = end + 1 + close + 1;
                    push_span(out, seg_start, i, CodeScope::String);
                    push_span(out, i, end, CodeScope::Variable);
                    i = end;
                    seg_start = i;
                    continue;
                }
            } else if is_ident_start(bytes[end]) || bytes[end].is_ascii_digit() {
                end += 1;
                while end < bytes.len() && is_ident_continue(bytes[end]) {
                    end += 1;
                }
                push_span(out, seg_start, i, CodeScope::String);
                push_span(out, i, end, CodeScope::Variable);
                i = end;
                seg_start = i;
                continue;
            }
        }
        if b == quote {
            i += 1;
            push_span(out, seg_start, i, CodeScope::String);
            return i;
        }
        if !allow_newlines && b == b'\n' {
            break;
        }
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    push_span(out, seg_start, i, CodeScope::String);
    i
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes[i] == b'0' && i + 1 < bytes.len() {
        match bytes[i + 1] {
            b'x' | b'X' => {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                return i;
            }
            b'b' | b'B' => {
                i += 2;
                while i < bytes.len() && (matches!(bytes[i], b'0' | b'1' | b'_')) {
                    i += 1;
                }
                return i;
            }
            b'o' | b'O' => {
                i += 2;
                while i < bytes.len() && (matches!(bytes[i], b'0'..=b'7' | b'_')) {
                    i += 1;
                }
                return i;
            }
            _ => {}
        }
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        i += 1;
    }
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            i = j + 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
    }
    // Consume common numeric suffixes (`u32`, `f64`, `px`, `ms`, `L`, `UL`, etc.).
    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    i
}

fn word_in(list: &[&str], word: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        list.iter().any(|k| k.eq_ignore_ascii_case(word))
    } else {
        list.contains(&word)
    }
}

fn lex_generic(
    source: &str,
    spec: &LangSpec,
    cancel: &AtomicUsize,
) -> Result<Vec<ScopeSpan>, HighlightError> {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 8);
    let mut i = 0;
    let mut steps = 0usize;

    while i < bytes.len() {
        steps += 1;
        if steps.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) & CANCELLED != 0 {
            return Err(HighlightError::Cancelled);
        }

        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Line and block comments.
        match spec.comment {
            CommentStyle::CStyle => {
                if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    let end = scan_line_end(bytes, i + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
                if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    let end = source[i + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |off| i + 2 + off + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::Hash => {
                if b == b'#' {
                    let end = scan_line_end(bytes, i + 1);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::DashCBlock => {
                if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    let end = scan_line_end(bytes, i + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
                if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    let end = source[i + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |off| i + 2 + off + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::DashLua => {
                if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    if bytes.get(i + 2..i + 4) == Some(b"[[") {
                        let end = source[i + 4..]
                            .find("]]")
                            .map_or(bytes.len(), |off| i + 4 + off + 2);
                        push_span(&mut out, i, end, CodeScope::Comment);
                        i = end;
                    } else {
                        let end = scan_line_end(bytes, i + 2);
                        push_span(&mut out, i, end, CodeScope::Comment);
                        i = end;
                    }
                    continue;
                }
            }
            CommentStyle::DashHaskell => {
                if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    let end = scan_line_end(bytes, i + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
                if b == b'{' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    let end = source[i + 2..]
                        .find("-}")
                        .map_or(bytes.len(), |off| i + 2 + off + 2);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::Percent => {
                if b == b'%' {
                    let end = scan_line_end(bytes, i + 1);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::Semicolon => {
                if b == b';' {
                    let end = scan_line_end(bytes, i + 1);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::Batch => {
                if (b == b':' && bytes.get(i + 1) == Some(&b':'))
                    || (source[i..].len() >= 3
                        && source[i..i + 3].eq_ignore_ascii_case("rem")
                        && bytes.get(i + 3).is_none_or(|c| c.is_ascii_whitespace()))
                {
                    let end = scan_line_end(bytes, i);
                    push_span(&mut out, i, end, CodeScope::Comment);
                    i = end;
                    continue;
                }
            }
            CommentStyle::Xml | CommentStyle::None => {}
        }

        // Preprocessor / directives (`#include`, `#define`, `#pragma`, `#region`).
        if spec.hash_directive && b == b'#' {
            let mut end = i + 1;
            while end < bytes.len() && is_ident_continue(bytes[end]) {
                end += 1;
            }
            if end > i + 1 {
                push_span(&mut out, i, end, CodeScope::Attribute);
                i = end;
                continue;
            }
        }

        // Attributes / decorators (`@Override`, `@dataclass`, `@Component`).
        if spec.at_attr && b == b'@' && i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
            let mut end = i + 2;
            while end < bytes.len() && is_ident_continue(bytes[end]) {
                end += 1;
            }
            push_span(&mut out, i, end, CodeScope::Attribute);
            i = end;
            continue;
        }

        // Shell / PHP / Perl / PowerShell `$var` variables.
        if spec.dollar_vars && b == b'$' {
            let mut end = i + 1;
            if end < bytes.len() && bytes[end] == b'{' {
                if let Some(close) = source[end + 1..].find('}') {
                    end = end + 1 + close + 1;
                    push_span(&mut out, i, end, CodeScope::Variable);
                    i = end;
                    continue;
                }
            } else if end < bytes.len()
                && (is_ident_start(bytes[end]) || bytes[end].is_ascii_digit())
            {
                end += 1;
                while end < bytes.len() && is_ident_continue(bytes[end]) {
                    end += 1;
                }
                push_span(&mut out, i, end, CodeScope::Variable);
                i = end;
                continue;
            }
        }

        // Triple-quoted strings (`"""..."""`).
        if b == b'"' && bytes.get(i + 1..i + 3) == Some(b"\"\"") {
            let end = source[i + 3..]
                .find("\"\"\"")
                .map_or(bytes.len(), |off| i + 3 + off + 3);
            push_span(&mut out, i, end, CodeScope::String);
            i = end;
            continue;
        }

        // Double-quoted strings.
        if b == b'"' {
            i = scan_quoted(source, i, b'"', false, spec.dollar_vars, &mut out);
            continue;
        }

        // Single-quoted strings / character literals.
        if spec.single_quote_string && b == b'\'' {
            i = scan_quoted(source, i, b'\'', false, false, &mut out);
            continue;
        }

        // Backtick raw / template strings.
        if spec.backtick_string && b == b'`' {
            i = scan_quoted(source, i, b'`', true, spec.dollar_vars, &mut out);
            continue;
        }

        // Numbers.
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(&mut out, i, end, CodeScope::Number);
            i = end;
            continue;
        }

        // Identifiers, keywords, constants, types, function calls.
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &source[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            let mut next_non_ws = i;
            while next_non_ws < bytes.len() && matches!(bytes[next_non_ws], b' ' | b'\t') {
                next_non_ws += 1;
            }
            let followed_by_paren = bytes.get(next_non_ws) == Some(&b'(');

            let scope = if word_in(spec.keywords, word, spec.case_insensitive) {
                CodeScope::Keyword
            } else if word_in(spec.constants, word, spec.case_insensitive) {
                CodeScope::Constant
            } else if word_in(spec.types, word, spec.case_insensitive) {
                CodeScope::Type
            } else if followed_by_paren {
                CodeScope::Function
            } else if prev_is_dot {
                CodeScope::Property
            } else if word.len() >= 2
                && word
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                && word.bytes().any(|c| c.is_ascii_uppercase())
            {
                CodeScope::Constant
            } else if word.as_bytes()[0].is_ascii_uppercase()
                && word.bytes().any(|c| c.is_ascii_lowercase())
            {
                CodeScope::Type
            } else {
                continue;
            };
            push_span(&mut out, start, i, scope);
            continue;
        }

        // Operators and punctuation.
        if matches!(
            b,
            b'+' | b'-'
                | b'*'
                | b'/'
                | b'%'
                | b'='
                | b'!'
                | b'<'
                | b'>'
                | b'&'
                | b'|'
                | b'^'
                | b'~'
                | b'?'
        ) {
            push_span(&mut out, i, i + 1, CodeScope::Operator);
            i += 1;
            continue;
        }
        if matches!(
            b,
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';' | b':' | b'.'
        ) {
            push_span(&mut out, i, i + 1, CodeScope::Punctuation);
            i += 1;
            continue;
        }

        // Advance cleanly past any non-ASCII UTF-8 character without ever splitting a char boundary.
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    Ok(out)
}

fn lex_diff(source: &str) -> Vec<ScopeSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let len = line.trim_end_matches(['\r', '\n']).len();
        let end = offset + len;
        if len > 0 {
            if line.starts_with("@@") {
                push_span(&mut out, offset, end, CodeScope::Attribute);
            } else if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff ")
                || line.starts_with("index ")
            {
                push_span(&mut out, offset, end, CodeScope::Type);
            } else if line.starts_with('+') {
                push_span(&mut out, offset, end, CodeScope::String);
            } else if line.starts_with('-') {
                push_span(&mut out, offset, end, CodeScope::Keyword);
            }
        }
        offset += line.len();
    }
    out
}

fn lex_markup(source: &str) -> Vec<ScopeSpan> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i..i + 4) == Some(b"<!--") {
            let end = source[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |off| i + 4 + off + 3);
            push_span(&mut out, i, end, CodeScope::Comment);
            i = end;
            continue;
        }
        if bytes[i] == b'<' {
            let tag_open = i;
            i += 1;
            if i < bytes.len() && matches!(bytes[i], b'/' | b'!' | b'?') {
                i += 1;
            }
            push_span(&mut out, tag_open, i, CodeScope::Punctuation);
            let name_start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
            {
                i += 1;
            }
            push_span(&mut out, name_start, i, CodeScope::Tag);
            // Attributes inside tag until `>`.
            while i < bytes.len() && bytes[i] != b'>' {
                let b = bytes[i];
                if b.is_ascii_whitespace() {
                    i += 1;
                } else if b == b'"' || b == b'\'' {
                    i = scan_quoted(source, i, b, false, false, &mut out);
                } else if b == b'=' || b == b'/' {
                    push_span(&mut out, i, i + 1, CodeScope::Punctuation);
                    i += 1;
                } else if is_ident_start(b) || b == b'@' || b == b':' {
                    let a_start = i;
                    i += 1;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric()
                            || matches!(bytes[i], b'-' | b'_' | b':' | b'.'))
                    {
                        i += 1;
                    }
                    push_span(&mut out, a_start, i, CodeScope::Attribute);
                } else {
                    let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                }
            }
            if i < bytes.len() && bytes[i] == b'>' {
                push_span(&mut out, i, i + 1, CodeScope::Punctuation);
                i += 1;
            }
            continue;
        }
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    out
}

fn lex_css(source: &str, allow_line_comments: bool) -> Vec<ScopeSpan> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = source[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |off| i + 2 + off + 2);
            push_span(&mut out, i, end, CodeScope::Comment);
            i = end;
            continue;
        }
        if allow_line_comments && b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = scan_line_end(bytes, i + 2);
            push_span(&mut out, i, end, CodeScope::Comment);
            i = end;
            continue;
        }
        if b == b'"' || b == b'\'' {
            i = scan_quoted(source, i, b, false, false, &mut out);
            continue;
        }
        if b == b'@' && i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
            let start = i;
            i += 2;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            push_span(&mut out, start, i, CodeScope::Keyword);
            continue;
        }
        if b == b'#' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_'))
            {
                i += 1;
            }
            push_span(&mut out, start, i, CodeScope::Constant);
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(&mut out, i, end, CodeScope::Number);
            i = end;
            continue;
        }
        if b == b'$' && allow_line_comments && i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
            let start = i;
            i += 2;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_'))
            {
                i += 1;
            }
            push_span(&mut out, start, i, CodeScope::Variable);
            continue;
        }
        if is_ident_start(b) || (b == b'-' && bytes.get(i + 1) == Some(&b'-')) {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_'))
            {
                i += 1;
            }
            let mut look = i;
            while look < bytes.len() && matches!(bytes[look], b' ' | b'\t') {
                look += 1;
            }
            let scope = if bytes.get(look) == Some(&b':') {
                CodeScope::Property
            } else if bytes.get(look) == Some(&b'(') {
                CodeScope::Function
            } else if start > 0 && bytes[start - 1] == b'.' {
                CodeScope::Type
            } else {
                continue;
            };
            push_span(&mut out, start, i, scope);
            continue;
        }
        if matches!(b, b'{' | b'}' | b'(' | b')' | b':' | b';' | b',') {
            push_span(&mut out, i, i + 1, CodeScope::Punctuation);
            i += 1;
            continue;
        }
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    out
}

fn lex_yaml(source: &str) -> Vec<ScopeSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed_end = line.trim_end_matches(['\r', '\n']);
        let bytes = trimmed_end.as_bytes();
        let mut i = 0;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'#' {
            push_span(
                &mut out,
                offset + i,
                offset + bytes.len(),
                CodeScope::Comment,
            );
            offset += line.len();
            continue;
        }
        if trimmed_end.starts_with("---") || trimmed_end.starts_with("...") {
            push_span(&mut out, offset, offset + 3, CodeScope::Punctuation);
            offset += line.len();
            continue;
        }
        if i < bytes.len() && bytes[i] == b'-' && bytes.get(i + 1).is_none_or(|c| *c == b' ') {
            push_span(&mut out, offset + i, offset + i + 1, CodeScope::Punctuation);
            i += 1;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
        }
        if let Some(colon) = trimmed_end[i..].find(':') {
            let colon_pos = i + colon;
            let after_colon = bytes.get(colon_pos + 1);
            if after_colon.is_none_or(|c| c.is_ascii_whitespace()) && colon_pos > i {
                push_span(
                    &mut out,
                    offset + i,
                    offset + colon_pos,
                    CodeScope::Property,
                );
                push_span(
                    &mut out,
                    offset + colon_pos,
                    offset + colon_pos + 1,
                    CodeScope::Punctuation,
                );
                let mut val_start = colon_pos + 1;
                while val_start < bytes.len() && bytes[val_start].is_ascii_whitespace() {
                    val_start += 1;
                }
                if val_start < bytes.len() {
                    lex_yaml_value(trimmed_end, val_start, offset, &mut out);
                }
                offset += line.len();
                continue;
            }
        }
        if i < bytes.len() {
            lex_yaml_value(trimmed_end, i, offset, &mut out);
        }
        offset += line.len();
    }
    out
}

fn lex_yaml_value(line: &str, start: usize, base: usize, out: &mut Vec<ScopeSpan>) {
    let rest = &line[start..];
    let bytes = line.as_bytes();
    if bytes[start] == b'#' {
        push_span(out, base + start, base + line.len(), CodeScope::Comment);
        return;
    }
    if bytes[start] == b'"' || bytes[start] == b'\'' {
        let mut local = Vec::new();
        let end = scan_quoted(line, start, bytes[start], false, false, &mut local);
        for span in local {
            push_span(
                out,
                base + span.range.start,
                base + span.range.end,
                span.scope,
            );
        }
        if let Some(comment) = line[end..].find(" #") {
            push_span(
                out,
                base + end + comment + 1,
                base + line.len(),
                CodeScope::Comment,
            );
        }
        return;
    }
    let (val_slice, comment_pos) = match rest.find(" #") {
        Some(pos) => (rest[..pos].trim_end(), Some(start + pos + 1)),
        None => (rest.trim_end(), None),
    };
    let val_end = start + val_slice.len();
    if matches!(val_slice, "true" | "false" | "null" | "~" | "yes" | "no") {
        push_span(out, base + start, base + val_end, CodeScope::Constant);
    } else if !val_slice.is_empty()
        && val_slice
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'_' | b'e' | b'E'))
        && val_slice.bytes().any(|b| b.is_ascii_digit())
    {
        push_span(out, base + start, base + val_end, CodeScope::Number);
    } else if !val_slice.is_empty() {
        push_span(out, base + start, base + val_end, CodeScope::String);
    }
    if let Some(cpos) = comment_pos {
        push_span(out, base + cpos, base + line.len(), CodeScope::Comment);
    }
}

fn lex_toml_ini(source: &str, is_toml: bool) -> Vec<ScopeSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && (bytes[i] == b'#' || (!is_toml && bytes[i] == b';')) {
            push_span(
                &mut out,
                offset + i,
                offset + bytes.len(),
                CodeScope::Comment,
            );
            offset += line.len();
            continue;
        }
        if i < bytes.len() && bytes[i] == b'[' {
            let end = trimmed[i..]
                .rfind(']')
                .map_or(bytes.len(), |pos| i + pos + 1);
            push_span(&mut out, offset + i, offset + end, CodeScope::Tag);
            offset += line.len();
            continue;
        }
        if let Some(eq) = trimmed[i..].find('=') {
            let eq_pos = i + eq;
            let key_end = trimmed[..eq_pos].trim_end().len();
            push_span(&mut out, offset + i, offset + key_end, CodeScope::Property);
            push_span(
                &mut out,
                offset + eq_pos,
                offset + eq_pos + 1,
                CodeScope::Operator,
            );
            let mut v = eq_pos + 1;
            while v < bytes.len() && bytes[v].is_ascii_whitespace() {
                v += 1;
            }
            if v < bytes.len() {
                lex_yaml_value(trimmed, v, offset, &mut out);
            }
        }
        offset += line.len();
    }
    out
}

fn lex_markdown(source: &str) -> Vec<ScopeSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let bytes = trimmed.as_bytes();
        if trimmed.starts_with('#') {
            push_span(&mut out, offset, offset + bytes.len(), CodeScope::Keyword);
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            push_span(&mut out, offset, offset + bytes.len(), CodeScope::Tag);
        } else if trimmed.starts_with('>') {
            push_span(&mut out, offset, offset + bytes.len(), CodeScope::Comment);
        } else {
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'`'
                    && let Some(end) = trimmed[i + 1..].find('`')
                {
                    let close = i + 1 + end + 1;
                    push_span(&mut out, offset + i, offset + close, CodeScope::String);
                    i = close;
                    continue;
                }
                let ch_len = trimmed[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
        }
        offset += line.len();
    }
    out
}

fn lex_latex(source: &str) -> Vec<ScopeSpan> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            let end = scan_line_end(bytes, i + 1);
            push_span(&mut out, i, end, CodeScope::Comment);
            i = end;
            continue;
        }
        if b == b'\\' {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'*') {
                    i += 1;
                }
            } else if i < bytes.len() {
                i += source[i..].chars().next().map_or(1, char::len_utf8);
            }
            push_span(&mut out, start, i, CodeScope::Keyword);
            continue;
        }
        if b == b'$' {
            push_span(&mut out, i, i + 1, CodeScope::Operator);
            i += 1;
            continue;
        }
        if matches!(b, b'{' | b'}' | b'[' | b']') {
            push_span(&mut out, i, i + 1, CodeScope::Punctuation);
            i += 1;
            continue;
        }
        i += source[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn lex_makefile(source: &str) -> Vec<ScopeSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let bytes = trimmed.as_bytes();
        let lead = bytes
            .iter()
            .take_while(|b| **b == b' ' || **b == b'\t')
            .count();
        if bytes.get(lead) == Some(&b'#') {
            push_span(
                &mut out,
                offset + lead,
                offset + bytes.len(),
                CodeScope::Comment,
            );
            offset += line.len();
            continue;
        }
        if !trimmed.starts_with('\t')
            && let Some(colon) = trimmed.find(':')
            && bytes.get(colon + 1) != Some(&b'=')
            && colon > 0
        {
            push_span(&mut out, offset, offset + colon, CodeScope::Function);
            push_span(
                &mut out,
                offset + colon,
                offset + colon + 1,
                CodeScope::Punctuation,
            );
            offset += line.len();
            continue;
        }
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'$'
                && bytes.get(i + 1) == Some(&b'(')
                && let Some(close) = trimmed[i + 2..].find(')')
            {
                let end = i + 2 + close + 1;
                push_span(&mut out, offset + i, offset + end, CodeScope::Variable);
                i = end;
                continue;
            }
            i += trimmed[i..].chars().next().map_or(1, char::len_utf8);
        }
        offset += line.len();
    }
    out
}

fn lex_dockerfile(source: &str) -> Vec<ScopeSpan> {
    const INSTRUCTIONS: &[&str] = &[
        "FROM",
        "RUN",
        "CMD",
        "LABEL",
        "MAINTAINER",
        "EXPOSE",
        "ENV",
        "ADD",
        "COPY",
        "ENTRYPOINT",
        "VOLUME",
        "USER",
        "WORKDIR",
        "ARG",
        "ONBUILD",
        "STOPSIGNAL",
        "HEALTHCHECK",
        "SHELL",
        "AS",
    ];
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let bytes = trimmed.as_bytes();
        let lead = bytes.iter().take_while(|b| b.is_ascii_whitespace()).count();
        if bytes.get(lead) == Some(&b'#') {
            push_span(
                &mut out,
                offset + lead,
                offset + bytes.len(),
                CodeScope::Comment,
            );
            offset += line.len();
            continue;
        }
        let mut end_kw = lead;
        while end_kw < bytes.len() && bytes[end_kw].is_ascii_alphabetic() {
            end_kw += 1;
        }
        if end_kw > lead && word_in(INSTRUCTIONS, &trimmed[lead..end_kw], true) {
            push_span(&mut out, offset + lead, offset + end_kw, CodeScope::Keyword);
        }
        let mut i = end_kw;
        while i < bytes.len() {
            if bytes[i] == b'"' || bytes[i] == b'\'' {
                let mut local = Vec::new();
                let next = scan_quoted(trimmed, i, bytes[i], false, true, &mut local);
                for span in local {
                    push_span(
                        &mut out,
                        offset + span.range.start,
                        offset + span.range.end,
                        span.scope,
                    );
                }
                i = next;
                continue;
            }
            if bytes[i] == b'$' {
                let start = i;
                i += 1;
                if bytes.get(i) == Some(&b'{')
                    && let Some(c) = trimmed[i + 1..].find('}')
                {
                    i = i + 1 + c + 1;
                    push_span(&mut out, offset + start, offset + i, CodeScope::Variable);
                    continue;
                }
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                if i > start + 1 {
                    push_span(&mut out, offset + start, offset + i, CodeScope::Variable);
                    continue;
                }
            }
            i += trimmed[i..].chars().next().map_or(1, char::len_utf8);
        }
        offset += line.len();
    }
    out
}

fn spec_for(canonical: &str) -> Option<LangSpec> {
    let spec = match canonical {
        "typescript" | "tsx" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "abstract",
                "as",
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "debugger",
                "declare",
                "default",
                "delete",
                "do",
                "else",
                "enum",
                "export",
                "extends",
                "finally",
                "for",
                "from",
                "function",
                "get",
                "if",
                "implements",
                "import",
                "in",
                "infer",
                "instanceof",
                "interface",
                "is",
                "keyof",
                "let",
                "module",
                "namespace",
                "new",
                "of",
                "override",
                "package",
                "private",
                "protected",
                "public",
                "readonly",
                "return",
                "satisfies",
                "set",
                "static",
                "super",
                "switch",
                "this",
                "throw",
                "try",
                "type",
                "typeof",
                "var",
                "void",
                "while",
                "with",
                "yield",
            ],
            constants: &["true", "false", "null", "undefined", "NaN", "Infinity"],
            types: &[
                "string", "number", "boolean", "unknown", "never", "any", "object", "symbol",
                "bigint",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: false,
            at_attr: true,
            hash_directive: false,
        },
        "c" | "cpp" | "objc" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "alignas",
                "alignof",
                "auto",
                "break",
                "case",
                "catch",
                "class",
                "co_await",
                "co_return",
                "co_yield",
                "concept",
                "const",
                "consteval",
                "constexpr",
                "constinit",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "enum",
                "explicit",
                "export",
                "extern",
                "for",
                "friend",
                "goto",
                "if",
                "inline",
                "mutable",
                "namespace",
                "new",
                "noexcept",
                "operator",
                "private",
                "protected",
                "public",
                "register",
                "requires",
                "return",
                "sizeof",
                "static",
                "static_assert",
                "struct",
                "switch",
                "template",
                "this",
                "throw",
                "try",
                "typedef",
                "typeid",
                "typename",
                "union",
                "using",
                "virtual",
                "volatile",
                "while",
            ],
            constants: &["true", "false", "nullptr", "NULL", "YES", "NO", "nil"],
            types: &[
                "void", "bool", "char", "short", "int", "long", "float", "double", "signed",
                "unsigned", "size_t", "ssize_t", "int8_t", "int16_t", "int32_t", "int64_t",
                "uint8_t", "uint16_t", "uint32_t", "uint64_t", "std", "string", "vector",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: canonical == "objc",
            hash_directive: true,
        },
        "csharp" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "abstract",
                "as",
                "async",
                "await",
                "base",
                "break",
                "case",
                "catch",
                "checked",
                "class",
                "const",
                "continue",
                "default",
                "delegate",
                "do",
                "else",
                "enum",
                "event",
                "explicit",
                "extern",
                "finally",
                "fixed",
                "for",
                "foreach",
                "goto",
                "if",
                "implicit",
                "in",
                "interface",
                "internal",
                "is",
                "lock",
                "namespace",
                "new",
                "operator",
                "out",
                "override",
                "params",
                "partial",
                "private",
                "protected",
                "public",
                "readonly",
                "record",
                "ref",
                "return",
                "sealed",
                "sizeof",
                "stackalloc",
                "static",
                "struct",
                "switch",
                "this",
                "throw",
                "try",
                "typeof",
                "unchecked",
                "unsafe",
                "using",
                "var",
                "virtual",
                "void",
                "volatile",
                "where",
                "while",
                "yield",
            ],
            constants: &["true", "false", "null"],
            types: &[
                "bool", "byte", "char", "decimal", "double", "float", "int", "long", "object",
                "sbyte", "short", "string", "uint", "ulong", "ushort",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: true,
        },
        "go" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "fallthrough",
                "for",
                "func",
                "go",
                "goto",
                "if",
                "import",
                "interface",
                "map",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "type",
                "var",
            ],
            constants: &["true", "false", "nil", "iota"],
            types: &[
                "any",
                "bool",
                "byte",
                "comparable",
                "complex64",
                "complex128",
                "error",
                "float32",
                "float64",
                "int",
                "int8",
                "int16",
                "int32",
                "int64",
                "rune",
                "string",
                "uint",
                "uint8",
                "uint16",
                "uint32",
                "uint64",
                "uintptr",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        "java" | "kotlin" | "scala" | "groovy" | "dart" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "abstract",
                "as",
                "assert",
                "async",
                "await",
                "break",
                "by",
                "case",
                "catch",
                "class",
                "companion",
                "const",
                "constructor",
                "continue",
                "data",
                "def",
                "default",
                "do",
                "else",
                "enum",
                "extends",
                "external",
                "final",
                "finally",
                "for",
                "fun",
                "if",
                "implements",
                "import",
                "in",
                "infix",
                "init",
                "inline",
                "interface",
                "internal",
                "is",
                "lateinit",
                "lazy",
                "match",
                "native",
                "new",
                "object",
                "open",
                "operator",
                "out",
                "override",
                "package",
                "private",
                "protected",
                "public",
                "return",
                "sealed",
                "static",
                "super",
                "suspend",
                "switch",
                "synchronized",
                "this",
                "throw",
                "throws",
                "trait",
                "try",
                "typealias",
                "val",
                "var",
                "void",
                "when",
                "where",
                "while",
                "with",
                "yield",
            ],
            constants: &["true", "false", "null", "None", "Some"],
            types: &[
                "boolean", "byte", "char", "double", "float", "int", "long", "short", "String",
                "Int", "Long", "Double", "Boolean", "Unit", "Any", "List", "Map", "Set",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: canonical == "kotlin",
            dollar_vars: canonical == "kotlin" || canonical == "groovy" || canonical == "dart",
            at_attr: true,
            hash_directive: false,
        },
        "swift" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "actor",
                "any",
                "as",
                "associatedtype",
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "continue",
                "default",
                "defer",
                "deinit",
                "do",
                "else",
                "enum",
                "extension",
                "fallthrough",
                "fileprivate",
                "for",
                "func",
                "guard",
                "if",
                "import",
                "in",
                "init",
                "inout",
                "internal",
                "is",
                "let",
                "mutating",
                "nonisolated",
                "open",
                "operator",
                "override",
                "private",
                "protocol",
                "public",
                "repeat",
                "rethrows",
                "return",
                "self",
                "Self",
                "some",
                "static",
                "struct",
                "subscript",
                "super",
                "switch",
                "throw",
                "throws",
                "try",
                "typealias",
                "var",
                "weak",
                "where",
                "while",
            ],
            constants: &["true", "false", "nil"],
            types: &[
                "Bool",
                "Int",
                "Double",
                "Float",
                "String",
                "Character",
                "Array",
                "Dictionary",
                "Optional",
                "Void",
                "Any",
            ],
            case_insensitive: false,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: false,
            at_attr: true,
            hash_directive: true,
        },
        "zig" | "odin" | "v" | "d" | "gleam" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "addrspace",
                "align",
                "and",
                "asm",
                "async",
                "await",
                "break",
                "case",
                "catch",
                "comptime",
                "const",
                "continue",
                "defer",
                "else",
                "enum",
                "errdefer",
                "error",
                "export",
                "extern",
                "fn",
                "for",
                "if",
                "import",
                "in",
                "inline",
                "let",
                "match",
                "module",
                "mut",
                "opaque",
                "or",
                "orelse",
                "package",
                "packed",
                "proc",
                "pub",
                "resume",
                "return",
                "struct",
                "suspend",
                "switch",
                "test",
                "threadlocal",
                "try",
                "type",
                "union",
                "unreachable",
                "use",
                "usingnamespace",
                "var",
                "volatile",
                "when",
                "while",
            ],
            constants: &["true", "false", "null", "undefined", "nil"],
            types: &[
                "void", "bool", "u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64",
                "isize", "f32", "f64", "anytype", "string",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: canonical == "odin" || canonical == "v",
            dollar_vars: false,
            at_attr: true,
            hash_directive: false,
        },
        "ruby" | "elixir" | "nim" | "julia" | "r" | "perl" | "starlark" => LangSpec {
            comment: CommentStyle::Hash,
            keywords: &[
                "alias",
                "and",
                "begin",
                "break",
                "case",
                "class",
                "cond",
                "def",
                "defmodule",
                "defp",
                "defstruct",
                "do",
                "elif",
                "else",
                "elsif",
                "end",
                "ensure",
                "for",
                "fn",
                "from",
                "func",
                "function",
                "if",
                "import",
                "in",
                "include",
                "let",
                "load",
                "local",
                "macro",
                "module",
                "my",
                "next",
                "not",
                "or",
                "pass",
                "proc",
                "raise",
                "receive",
                "repeat",
                "require",
                "rescue",
                "return",
                "struct",
                "sub",
                "super",
                "template",
                "then",
                "try",
                "type",
                "unless",
                "until",
                "use",
                "using",
                "var",
                "when",
                "while",
                "with",
                "yield",
            ],
            constants: &[
                "true", "false", "nil", "NULL", "TRUE", "FALSE", "NA", "Inf", "NaN", "None",
                "True", "False",
            ],
            types: &[
                "int", "float", "string", "bool", "seq", "array", "Int", "Float", "String", "Bool",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: matches!(canonical, "ruby" | "perl" | "julia"),
            at_attr: matches!(canonical, "ruby" | "elixir"),
            hash_directive: false,
        },
        "php" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "abstract",
                "and",
                "array",
                "as",
                "break",
                "callable",
                "case",
                "catch",
                "class",
                "clone",
                "const",
                "continue",
                "declare",
                "default",
                "do",
                "echo",
                "else",
                "elseif",
                "empty",
                "enum",
                "extends",
                "final",
                "finally",
                "fn",
                "for",
                "foreach",
                "function",
                "global",
                "goto",
                "if",
                "implements",
                "include",
                "include_once",
                "instanceof",
                "interface",
                "isset",
                "list",
                "match",
                "namespace",
                "new",
                "or",
                "print",
                "private",
                "protected",
                "public",
                "readonly",
                "require",
                "require_once",
                "return",
                "static",
                "switch",
                "throw",
                "trait",
                "try",
                "unset",
                "use",
                "var",
                "while",
                "xor",
                "yield",
            ],
            constants: &["true", "false", "null"],
            types: &[
                "int", "float", "string", "bool", "array", "object", "mixed", "void", "never",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: true,
            at_attr: false,
            hash_directive: false,
        },
        "lua" => LangSpec {
            comment: CommentStyle::DashLua,
            keywords: &[
                "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if",
                "in", "local", "not", "or", "repeat", "return", "then", "until", "while",
            ],
            constants: &["true", "false", "nil"],
            types: &[],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        "sql" => LangSpec {
            comment: CommentStyle::DashCBlock,
            keywords: &[
                "ADD",
                "ALL",
                "ALTER",
                "AND",
                "AS",
                "ASC",
                "BETWEEN",
                "BY",
                "CASE",
                "CAST",
                "CHECK",
                "COLUMN",
                "COMMIT",
                "CONSTRAINT",
                "CREATE",
                "CROSS",
                "DATABASE",
                "DEFAULT",
                "DELETE",
                "DESC",
                "DISTINCT",
                "DROP",
                "ELSE",
                "END",
                "EXCEPT",
                "EXISTS",
                "EXPLAIN",
                "FOREIGN",
                "FROM",
                "FULL",
                "GROUP",
                "HAVING",
                "IF",
                "IN",
                "INDEX",
                "INNER",
                "INSERT",
                "INTERSECT",
                "INTO",
                "IS",
                "JOIN",
                "KEY",
                "LEFT",
                "LIKE",
                "LIMIT",
                "NOT",
                "OFFSET",
                "ON",
                "OR",
                "ORDER",
                "OUTER",
                "OVER",
                "PARTITION",
                "PRIMARY",
                "REFERENCES",
                "RETURNING",
                "RIGHT",
                "ROLLBACK",
                "SELECT",
                "SET",
                "TABLE",
                "THEN",
                "TRANSACTION",
                "TRIGGER",
                "UNION",
                "UNIQUE",
                "UPDATE",
                "USING",
                "VALUES",
                "VIEW",
                "WHEN",
                "WHERE",
                "WINDOW",
                "WITH",
            ],
            constants: &["TRUE", "FALSE", "NULL"],
            types: &[
                "INT",
                "INTEGER",
                "BIGINT",
                "SMALLINT",
                "SERIAL",
                "TEXT",
                "VARCHAR",
                "CHAR",
                "BOOLEAN",
                "BOOL",
                "FLOAT",
                "DOUBLE",
                "NUMERIC",
                "DECIMAL",
                "DATE",
                "TIMESTAMP",
                "TIMESTAMPTZ",
                "JSON",
                "JSONB",
                "UUID",
                "BYTEA",
                "BLOB",
            ],
            case_insensitive: true,
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: true,
            at_attr: false,
            hash_directive: false,
        },
        "bash" | "fish" | "powershell" => LangSpec {
            comment: CommentStyle::Hash,
            keywords: &[
                "alias", "begin", "break", "case", "catch", "cd", "continue", "declare", "do",
                "done", "echo", "elif", "else", "end", "esac", "eval", "exec", "exit", "export",
                "fi", "finally", "for", "foreach", "function", "if", "in", "local", "param",
                "printf", "readonly", "return", "select", "set", "shift", "source", "switch",
                "then", "throw", "trap", "try", "typeset", "unset", "until", "while",
            ],
            constants: &["true", "false"],
            types: &[],
            case_insensitive: canonical == "powershell",
            single_quote_string: true,
            backtick_string: true,
            dollar_vars: true,
            at_attr: false,
            hash_directive: false,
        },
        "batch" => LangSpec {
            comment: CommentStyle::Batch,
            keywords: &[
                "CALL",
                "CD",
                "CLS",
                "COPY",
                "DEL",
                "DIR",
                "DO",
                "ECHO",
                "ELSE",
                "ENDLOCAL",
                "EQU",
                "ERRORLEVEL",
                "EXIST",
                "EXIT",
                "FOR",
                "GOTO",
                "IF",
                "IN",
                "MD",
                "MKDIR",
                "MOVE",
                "NEQ",
                "NOT",
                "OFF",
                "ON",
                "PAUSE",
                "POPD",
                "PUSHD",
                "RD",
                "REN",
                "SET",
                "SETLOCAL",
                "SHIFT",
                "START",
                "TITLE",
                "TYPE",
            ],
            constants: &["NUL", "CON"],
            types: &[],
            case_insensitive: true,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        "haskell" | "ocaml" | "fsharp" => LangSpec {
            comment: if canonical == "haskell" {
                CommentStyle::DashHaskell
            } else {
                CommentStyle::CStyle
            },
            keywords: &[
                "and",
                "as",
                "begin",
                "case",
                "class",
                "data",
                "deriving",
                "do",
                "done",
                "downto",
                "elif",
                "else",
                "end",
                "exception",
                "extern",
                "for",
                "fun",
                "function",
                "functor",
                "if",
                "import",
                "in",
                "include",
                "infix",
                "infixl",
                "infixr",
                "instance",
                "let",
                "match",
                "module",
                "mutable",
                "newtype",
                "of",
                "open",
                "qualified",
                "rec",
                "sig",
                "struct",
                "then",
                "to",
                "try",
                "type",
                "val",
                "when",
                "where",
                "while",
                "with",
            ],
            constants: &[
                "True", "False", "true", "false", "Nothing", "Just", "None", "Some",
            ],
            types: &[
                "Int", "Integer", "Float", "Double", "Bool", "Char", "String", "IO", "Maybe",
                "Either", "unit", "int", "string", "bool",
            ],
            case_insensitive: false,
            single_quote_string: canonical == "haskell",
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        "erlang" => LangSpec {
            comment: CommentStyle::Percent,
            keywords: &[
                "after", "and", "andalso", "band", "begin", "bnot", "bor", "bsl", "bsr", "bxor",
                "case", "catch", "cond", "div", "end", "fun", "if", "let", "not", "of", "or",
                "orelse", "receive", "rem", "try", "when", "xor",
            ],
            constants: &["true", "false", "ok", "error", "undefined"],
            types: &[],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        "clojure" | "lisp" | "wasm" | "asm" => LangSpec {
            comment: CommentStyle::Semicolon,
            keywords: &[
                "begin",
                "call",
                "cond",
                "def",
                "define",
                "defmacro",
                "defn",
                "defprotocol",
                "defrecord",
                "deftype",
                "do",
                "export",
                "fn",
                "func",
                "global",
                "if",
                "import",
                "jmp",
                "lambda",
                "let",
                "local",
                "loop",
                "memory",
                "module",
                "mov",
                "ns",
                "param",
                "pop",
                "push",
                "quote",
                "recur",
                "ret",
                "result",
                "section",
                "set",
                "table",
                "try",
                "when",
            ],
            constants: &["true", "false", "nil"],
            types: &["i32", "i64", "f32", "f64", "v128", "funcref", "externref"],
            case_insensitive: canonical == "asm",
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: canonical == "wasm",
            at_attr: false,
            hash_directive: false,
        },
        "fortran" => LangSpec {
            comment: CommentStyle::None,
            keywords: &[
                "allocate",
                "call",
                "case",
                "contains",
                "continue",
                "cycle",
                "deallocate",
                "do",
                "else",
                "elseif",
                "end",
                "enddo",
                "endif",
                "exit",
                "function",
                "if",
                "implicit",
                "intent",
                "interface",
                "module",
                "none",
                "only",
                "parameter",
                "print",
                "private",
                "program",
                "public",
                "read",
                "recursive",
                "result",
                "return",
                "select",
                "stop",
                "subroutine",
                "then",
                "type",
                "use",
                "where",
                "while",
                "write",
            ],
            constants: &["true", "false"],
            types: &[
                "integer",
                "real",
                "complex",
                "logical",
                "character",
                "double",
            ],
            case_insensitive: true,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: true,
        },
        "cmake" => LangSpec {
            comment: CommentStyle::Hash,
            keywords: &[
                "add_custom_command",
                "add_custom_target",
                "add_executable",
                "add_library",
                "add_subdirectory",
                "cmake_minimum_required",
                "else",
                "elseif",
                "endforeach",
                "endfunction",
                "endif",
                "endmacro",
                "endwhile",
                "find_package",
                "foreach",
                "function",
                "if",
                "include",
                "install",
                "macro",
                "message",
                "option",
                "project",
                "return",
                "set",
                "target_include_directories",
                "target_link_libraries",
                "while",
            ],
            constants: &[
                "ON",
                "OFF",
                "TRUE",
                "FALSE",
                "PUBLIC",
                "PRIVATE",
                "INTERFACE",
                "REQUIRED",
            ],
            types: &[],
            case_insensitive: true,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: true,
            at_attr: false,
            hash_directive: false,
        },
        "nix" => LangSpec {
            comment: CommentStyle::Hash,
            keywords: &[
                "assert", "else", "if", "in", "inherit", "let", "or", "rec", "then", "with",
            ],
            constants: &["true", "false", "null"],
            types: &[],
            case_insensitive: false,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: true,
            at_attr: false,
            hash_directive: false,
        },
        "hcl" | "graphql" | "protobuf" | "prisma" | "cue" => LangSpec {
            comment: if matches!(canonical, "hcl" | "graphql") {
                CommentStyle::Hash
            } else {
                CommentStyle::CStyle
            },
            keywords: &[
                "data",
                "datasource",
                "directive",
                "else",
                "enum",
                "extend",
                "for",
                "fragment",
                "generator",
                "if",
                "implements",
                "import",
                "in",
                "input",
                "interface",
                "locals",
                "map",
                "message",
                "model",
                "module",
                "mutation",
                "on",
                "oneof",
                "option",
                "optional",
                "output",
                "package",
                "provider",
                "query",
                "repeated",
                "required",
                "reserved",
                "resource",
                "returns",
                "rpc",
                "scalar",
                "schema",
                "service",
                "subscription",
                "syntax",
                "terraform",
                "type",
                "union",
                "variable",
            ],
            constants: &["true", "false", "null"],
            types: &[
                "string", "bool", "int32", "int64", "uint32", "uint64", "float", "double", "bytes",
                "Int", "Float", "String", "Boolean", "ID", "DateTime", "Json", "number", "list",
                "object", "any",
            ],
            case_insensitive: false,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: canonical == "hcl" || canonical == "graphql",
            at_attr: matches!(canonical, "graphql" | "prisma" | "cue"),
            hash_directive: false,
        },
        "wgsl" | "glsl" | "hlsl" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "alias",
                "break",
                "case",
                "cbuffer",
                "const",
                "continue",
                "continuing",
                "default",
                "discard",
                "do",
                "else",
                "enable",
                "fn",
                "for",
                "if",
                "in",
                "inout",
                "layout",
                "let",
                "loop",
                "out",
                "override",
                "register",
                "return",
                "struct",
                "switch",
                "uniform",
                "var",
                "varying",
                "while",
            ],
            constants: &["true", "false"],
            types: &[
                "bool",
                "f16",
                "f32",
                "i32",
                "u32",
                "float",
                "int",
                "uint",
                "void",
                "vec2",
                "vec3",
                "vec4",
                "vec2f",
                "vec3f",
                "vec4f",
                "mat2",
                "mat3",
                "mat4",
                "mat4x4",
                "float2",
                "float3",
                "float4",
                "sampler",
                "texture_2d",
                "sampler2D",
            ],
            case_insensitive: false,
            single_quote_string: false,
            backtick_string: false,
            dollar_vars: false,
            at_attr: canonical == "wgsl",
            hash_directive: canonical != "wgsl",
        },
        "solidity" => LangSpec {
            comment: CommentStyle::CStyle,
            keywords: &[
                "abstract",
                "anonymous",
                "as",
                "assembly",
                "break",
                "calldata",
                "catch",
                "constant",
                "constructor",
                "continue",
                "contract",
                "delete",
                "do",
                "else",
                "emit",
                "enum",
                "error",
                "event",
                "external",
                "fallback",
                "for",
                "function",
                "if",
                "immutable",
                "import",
                "indexed",
                "interface",
                "internal",
                "is",
                "library",
                "mapping",
                "memory",
                "modifier",
                "new",
                "override",
                "payable",
                "pragma",
                "private",
                "public",
                "pure",
                "receive",
                "return",
                "returns",
                "revert",
                "storage",
                "struct",
                "try",
                "type",
                "unchecked",
                "using",
                "view",
                "virtual",
                "while",
            ],
            constants: &["true", "false", "wei", "gwei", "ether"],
            types: &[
                "address", "bool", "bytes", "bytes32", "int", "int256", "string", "uint", "uint8",
                "uint256",
            ],
            case_insensitive: false,
            single_quote_string: true,
            backtick_string: false,
            dollar_vars: false,
            at_attr: false,
            hash_directive: false,
        },
        _ => return None,
    };
    Some(spec)
}
