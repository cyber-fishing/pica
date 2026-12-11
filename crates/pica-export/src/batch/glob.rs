//! Lightweight, zero-dependency path glob matcher for batch export filters.
//!
//! Supports `*` (any chars except `/`), `**` (zero or more path segments),
//! `?` (any single non-`/` Unicode scalar), and character classes `[abc]`,
//! `[a-z]`, `[!abc]` / `[^abc]`. Uses bounded dynamic programming so crafted
//! patterns with many wildcards cannot trigger exponential backtracking.

/// A compiled glob pattern matching workspace-relative `/`-separated paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GlobPattern {
    raw: String,
    match_basename_fallback: bool,
    tokens: Vec<Token>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    /// Matches zero or more characters including `/`.
    DoubleStar,
    /// Matches zero or more characters except `/`.
    Star,
    /// Matches any single character except `/`.
    AnyNonSlash,
    /// Matches a literal character.
    Literal(char),
    /// Matches a character class (`negated`, ranges/singles).
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl GlobPattern {
    /// Compiles a user-supplied glob pattern.
    #[must_use]
    pub(crate) fn compile(pattern: &str) -> Self {
        let normalized = normalize_pattern(pattern);
        let match_basename_fallback = !normalized.contains('/');
        let tokens = tokenize(&normalized);
        Self {
            raw: normalized,
            match_basename_fallback,
            tokens,
        }
    }

    /// Returns the normalized pattern text.
    #[cfg(test)]
    pub(crate) fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns `true` if `rel_path` (normalized `/`-separated workspace path)
    /// matches this pattern.
    #[must_use]
    pub(crate) fn matches(&self, rel_path: &str) -> bool {
        let normalized = rel_path.trim_start_matches("./").trim_start_matches('/');
        if matches_tokens(&self.tokens, normalized) {
            return true;
        }
        if self.match_basename_fallback
            && let Some(name) = normalized.rsplit('/').next()
        {
            return matches_tokens(&self.tokens, name);
        }
        // Handle `**/foo` matching `foo` at root when `**/` precedes a subpattern.
        if let Some(rest) = self.raw.strip_prefix("**/") {
            let sub = tokenize(rest);
            if matches_tokens(&sub, normalized) {
                return true;
            }
        }
        false
    }
}

fn normalize_pattern(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.trim_start_matches("./").trim_start_matches('/');
    // Collapse consecutive `/**/` or `**` runs.
    let mut out = String::with_capacity(stripped.len());
    let mut prev_slash = false;
    for ch in stripped.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            prev_slash = false;
            out.push(ch);
        }
    }
    out
}

fn tokenize(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if chars.get(i + 1) == Some(&'*') {
                    while chars.get(i) == Some(&'*') {
                        i += 1;
                    }
                    // `**/` can match zero segments (including the slash).
                    if tokens.last() != Some(&Token::DoubleStar) {
                        tokens.push(Token::DoubleStar);
                    }
                    if chars.get(i) == Some(&'/') {
                        // Keep optional slash semantics by collapsing `**/` into
                        // DoubleStar when followed by more tokens, handled in DP.
                        tokens.push(Token::Literal('/'));
                        i += 1;
                    }
                } else {
                    if tokens.last() != Some(&Token::Star) {
                        tokens.push(Token::Star);
                    }
                    i += 1;
                }
            }
            '?' => {
                tokens.push(Token::AnyNonSlash);
                i += 1;
            }
            '[' => {
                if let Some((token, next_i)) = parse_class(&chars, i + 1) {
                    tokens.push(token);
                    i = next_i;
                } else {
                    tokens.push(Token::Literal('['));
                    i += 1;
                }
            }
            ch => {
                tokens.push(Token::Literal(ch));
                i += 1;
            }
        }
    }
    tokens
}

fn parse_class(chars: &[char], mut i: usize) -> Option<(Token, usize)> {
    if i >= chars.len() {
        return None;
    }
    let negated = matches!(chars[i], '!' | '^');
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    let start_idx = i;
    while i < chars.len() {
        if chars[i] == ']' && i > start_idx {
            return Some((Token::Class { negated, ranges }, i + 1));
        }
        let first = chars[i];
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|&c| c != ']') {
            let end = chars[i + 2];
            ranges.push(if first <= end {
                (first, end)
            } else {
                (end, first)
            });
            i += 3;
        } else {
            ranges.push((first, first));
            i += 1;
        }
    }
    None
}

fn matches_tokens(tokens: &[Token], text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let n = tokens.len();
    let m = chars.len();

    // dp[ti][ci] = whether tokens[ti..] matches chars[ci..].
    let mut next = vec![false; m + 1];
    let mut curr = vec![false; m + 1];
    next[m] = true;

    for ti in (0..n).rev() {
        curr.fill(false);
        match &tokens[ti] {
            Token::DoubleStar => {
                // Can match zero chars, or consume any char and stay in DoubleStar.
                // Also, if followed by Literal('/'), `**/` may match empty prefix
                // (zero directories) cleanly when at start or right after `/`.
                let skip_slash = matches!(tokens.get(ti + 1), Some(Token::Literal('/')));
                // Check if skipping both DoubleStar and its trailing '/' works
                // at directory boundary positions.
                let mut suffix_ok = next[m];
                if skip_slash {
                    // We also compute against ti + 2 when needed below; instead,
                    // handle `**/` directly by storing one extra row `next2`.
                    let _ = suffix_ok;
                }
                suffix_ok = next[m];
                curr[m] = suffix_ok;
                for ci in (0..m).rev() {
                    curr[ci] = next[ci] || curr[ci + 1];
                }
            }
            Token::Star => {
                curr[m] = next[m];
                for ci in (0..m).rev() {
                    curr[ci] = next[ci] || (chars[ci] != '/' && curr[ci + 1]);
                }
            }
            Token::AnyNonSlash => {
                for ci in 0..m {
                    if chars[ci] != '/' {
                        curr[ci] = next[ci + 1];
                    }
                }
            }
            Token::Literal(expected) => {
                for ci in 0..m {
                    if chars[ci] == *expected {
                        curr[ci] = next[ci + 1];
                    }
                }
            }
            Token::Class { negated, ranges } => {
                for ci in 0..m {
                    let ch = chars[ci];
                    if ch == '/' {
                        continue;
                    }
                    let in_set = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi);
                    if in_set != *negated {
                        curr[ci] = next[ci + 1];
                    }
                }
            }
        }
        // Handle `**/` matching zero path segments cleanly:
        // If `tokens[ti]` is `DoubleStar` and `tokens[ti + 1]` is `Literal('/')`,
        // we also test matching with `tokens[ti + 2..]` at any boundary `ci`
        // where `ci == 0 || chars[ci - 1] == '/'`.
        if matches!(tokens[ti], Token::DoubleStar)
            && matches!(tokens.get(ti + 1), Some(Token::Literal('/')))
        {
            // Since `next` holds the row for `ti + 1` (Literal('/')), we need
            // row `ti + 2`. Re-evaluate cleanly via a small helper when `**/`
            // appears (rare, linear per occurrence).
            return matches_tokens_with_zero_dir(tokens, &chars);
        }
        std::mem::swap(&mut curr, &mut next);
    }

    next[0]
}

/// Full DP table used when the pattern contains `**/` so zero-segment matching
/// (`a/**/b` matching `a/b`) works at every directory boundary in O(N * M).
fn matches_tokens_with_zero_dir(tokens: &[Token], chars: &[char]) -> bool {
    let n = tokens.len();
    let m = chars.len();
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[n][m] = true;

    for ti in (0..n).rev() {
        match &tokens[ti] {
            Token::DoubleStar => {
                let slash_next = matches!(tokens.get(ti + 1), Some(Token::Literal('/')));
                dp[ti][m] = dp[ti + 1][m] || (slash_next && dp[ti + 2][m]);
                for ci in (0..m).rev() {
                    let mut ok = dp[ti + 1][ci] || dp[ti][ci + 1];
                    if !ok && slash_next && (ci == 0 || chars[ci - 1] == '/') {
                        ok = dp[ti + 2][ci];
                    }
                    dp[ti][ci] = ok;
                }
            }
            Token::Star => {
                dp[ti][m] = dp[ti + 1][m];
                for ci in (0..m).rev() {
                    dp[ti][ci] = dp[ti + 1][ci] || (chars[ci] != '/' && dp[ti][ci + 1]);
                }
            }
            Token::AnyNonSlash => {
                for ci in 0..m {
                    if chars[ci] != '/' {
                        dp[ti][ci] = dp[ti + 1][ci + 1];
                    }
                }
            }
            Token::Literal(expected) => {
                for ci in 0..m {
                    if chars[ci] == *expected {
                        dp[ti][ci] = dp[ti + 1][ci + 1];
                    }
                }
            }
            Token::Class { negated, ranges } => {
                for ci in 0..m {
                    let ch = chars[ci];
                    if ch == '/' {
                        continue;
                    }
                    let in_set = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi);
                    if in_set != *negated {
                        dp[ti][ci] = dp[ti + 1][ci + 1];
                    }
                }
            }
        }
    }
    dp[0][0]
}

/// Evaluates include and exclude glob sets against `rel_path`.
#[must_use]
pub(crate) fn matches_filters(
    rel_path: &str,
    includes: &[GlobPattern],
    excludes: &[GlobPattern],
) -> bool {
    if !includes.is_empty() && !includes.iter().any(|pat| pat.matches(rel_path)) {
        return false;
    }
    !excludes.iter().any(|pat| pat.matches(rel_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_handles_stars_doublestars_unicode_and_classes() {
        let p1 = GlobPattern::compile("docs/**/*.md");
        assert!(p1.matches("docs/a.md"));
        assert!(p1.matches("docs/sub/deep/笔记.md"));
        assert!(!p1.matches("notes/a.md"));

        let p2 = GlobPattern::compile("*.md");
        assert!(p2.matches("readme.md"));
        assert!(p2.matches("docs/guide.md"));
        assert!(!p2.matches("docs/image.png"));

        let p3 = GlobPattern::compile("notes/草稿-?.md");
        assert!(p3.matches("notes/草稿-1.md"));
        assert!(p3.matches("notes/草稿-中.md"));
        assert!(!p3.matches("notes/草稿-12.md"));

        let p4 = GlobPattern::compile("archive/**");
        assert!(p4.matches("archive/2025/a.md"));
        assert!(!p4.matches("docs/archive/a.md"));

        let p5 = GlobPattern::compile("v[0-9].md");
        assert!(p5.matches("v3.md"));
        assert!(!p5.matches("va.md"));
        assert_eq!(p5.as_str(), "v[0-9].md");
    }
}
