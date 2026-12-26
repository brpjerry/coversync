//! Library folder structure templates, e.g. `{album_artist}/{album}/{track_number} - {title}`.
//!
//! Variables are rule catalog ids (see `rules::CATALOG`) plus `{year}`. Each `/`
//! starts a folder; the file extension is added automatically. `{track_number}`
//! is zero-padded to two digits. `{album:40}` keeps at most 40 characters of
//! the value, cut at a word break when one is close.
//!
//! Conditionals use Jinja-style `{% if ... %}` / `{% elif ... %}` /
//! `{% else %}` / `{% endif %}` blocks, which may span multiple lines and
//! multiple folders (`/`), and may nest:
//!
//! ```text
//! {% if collection == "Soundtracks" %}
//!   {collection}/{album}
//! {% elif collection %}
//!   {collection}/{album_artist}/{album}
//! {% else %}
//!   {album_artist}/{album}
//! {% endif %}
//! /{% if multi_disc %}{disc_number}-{% endif %}{% if not single %}{track_number} - {% endif %}{title}
//! ```
//!
//! Conditions support tag presence (`collection`), exact equality/inequality
//! (`collection == "Soundtracks"`, `collection != "Soundtracks"`), membership
//! (`collection in ("Anime", "Games")`, `collection not in (...)`), boolean
//! `and` / `or` / `not` / `( ... )`, and the album flags `multi_disc` and
//! `single`. For tags that hold several values (artists, genres), `==` / `in`
//! match if any split value matches, and an absent tag satisfies `!=` / `not in`.
//! Newlines and indentation around line breaks are ignored so templates can be
//! formatted across lines; inline spaces on a single line are kept.
//!
//! Reusable path fragments can be declared at the top level with `{% set %}`
//! (before use, without reassignment) in either inline or block form:
//!
//! ```text
//! {% set album_slug = {album}/<{disc_number}-><{track_number} - >{title} %}
//! {% set track_name %}
//!   {% if multi_disc %}{disc_number}-{% endif %}{title}
//! {% endset %}
//! ```
//!
//! Declared variables expand wherever `{name}` appears in a path, cannot shadow
//! built-in or custom tags, cannot take length limits (`{name:40}`), and cannot
//! be used inside `{% if %}` conditions or legacy `< >` parts.
//!
//! Legacy optional parts in `< >` are also supported: `<{disc_number}->` is
//! left out when a variable in it has no value, when it holds `{disc_number}`
//! and the album has one disc, or when it holds `{track_number}` and the album
//! is a single (one track on one disc). A folder that's nothing but omitted
//! optional/conditional parts is left out with them. `{collection}` is optional
//! wherever it is, as albums in none have no value: `{collection}/{album}` is
//! just `{album}` for them.
//!
//! A tag that holds several values joined by Library setup's separator
//! (artists, genres: see [`split::holds_several`]) gives a name its first:
//! `{album_artist}` of `Ado;Eve` is `Ado`, and of `Unit (A;B);Eve`,
//! `Unit (A;B)` (see [`split::first_value`]).
//! The album's disc and track totals come from the `disc_total` and
//! `track_total` values, or a `2/3` style number.
//!
//! Every name a template makes can be written on Windows, SMB shares and
//! FAT32 or exFAT cards: values have the characters those can't hold
//! replaced, a template's own text can't have them, names Windows keeps
//! for devices (CON, NUL, COM1, …) get a `_` in front, and no name ends in
//! a dot or space or is `..`. A folder name or a file's name before its
//! extension is at most [`MAX_NAME`] bytes. How long a whole path may be is
//! up to where it goes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

use crate::{Error, Result, rules, split};

/// A disc number only when the album has more than one disc, and a track
/// number unless it's a single.
pub const DEFAULT: &str = "{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}";

pub const SUGGESTIONS: &[&str] = &[
    DEFAULT,
    "{album_artist}/{year} - {album}/<{disc_number}-><{track_number} - >{title}",
    "{album_artist}/{album}/<Disc {disc_number}>/<{track_number} - >{title}",
    "{album_artist}/{album}/{track_number} - {title}",
    "{genre}/{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}",
    "{collection}/{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}",
    "{album_artist} - {album}/<{disc_number}-><{track_number} >{artist} - {title}",
];

/// `{year}` is the date tag's year (see [`year`]).
pub const YEAR: &str = "year";

/// A date's year: its first four digits in a row ("2003-04-01",
/// "05/2003", "20030401").
pub fn year(date: &str) -> Option<&str> {
    static FOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new("[0-9]{4}").unwrap());
    FOUR.find(date).map(|m| m.as_str())
}
/// The longest a variable can be limited to; a folder name or a file's
/// name before its extension is capped at [`MAX_NAME`] bytes anyway.
pub const MAX_LIMIT: usize = 180;

/// Maximum nesting depth for `{% if %}` blocks and parenthesized expressions.
const MAX_DEPTH: usize = 32;

/// Maximum total AST nodes (including expanded `{% set %}` variables) to guard
/// against exponential macro expansion.
const MAX_EXPANDED_NODES: usize = 4096;

/// Keywords and flags that cannot be used as `{% set %}` variable names.
const RESERVED_NAMES: &[&str] = &[
    "if",
    "elif",
    "else",
    "endif",
    "set",
    "endset",
    "and",
    "or",
    "not",
    "in",
    "multi_disc",
    "single",
];

/// A template parse error with its 1-based line and column in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Expr {
    /// A tag variable has a non-empty value.
    Var(String),
    /// Album has more than one disc (`!one_disc`).
    MultiDisc,
    /// Album is a single (`one_disc && track_total == 1`).
    Single,
    /// Exact match against a tag's value (or any split value for multi-value tags).
    Eq(String, String),
    /// True when the tag is absent or none of its split values matches.
    Ne(String, String),
    /// Exact match against any listed string (or any split value for multi-value tags).
    In(String, Vec<String>),
    /// True when the tag is absent or none of its split values is in the list.
    NotIn(String, Vec<String>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Text(String, usize),
    Slash(usize),
    /// A variable, the most characters of its value to keep, and its byte offset.
    Var(String, Option<usize>, usize),
    /// Legacy `< >` optional section (single-segment, non-nested), or `{collection}`.
    Optional(Vec<Node>),
    /// `{% if cond %}...{% elif cond %}...{% else %}...{% endif %}`.
    If {
        branches: Vec<(Expr, Vec<Node>)>,
        else_branch: Option<Vec<Node>>,
    },
}

/// A parsed structure template: folders separated by `/`, the last being the file name.
#[derive(Debug, Clone)]
pub struct Template {
    nodes: Vec<Node>,
    /// Joins the values of a tag that holds several; blank splits nothing.
    separator: String,
    /// Album-scoped custom tag ids known when this template was parsed.
    album_custom: HashSet<String>,
}

fn known(name: &str, custom: &[rules::CustomTag]) -> Option<String> {
    if name == YEAR {
        return Some(YEAR.to_string());
    }
    if let Some(k) = rules::kind(name) {
        return Some(k.id.to_string());
    }
    rules::custom_tag(name, custom).map(|c| c.id.clone())
}

/// 1-based line and character column of byte offset `at` in `source`.
fn line_col(source: &str, at: usize) -> (usize, usize) {
    let prefix = &source[..at.min(source.len())];
    let mut line = 1;
    let mut col = 1;
    let mut chars = prefix.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            line += 1;
            col = 1;
        } else if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn err_at(source: &str, at: usize, message: impl Into<String>) -> ParseError {
    let (line, column) = line_col(source, at);
    ParseError {
        message: message.into(),
        line,
        column,
    }
}

/// Clean a literal text chunk. If it spans lines, strip indentation and
/// trailing whitespace around line breaks while keeping inline spaces on the
/// same line; validate each retained source slice at its exact byte offset.
fn clean_literal(raw: &str, source: &str, at: usize) -> std::result::Result<String, ParseError> {
    let mut cleaned = String::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut first = true;
    while i < bytes.len() {
        let line_start = i;
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        let content_end = i;
        let has_break = i < bytes.len();
        if has_break {
            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
        }
        let line = &raw[line_start..content_end];
        let piece = if first { line } else { line.trim_start() };
        let start = at + line_start + (line.len() - piece.len());
        let piece = if has_break { piece.trim_end() } else { piece };
        if let Some((off, c)) = piece
            .char_indices()
            .find(|(_, c)| c.is_control() || NOT_IN_NAMES.contains(c))
        {
            let what = if c.is_control() {
                "A control character".to_string()
            } else {
                format!("'{c}'")
            };
            return Err(err_at(
                source,
                start + off,
                format!(
                    "{what} isn't allowed in file or folder names on Windows or removable media; use - or _ instead."
                ),
            ));
        }
        cleaned.push_str(piece);
        first = false;
    }
    Ok(cleaned)
}

enum VarToken {
    Tag(Node),
    Declared(String, usize),
}

/// Parse `{name}` or `{name:limit}` starting at `at` (which points at `{`).
/// Returns the parsed token (either a tag variable or a declared `{% set %}`
/// variable) and the byte offset right after `}`.
fn parse_var_token(
    source: &str,
    at: usize,
    end_limit: usize,
    custom: &[rules::CustomTag],
    vars: &HashMap<String, Vec<Node>>,
) -> std::result::Result<(VarToken, usize), ParseError> {
    let slice = &source[at..end_limit];
    let mut close = None;
    for (i, c) in slice[1..].char_indices() {
        match c {
            '}' => {
                close = Some(1 + i);
                break;
            }
            '{' | '/' => break,
            _ => {}
        }
    }
    let Some(end) = close else {
        return Err(err_at(source, at, "Unclosed {."));
    };
    let inner = slice[1..end].trim();
    let (name, limit) = match inner.split_once(':') {
        Some((name, limit)) => (name.trim(), Some(limit.trim())),
        None => (inner, None),
    };
    if vars.contains_key(name) {
        if let Some(lim) = limit {
            return Err(err_at(
                source,
                at,
                format!(
                    "Length limits like {{{name}:{lim}}} only work on tag variables; put the limit inside {{% set {name} ... %}} instead."
                ),
            ));
        }
        return Ok((VarToken::Declared(name.to_string(), at), at + end + 1));
    }
    let Some(id) = known(name, custom) else {
        return Err(err_at(source, at, format!("Unknown variable {{{name}}}.")));
    };
    let limit = match limit {
        None => None,
        Some(n) => match n.parse::<usize>() {
            Ok(n @ 1..=MAX_LIMIT) => Some(n),
            _ => {
                return Err(err_at(
                    source,
                    at,
                    format!(
                        "{{{inner}}}: length limit must be a number from 1 to {MAX_LIMIT} (e.g., {{{name}:40}})."
                    ),
                ));
            }
        },
    };
    Ok((VarToken::Tag(Node::Var(id, limit, at)), at + end + 1))
}

/// Parse a legacy `< ... >` optional section starting at `at` (pointing at `<`).
/// Cannot contain `/`, newlines, nested `< >`, or `{% %}`.
fn parse_optional(
    source: &str,
    at: usize,
    end_limit: usize,
    custom: &[rules::CustomTag],
    vars: &HashMap<String, Vec<Node>>,
) -> std::result::Result<(Node, usize), ParseError> {
    let slice = &source[at + 1..end_limit];
    let mut close = None;
    let bytes = slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'>' => {
                close = Some(i);
                break;
            }
            b'<' => {
                return Err(err_at(
                    source,
                    at + 1 + i,
                    "Nested < > sections aren't allowed.",
                ));
            }
            b'/' => {
                return Err(err_at(source, at, "Unclosed <."));
            }
            b'{' if bytes.get(i + 1) == Some(&b'%') => {
                return Err(err_at(
                    source,
                    at + 1 + i,
                    "A {% ... %} block can't be inside < >; put < > inside {% if %} instead.",
                ));
            }
            _ => i += 1,
        }
    }
    let Some(end) = close else {
        return Err(err_at(source, at, "Unclosed <."));
    };
    let inner_start = at + 1;
    let inner_end = inner_start + end;
    let mut parts = Vec::new();
    let mut pos = inner_start;
    while pos < inner_end {
        let rest = &source[pos..inner_end];
        match rest.find(['{', '}', '\n', '\r']) {
            Some(off) if matches!(rest.as_bytes()[off], b'\n' | b'\r') => {
                return Err(err_at(
                    source,
                    pos + off,
                    "A literal in < > can't span lines.",
                ));
            }
            Some(off) if rest.as_bytes()[off] == b'}' => {
                return Err(err_at(source, pos + off, "Unmatched }."));
            }
            Some(off) => {
                if off > 0 {
                    let lit = clean_literal(&rest[..off], source, pos)?;
                    if !lit.is_empty() {
                        parts.push(Node::Text(lit, pos));
                    }
                }
                let (tok, next) = parse_var_token(source, pos + off, inner_end, custom, vars)?;
                match tok {
                    VarToken::Tag(var) => parts.push(var),
                    VarToken::Declared(name, var_at) => {
                        return Err(err_at(
                            source,
                            var_at,
                            format!(
                                "Declared variable {{{name}}} can't be used inside < >; put < > inside {{% set %}} or use {{% if %}} instead."
                            ),
                        ));
                    }
                }
                pos = next;
            }
            None => {
                let lit = clean_literal(rest, source, pos)?;
                if !lit.is_empty() {
                    parts.push(Node::Text(lit, pos));
                }
                pos = inner_end;
            }
        }
    }
    if !parts.iter().any(|p| matches!(p, Node::Var(..))) {
        return Err(err_at(
            source,
            at,
            "An optional < > section must contain at least one variable (e.g., <{disc_number}->).",
        ));
    }
    Ok((Node::Optional(parts), inner_end + 1))
}

/// True when the directive starting with `{%` at `at` begins with keyword `set`.
fn is_set_directive(source: &str, at: usize, end_limit: usize) -> bool {
    let rest = &source[at + 2..end_limit];
    let trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let Some(after) = trimmed.strip_prefix("set") else {
        return false;
    };
    after
        .as_bytes()
        .first()
        .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
}

/// Find the closing `%}` for a `{%` starting at `at`. Condition directives ignore
/// `%}` inside quoted strings; `{% set ... %}` holds a raw template fragment
/// (where `'` is a valid filename character), so it scans directly for `%}`.
fn find_directive_end(
    source: &str,
    at: usize,
    end_limit: usize,
) -> std::result::Result<usize, ParseError> {
    let bytes = source.as_bytes();
    if is_set_directive(source, at, end_limit) {
        let mut i = at + 2;
        while i + 1 < end_limit {
            if bytes[i] == b'%' && bytes[i + 1] == b'}' {
                return Ok(i);
            }
            i += 1;
        }
        return Err(err_at(source, at, "Unclosed {%."));
    }
    let mut i = at + 2;
    let mut quote: Option<u8> = None;
    while i < end_limit {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < end_limit {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                quote = Some(b);
                i += 1;
            }
            b'%' if i + 1 < end_limit && bytes[i + 1] == b'}' => return Ok(i),
            _ => i += 1,
        }
    }
    Err(err_at(source, at, "Unclosed {%."))
}

enum SetHeader {
    Inline {
        name: String,
        rhs_start: usize,
        rhs_end: usize,
    },
    Block {
        name: String,
    },
}

fn parse_set_header(
    source: &str,
    at: usize,
    close: usize,
    custom: &[rules::CustomTag],
    vars: &HashMap<String, Vec<Node>>,
    strict: bool,
) -> std::result::Result<SetHeader, ParseError> {
    let bytes = source.as_bytes();
    let mut i = at + 2;
    while i < close && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    // Caller checked `is_set_directive`, so `set` sits right here.
    debug_assert!(source[i..close].starts_with("set"));
    i += 3;
    while i < close && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let name_start = i;
    if i < close && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
        i += 1;
        while i < close && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
    }
    if i == name_start {
        return Err(err_at(
            source,
            name_start,
            "Expected a variable name after 'set' (e.g., {% set album_slug = ... %}).",
        ));
    }
    let name = &source[name_start..i];
    if RESERVED_NAMES.contains(&name) {
        return Err(err_at(
            source,
            name_start,
            format!("'{name}' is a reserved name and can't be used with {{% set %}}."),
        ));
    }
    if strict && known(name, custom).is_some() {
        return Err(err_at(
            source,
            name_start,
            format!("'{name}' is already a tag variable and can't be redefined with {{% set %}}."),
        ));
    }
    if vars.contains_key(name) {
        return Err(err_at(
            source,
            name_start,
            format!(
                "Variable '{name}' is already declared; each {{% set %}} name can only be defined once."
            ),
        ));
    }
    while i < close && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i == close {
        return Ok(SetHeader::Block {
            name: name.to_string(),
        });
    }
    if bytes[i] == b'=' {
        let after_eq = i + 1;
        let rhs_raw = &source[after_eq..close];
        let Some(first_non_ws) = rhs_raw.find(|c: char| !c.is_whitespace()) else {
            return Err(err_at(
                source,
                after_eq,
                format!("Expected a value after '=' in {{% set {name} = ... %}}."),
            ));
        };
        return Ok(SetHeader::Inline {
            name: name.to_string(),
            rhs_start: after_eq + first_non_ws,
            rhs_end: after_eq + rhs_raw.trim_end().len(),
        });
    }
    Err(err_at(
        source,
        i,
        "Expected '=' or '%}' after variable name in {% set %}.",
    ))
}

enum Directive {
    If(Expr),
    Elif(Expr),
    Else,
    Endif,
    Endset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExprTok {
    Ident(String),
    Str(String),
    Eq,
    Ne,
    LParen,
    RParen,
    Comma,
}

/// Tokenize the inside of a `{% ... %}` directive. `base` is the byte offset of `raw` in `source`.
fn lex_expr(
    raw: &str,
    source: &str,
    base: usize,
) -> std::result::Result<Vec<(ExprTok, usize)>, ParseError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let pos = base + i;
        match b {
            b'(' => {
                out.push((ExprTok::LParen, pos));
                i += 1;
            }
            b')' => {
                out.push((ExprTok::RParen, pos));
                i += 1;
            }
            b',' => {
                out.push((ExprTok::Comma, pos));
                i += 1;
            }
            b'=' if bytes.get(i + 1) == Some(&b'=') => {
                out.push((ExprTok::Eq, pos));
                i += 2;
            }
            b'=' => {
                return Err(err_at(
                    source,
                    pos,
                    "Use '==' to compare values inside {% ... %}.",
                ));
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                out.push((ExprTok::Ne, pos));
                i += 2;
            }
            b'!' => {
                return Err(err_at(source, pos, "Use 'not' (or '!=') inside {% ... %}."));
            }
            b'"' | b'\'' => {
                let q = b;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = raw[i..].chars().next().unwrap();
                    if ch as u32 == u32::from(q) {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        i += 1;
                        let Some(esc) = raw[i..].chars().next() else {
                            break;
                        };
                        match esc {
                            '"' | '\'' | '\\' => s.push(esc),
                            _ => {
                                return Err(err_at(
                                    source,
                                    base + i - 1,
                                    format!("Unknown escape '\\{esc}' in string."),
                                ));
                            }
                        }
                        i += esc.len_utf8();
                    } else {
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(err_at(source, pos, "Unclosed string in {% ... %}."));
                }
                out.push((ExprTok::Str(s), pos));
            }
            b'{' => {
                return Err(err_at(
                    source,
                    pos,
                    "Inside {% ... %}, write variable names without braces (e.g., 'collection', not '{collection}').",
                ));
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push((ExprTok::Ident(raw[start..i].to_string()), pos));
            }
            _ => {
                let ch = raw[i..].chars().next().unwrap();
                return Err(err_at(
                    source,
                    pos,
                    format!("Unexpected '{ch}' in {{% ... %}}."),
                ));
            }
        }
    }
    Ok(out)
}

struct ExprParser<'a> {
    source: &'a str,
    tokens: Vec<(ExprTok, usize)>,
    pos: usize,
    end_pos: usize,
    custom: &'a [rules::CustomTag],
    vars: &'a HashMap<String, Vec<Node>>,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&(ExprTok, usize)> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<(ExprTok, usize)> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some((ExprTok::Ident(s), _)) if s == kw)
    }

    fn cur_pos(&self) -> usize {
        self.peek().map_or(self.end_pos, |(_, p)| *p)
    }

    fn parse_or(&mut self, depth: usize) -> std::result::Result<Expr, ParseError> {
        let mut lhs = self.parse_and(depth)?;
        while self.is_kw("or") {
            self.next();
            let rhs = self.parse_and(depth)?;
            lhs = Expr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: usize) -> std::result::Result<Expr, ParseError> {
        let mut lhs = self.parse_not(depth)?;
        while self.is_kw("and") {
            self.next();
            let rhs = self.parse_not(depth)?;
            lhs = Expr::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_not(&mut self, depth: usize) -> std::result::Result<Expr, ParseError> {
        if self.is_kw("not") {
            let pos = self.cur_pos();
            if depth >= MAX_DEPTH {
                return Err(err_at(self.source, pos, "Condition is nested too deeply."));
            }
            self.next();
            return Ok(Expr::Not(Box::new(self.parse_not(depth + 1)?)));
        }
        self.parse_atom(depth)
    }

    fn parse_atom(&mut self, depth: usize) -> std::result::Result<Expr, ParseError> {
        let Some((tok, pos)) = self.next() else {
            return Err(err_at(
                self.source,
                self.end_pos,
                "Expected a condition in {% ... %}.",
            ));
        };
        match tok {
            ExprTok::LParen => {
                if depth >= MAX_DEPTH {
                    return Err(err_at(self.source, pos, "Condition is nested too deeply."));
                }
                let inner = self.parse_or(depth + 1)?;
                match self.next() {
                    Some((ExprTok::RParen, _)) => Ok(inner),
                    _ => Err(err_at(
                        self.source,
                        pos,
                        "Unclosed '(' in {% ... %} condition.",
                    )),
                }
            }
            ExprTok::Ident(name) => {
                if name == "multi_disc" || name == "single" {
                    if matches!(self.peek(), Some((ExprTok::Eq | ExprTok::Ne, _)))
                        || self.is_kw("in")
                        || (self.is_kw("not")
                            && matches!(
                                self.tokens.get(self.pos + 1),
                                Some((ExprTok::Ident(s), _)) if s == "in"
                            ))
                    {
                        return Err(err_at(
                            self.source,
                            self.cur_pos(),
                            format!(
                                "'{name}' is a flag, not a text tag; use it on its own (e.g., '{{% if {name} %}}')."
                            ),
                        ));
                    }
                    return Ok(if name == "multi_disc" {
                        Expr::MultiDisc
                    } else {
                        Expr::Single
                    });
                }
                if matches!(
                    name.as_str(),
                    "if" | "elif" | "else" | "endif" | "and" | "or" | "not" | "in"
                ) {
                    return Err(err_at(
                        self.source,
                        pos,
                        format!("Unexpected keyword '{name}' in condition."),
                    ));
                }
                let Some(id) = known(&name, self.custom) else {
                    if self.vars.contains_key(&name) {
                        return Err(err_at(
                            self.source,
                            pos,
                            format!(
                                "'{name}' is a declared variable and can't be used in a condition; test the tags inside it instead."
                            ),
                        ));
                    }
                    return Err(err_at(
                        self.source,
                        pos,
                        format!("Unknown variable '{name}' in condition."),
                    ));
                };
                match self.peek() {
                    Some((ExprTok::Eq, _)) => {
                        self.next();
                        let s = self.expect_string("==")?;
                        Ok(Expr::Eq(id, s))
                    }
                    Some((ExprTok::Ne, _)) => {
                        self.next();
                        let s = self.expect_string("!=")?;
                        Ok(Expr::Ne(id, s))
                    }
                    Some((ExprTok::Ident(kw), _)) if kw == "in" => {
                        self.next();
                        let list = self.parse_string_list()?;
                        Ok(Expr::In(id, list))
                    }
                    Some((ExprTok::Ident(kw), _))
                        if kw == "not"
                            && matches!(
                                self.tokens.get(self.pos + 1),
                                Some((ExprTok::Ident(s), _)) if s == "in"
                            ) =>
                    {
                        self.next();
                        self.next();
                        let list = self.parse_string_list()?;
                        Ok(Expr::NotIn(id, list))
                    }
                    _ => Ok(Expr::Var(id)),
                }
            }
            ExprTok::Str(_) => Err(err_at(
                self.source,
                pos,
                "Put the variable name on the left of '==' (e.g., collection == \"Soundtracks\").",
            )),
            _ => Err(err_at(
                self.source,
                pos,
                "Expected a variable name or '(' in condition.",
            )),
        }
    }

    fn expect_string(&mut self, op: &str) -> std::result::Result<String, ParseError> {
        let pos = self.cur_pos();
        match self.next() {
            Some((ExprTok::Str(s), _)) => Ok(s),
            _ => Err(err_at(
                self.source,
                pos,
                format!("Expected a quoted value after '{op}', like {op} \"Soundtracks\"."),
            )),
        }
    }

    fn parse_string_list(&mut self) -> std::result::Result<Vec<String>, ParseError> {
        let open_pos = self.cur_pos();
        match self.next() {
            Some((ExprTok::LParen, _)) => {}
            _ => {
                return Err(err_at(
                    self.source,
                    open_pos,
                    "Expected a parenthesized list after 'in', like in (\"Anime\", \"Games\").",
                ));
            }
        }
        let mut items = Vec::new();
        loop {
            match self.peek() {
                Some((ExprTok::RParen, _)) if !items.is_empty() => {
                    self.next();
                    return Ok(items);
                }
                Some((ExprTok::Str(_), _)) => {
                    if let Some((ExprTok::Str(s), _)) = self.next() {
                        items.push(s);
                    }
                    match self.peek() {
                        Some((ExprTok::Comma, _)) => {
                            self.next();
                        }
                        Some((ExprTok::RParen, _)) => {
                            self.next();
                            return Ok(items);
                        }
                        _ => {
                            return Err(err_at(
                                self.source,
                                self.cur_pos(),
                                "Expected ',' or ')' in value list.",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(err_at(
                        self.source,
                        self.cur_pos(),
                        "Expected a quoted value in list, like (\"Anime\", \"Games\").",
                    ));
                }
            }
        }
    }
}

fn parse_directive(
    source: &str,
    at: usize,
    close: usize,
    custom: &[rules::CustomTag],
    vars: &HashMap<String, Vec<Node>>,
) -> std::result::Result<Directive, ParseError> {
    let inner_start = at + 2;
    let raw = &source[inner_start..close];
    let tokens = lex_expr(raw, source, inner_start)?;
    if let Some((_, pos)) = tokens
        .iter()
        .filter(|(tok, _)| matches!(tok, ExprTok::Ident(k) if k == "and" || k == "or"))
        .nth(MAX_DEPTH)
    {
        return Err(err_at(
            source,
            *pos,
            "Too many boolean operators in condition.",
        ));
    }
    let Some((first, first_pos)) = tokens.first().cloned() else {
        return Err(err_at(source, at, "Empty {% %} block."));
    };
    let ExprTok::Ident(kw) = first else {
        return Err(err_at(
            source,
            first_pos,
            "Expected 'if', 'elif', 'else', 'endif', 'set', or 'endset' after '{%'.",
        ));
    };
    let mut parser = ExprParser {
        source,
        tokens: tokens.into_iter().skip(1).collect(),
        pos: 0,
        end_pos: close,
        custom,
        vars,
    };
    match kw.as_str() {
        "if" => {
            let expr = parser.parse_or(0)?;
            if let Some((_, extra)) = parser.peek() {
                return Err(err_at(
                    source,
                    *extra,
                    "Unexpected text after condition in {% if %}.",
                ));
            }
            Ok(Directive::If(expr))
        }
        "elif" => {
            let expr = parser.parse_or(0)?;
            if let Some((_, extra)) = parser.peek() {
                return Err(err_at(
                    source,
                    *extra,
                    "Unexpected text after condition in {% elif %}.",
                ));
            }
            Ok(Directive::Elif(expr))
        }
        "else" => {
            if let Some((_, extra)) = parser.peek() {
                return Err(err_at(
                    source,
                    *extra,
                    "{% else %} doesn't take a condition; use {% elif ... %}.",
                ));
            }
            Ok(Directive::Else)
        }
        "endif" => {
            if let Some((_, extra)) = parser.peek() {
                return Err(err_at(source, *extra, "Unexpected text in {% endif %}."));
            }
            Ok(Directive::Endif)
        }
        "endset" => {
            if let Some((_, extra)) = parser.peek() {
                return Err(err_at(source, *extra, "Unexpected text in {% endset %}."));
            }
            Ok(Directive::Endset)
        }
        other => Err(err_at(
            source,
            first_pos,
            format!(
                "Unknown directive '{{% {other} %}}'; expected if, elif, else, endif, set, or endset."
            ),
        )),
    }
}

enum Stop {
    End,
    Elif(Expr, usize),
    Else(usize),
    Endif,
    Endset,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseCtx {
    TopLevel,
    IfBranch { inside_set: bool },
    SetBlock,
    InlineSet,
}

fn count_nodes(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|n| match n {
            Node::Text(_, _) | Node::Slash(_) | Node::Var(..) => 1,
            Node::Optional(inner) => 1 + count_nodes(inner),
            Node::If {
                branches,
                else_branch,
            } => {
                1 + branches.iter().map(|(_, b)| count_nodes(b)).sum::<usize>()
                    + else_branch.as_deref().map_or(0, count_nodes)
            }
        })
        .sum()
}

fn max_if_depth(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|n| match n {
            Node::If {
                branches,
                else_branch,
            } => {
                let inner = branches
                    .iter()
                    .map(|(_, b)| max_if_depth(b))
                    .chain(else_branch.as_deref().map(max_if_depth))
                    .max()
                    .unwrap_or(0);
                1 + inner
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn remap_offsets(nodes: &mut [Node], at: usize) {
    for node in nodes {
        match node {
            Node::Text(_, pos) | Node::Slash(pos) | Node::Var(_, _, pos) => *pos = at,
            Node::Optional(inner) => remap_offsets(inner, at),
            Node::If {
                branches,
                else_branch,
            } => {
                for (_, body) in branches {
                    remap_offsets(body, at);
                }
                if let Some(body) = else_branch {
                    remap_offsets(body, at);
                }
            }
        }
    }
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
    end: usize,
    custom: &'a [rules::CustomTag],
    vars: HashMap<String, Vec<Node>>,
    node_budget: usize,
    check_folder_vars: bool,
}

impl<'a> Parser<'a> {
    fn spend(&mut self, cost: usize, at: usize) -> std::result::Result<(), ParseError> {
        if cost > self.node_budget {
            return Err(err_at(
                self.source,
                at,
                "The folder structure expands too many declared variables; simplify nested {% set %} definitions.",
            ));
        }
        self.node_budget -= cost;
        Ok(())
    }

    fn parse_nodes(
        &mut self,
        ctx: ParseCtx,
        depth: usize,
    ) -> std::result::Result<(Vec<Node>, Stop), ParseError> {
        let mut nodes = Vec::new();
        while self.pos < self.end {
            let rest = &self.source[self.pos..self.end];
            // Find the next special delimiter.
            let next_special = rest.find(['/', '<', '>', '{', '}']);
            let text_len = next_special.unwrap_or(rest.len());
            if text_len > 0 {
                let raw = &rest[..text_len];
                // Preserve legacy trimming beside `/` (including tabs beside `/`).
                let piece = if self.source[..self.pos].ends_with('/') {
                    raw.trim_start()
                } else {
                    raw
                };
                let at = self.pos + (raw.len() - piece.len());
                let piece = if rest[text_len..].starts_with('/') {
                    piece.trim_end()
                } else {
                    piece
                };
                let lit = clean_literal(piece, self.source, at)?;
                if !lit.is_empty() {
                    self.spend(1, at)?;
                    nodes.push(Node::Text(lit, at));
                }
                self.pos += text_len;
                if self.pos >= self.end {
                    break;
                }
            }
            let b = self.source.as_bytes()[self.pos];
            match b {
                b'/' => {
                    self.spend(1, self.pos)?;
                    nodes.push(Node::Slash(self.pos));
                    self.pos += 1;
                }
                b'>' => return Err(err_at(self.source, self.pos, "Unmatched >.")),
                b'}' => return Err(err_at(self.source, self.pos, "Unmatched }.")),
                b'<' => {
                    let opt_pos = self.pos;
                    let (opt, next) =
                        parse_optional(self.source, opt_pos, self.end, self.custom, &self.vars)?;
                    self.spend(count_nodes(std::slice::from_ref(&opt)), opt_pos)?;
                    nodes.push(opt);
                    self.pos = next;
                }
                b'{' if self.source.as_bytes().get(self.pos + 1) == Some(&b'%') => {
                    let dir_pos = self.pos;
                    if ctx == ParseCtx::InlineSet {
                        return Err(err_at(
                            self.source,
                            dir_pos,
                            "Inline {% set name = ... %} can't contain {% ... %}; use {% set name %}...{% endset %} instead.",
                        ));
                    }
                    let close = find_directive_end(self.source, dir_pos, self.end)?;
                    if is_set_directive(self.source, dir_pos, close) {
                        match ctx {
                            ParseCtx::IfBranch { .. } => {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "{% set %} must be at the top level, not inside {% if %}.",
                                ));
                            }
                            ParseCtx::SetBlock => {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "{% set %} blocks can't be nested.",
                                ));
                            }
                            ParseCtx::InlineSet => unreachable!(),
                            ParseCtx::TopLevel => {}
                        }
                        let header = parse_set_header(
                            self.source,
                            dir_pos,
                            close,
                            self.custom,
                            &self.vars,
                            self.check_folder_vars,
                        )?;
                        self.pos = close + 2;
                        let (name, body) = match header {
                            SetHeader::Inline {
                                name,
                                rhs_start,
                                rhs_end,
                            } => {
                                let saved_pos = self.pos;
                                let saved_end = self.end;
                                self.pos = rhs_start;
                                self.end = rhs_end;
                                let parsed = self.parse_nodes(ParseCtx::InlineSet, 0);
                                self.pos = saved_pos;
                                self.end = saved_end;
                                let (body, stop) = parsed?;
                                debug_assert!(matches!(stop, Stop::End));
                                (name, body)
                            }
                            SetHeader::Block { name } => {
                                let (body, stop) = self.parse_nodes(ParseCtx::SetBlock, 0)?;
                                match stop {
                                    Stop::Endset => (name, body),
                                    Stop::End => {
                                        return Err(err_at(
                                            self.source,
                                            dir_pos,
                                            "Unclosed {% set %}: missing {% endset %}.",
                                        ));
                                    }
                                    Stop::Elif(_, _) | Stop::Else(_) | Stop::Endif => {
                                        unreachable!()
                                    }
                                }
                            }
                        };
                        if is_blank_nodes(&body) {
                            return Err(err_at(
                                self.source,
                                dir_pos,
                                format!("Empty {{% set {name} %}} declaration."),
                            ));
                        }
                        if self.check_folder_vars {
                            validate_folder_vars(&body, false, self.source, self.custom)?;
                        }
                        self.vars.insert(name, body);
                        // Drop trailing whitespace after a top-level `{% set %}` at the start of
                        // the template or right after `/` so single-line declarations stay tidy.
                        if nodes.is_empty() || matches!(nodes.last(), Some(Node::Slash(_))) {
                            while self.pos < self.end {
                                let ch = self.source[self.pos..self.end].chars().next().unwrap();
                                if ch.is_whitespace() {
                                    self.pos += ch.len_utf8();
                                } else {
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    let dir =
                        parse_directive(self.source, dir_pos, close, self.custom, &self.vars)?;
                    self.pos = close + 2;
                    let in_if = matches!(ctx, ParseCtx::IfBranch { .. });
                    match dir {
                        Directive::If(cond) => {
                            if depth >= MAX_DEPTH {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "{% if %} blocks are nested too deeply.",
                                ));
                            }
                            let inside_set = match ctx {
                                ParseCtx::SetBlock => true,
                                ParseCtx::IfBranch { inside_set } => inside_set,
                                ParseCtx::TopLevel | ParseCtx::InlineSet => false,
                            };
                            self.spend(1, dir_pos)?;
                            let node = self.parse_if(cond, dir_pos, inside_set, depth + 1)?;
                            nodes.push(node);
                        }
                        Directive::Elif(cond) => {
                            if !in_if {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "Unexpected {% elif %} without a matching {% if %}.",
                                ));
                            }
                            return Ok((nodes, Stop::Elif(cond, dir_pos)));
                        }
                        Directive::Else => {
                            if !in_if {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "Unexpected {% else %} without a matching {% if %}.",
                                ));
                            }
                            return Ok((nodes, Stop::Else(dir_pos)));
                        }
                        Directive::Endif => {
                            if !in_if {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "Unexpected {% endif %} without a matching {% if %}.",
                                ));
                            }
                            return Ok((nodes, Stop::Endif));
                        }
                        Directive::Endset => match ctx {
                            ParseCtx::SetBlock => return Ok((nodes, Stop::Endset)),
                            ParseCtx::IfBranch { inside_set: true } => {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "Unexpected {% endset %} inside {% if %}; close {% if %} with {% endif %} first.",
                                ));
                            }
                            _ => {
                                return Err(err_at(
                                    self.source,
                                    dir_pos,
                                    "Unexpected {% endset %} without a matching {% set %}.",
                                ));
                            }
                        },
                    }
                }
                b'{' => {
                    let tok_pos = self.pos;
                    let (tok, next) =
                        parse_var_token(self.source, tok_pos, self.end, self.custom, &self.vars)?;
                    match tok {
                        VarToken::Tag(var) => {
                            // `{collection}` outside `< >` stays auto-optional.
                            let node = match &var {
                                Node::Var(id, _, _) if id == rules::COLLECTION => {
                                    self.spend(2, tok_pos)?;
                                    Node::Optional(vec![var])
                                }
                                _ => {
                                    self.spend(1, tok_pos)?;
                                    var
                                }
                            };
                            nodes.push(node);
                        }
                        VarToken::Declared(name, use_at) => {
                            let body = &self.vars[&name];
                            if depth + max_if_depth(body) > MAX_DEPTH {
                                return Err(err_at(
                                    self.source,
                                    use_at,
                                    "{% if %} blocks are nested too deeply.",
                                ));
                            }
                            let cost = count_nodes(body);
                            let mut expanded = body.clone();
                            self.spend(cost, use_at)?;
                            remap_offsets(&mut expanded, use_at);
                            nodes.extend(expanded);
                        }
                    }
                    self.pos = next;
                }
                _ => unreachable!(),
            }
        }
        Ok((nodes, Stop::End))
    }

    fn parse_if(
        &mut self,
        first_cond: Expr,
        if_pos: usize,
        inside_set: bool,
        depth: usize,
    ) -> std::result::Result<Node, ParseError> {
        let ctx = ParseCtx::IfBranch { inside_set };
        let mut branches = Vec::new();
        let mut cur_cond = first_cond;
        let mut else_branch = None;
        loop {
            let (body, stop) = self.parse_nodes(ctx, depth)?;
            if else_branch.is_some() {
                unreachable!();
            }
            branches.push((cur_cond, body));
            match stop {
                Stop::Elif(next_cond, _) => {
                    cur_cond = next_cond;
                }
                Stop::Else(_) => {
                    let (else_body, stop2) = self.parse_nodes(ctx, depth)?;
                    match stop2 {
                        Stop::Endif => {
                            else_branch = Some(else_body);
                            break;
                        }
                        Stop::Elif(_, p) => {
                            return Err(err_at(
                                self.source,
                                p,
                                "{% elif %} can't follow {% else %}.",
                            ));
                        }
                        Stop::Else(p) => {
                            return Err(err_at(
                                self.source,
                                p,
                                "Duplicate {% else %} in {% if %} block.",
                            ));
                        }
                        Stop::End => {
                            return Err(err_at(
                                self.source,
                                if_pos,
                                "Unclosed {% if %}: missing {% endif %}.",
                            ));
                        }
                        Stop::Endset => unreachable!(),
                    }
                }
                Stop::Endif => break,
                Stop::End => {
                    return Err(err_at(
                        self.source,
                        if_pos,
                        "Unclosed {% if %}: missing {% endif %}.",
                    ));
                }
                Stop::Endset => unreachable!(),
            }
        }
        Ok(Node::If {
            branches,
            else_branch,
        })
    }
}

/// Possible state of the path component currently being built along some
/// execution path. There are only 7 distinct states, so tracking the set of
/// reachable states across all `{% if %}` branches stays linear in template size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SegState {
    /// No content in this component yet (`after_slash`: preceded by `/`, vs start of template).
    Empty { after_slash: bool },
    /// Only omitted optional/conditional parts so far (a `/` here drops the empty folder).
    Omittable,
    /// Literal text `.` so far (`at`: byte offset of the dot; `trailing_space`: whether whitespace followed).
    Dot { at: usize, trailing_space: bool },
    /// Literal text `..` so far (`at`: byte offset of the first dot).
    DotDot(usize),
    /// Any other non-empty component content.
    Other,
}

fn push_state(states: &mut Vec<SegState>, state: SegState) {
    let same = |a: &SegState, b: &SegState| match (a, b) {
        (SegState::Empty { after_slash: x }, SegState::Empty { after_slash: y }) => x == y,
        (
            SegState::Dot {
                trailing_space: x, ..
            },
            SegState::Dot {
                trailing_space: y, ..
            },
        ) => x == y,
        (SegState::Omittable, SegState::Omittable)
        | (SegState::DotDot(_), SegState::DotDot(_))
        | (SegState::Other, SegState::Other) => true,
        _ => false,
    };
    if !states.iter().any(|s| same(s, &state)) {
        states.push(state);
    }
}

/// True when a branch contains no nodes or only whitespace-only literal text
/// (which leaves a segment omittable at runtime, identical to an empty branch).
fn is_blank_nodes(nodes: &[Node]) -> bool {
    nodes
        .iter()
        .all(|n| matches!(n, Node::Text(t, _) if t.trim().is_empty()))
}

/// Validate path components across all execution paths: no leading `/`, no
/// explicit adjacent `//` (including across a branch boundary), no trailing `/`,
/// and no component that can resolve to literal `.` or `..`.
fn validate_paths(
    nodes: &[Node],
    mut states: Vec<SegState>,
    source: &str,
    legacy_only: bool,
) -> std::result::Result<Vec<SegState>, ParseError> {
    for node in nodes {
        match node {
            Node::Slash(at) => {
                for s in &states {
                    match *s {
                        SegState::Empty { after_slash: false } => {
                            return Err(err_at(
                                source,
                                *at,
                                "Folder structure must be relative to the library folder; remove the leading /.",
                            ));
                        }
                        SegState::Empty { after_slash: true } => {
                            return Err(err_at(
                                source,
                                *at,
                                "Folder structure contains an empty segment (consecutive /).",
                            ));
                        }
                        SegState::Dot { at: dot_at, .. } => {
                            return Err(err_at(source, dot_at, "'.' isn't allowed as a folder."));
                        }
                        SegState::DotDot(dot_at) => {
                            return Err(err_at(source, dot_at, "'..' isn't allowed as a folder."));
                        }
                        SegState::Omittable | SegState::Other => {}
                    }
                }
                states.clear();
                states.push(SegState::Empty { after_slash: true });
            }
            Node::Text(t, at) => {
                let trimmed = t.trim();
                let mut next = Vec::new();
                if trimmed.is_empty() {
                    for s in states {
                        let out = match s {
                            SegState::Dot { at, .. } => SegState::Dot {
                                at,
                                trailing_space: true,
                            },
                            other => other,
                        };
                        push_state(&mut next, out);
                    }
                    states = next;
                    continue;
                }
                let lead_space = t.starts_with(char::is_whitespace);
                let trail_space = t.ends_with(char::is_whitespace);
                for s in states {
                    let out = match s {
                        SegState::Empty { .. } | SegState::Omittable => match trimmed {
                            "." => SegState::Dot {
                                at: *at,
                                trailing_space: trail_space,
                            },
                            ".." => SegState::DotDot(*at),
                            _ => SegState::Other,
                        },
                        SegState::Dot {
                            at: dot_at,
                            trailing_space,
                        } => {
                            if !trailing_space && !lead_space && trimmed == "." {
                                SegState::DotDot(dot_at)
                            } else {
                                SegState::Other
                            }
                        }
                        SegState::DotDot(_) | SegState::Other => SegState::Other,
                    };
                    push_state(&mut next, out);
                }
                states = next;
            }
            Node::Var(..) => {
                states.clear();
                states.push(SegState::Other);
            }
            Node::Optional(_) if legacy_only => {
                states.clear();
                states.push(SegState::Other);
            }
            Node::Optional(_) => {
                let mut next = Vec::new();
                for s in states {
                    // Omitted path: an empty component becomes omittable; existing text stays.
                    let omitted = match s {
                        SegState::Empty { .. } => SegState::Omittable,
                        other => other,
                    };
                    push_state(&mut next, omitted);
                    // Present path: produces non-empty content (or a missing-var placeholder).
                    push_state(&mut next, SegState::Other);
                }
                states = next;
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let mut merged = Vec::new();
                let mut run_branch = |body: &[Node]| -> std::result::Result<(), ParseError> {
                    if is_blank_nodes(body) {
                        for &s in &states {
                            let out = match s {
                                SegState::Empty { .. } => SegState::Omittable,
                                SegState::Dot { at, .. } if !body.is_empty() => SegState::Dot {
                                    at,
                                    trailing_space: true,
                                },
                                other => other,
                            };
                            push_state(&mut merged, out);
                        }
                    } else {
                        for out in validate_paths(body, states.clone(), source, false)? {
                            push_state(&mut merged, out);
                        }
                    }
                    Ok(())
                };
                for (_, body) in branches {
                    run_branch(body)?;
                }
                run_branch(else_branch.as_deref().unwrap_or(&[]))?;
                states = merged;
            }
        }
    }
    Ok(states)
}

fn validate_all(nodes: &[Node], source: &str, end: usize) -> std::result::Result<(), ParseError> {
    let exit = validate_paths(
        nodes,
        vec![SegState::Empty { after_slash: false }],
        source,
        !nodes_has_conditionals(nodes),
    )?;
    for s in exit {
        match s {
            SegState::Empty { after_slash: true } => {
                return Err(err_at(source, end, "Folder structure can't end with /."));
            }
            SegState::Dot { at, .. } => {
                return Err(err_at(source, at, "'.' isn't allowed as a folder."));
            }
            SegState::DotDot(at) => {
                return Err(err_at(source, at, "'..' isn't allowed as a folder."));
            }
            SegState::Empty { after_slash: false } | SegState::Omittable | SegState::Other => {}
        }
    }
    Ok(())
}

/// Built-in tag kinds that identify individual tracks (never albums or discs)
/// and therefore cannot appear in a folder segment before `/`.
const TRACK_ONLY_VARS: &[&str] = &[
    "title",
    "title_sort",
    "subtitle",
    "track_number",
    "isrc",
    "mb_recording_id",
    "mb_track_id",
    "lyrics",
    "rg_track_gain",
    "rg_track_peak",
    "r128_track_gain",
];

fn is_track_only(var: &str, custom: &[rules::CustomTag]) -> bool {
    TRACK_ONLY_VARS.contains(&var)
        || rules::custom_tag(var, custom).is_some_and(|c| c.scope == rules::CustomTagScope::Track)
}

fn nodes_can_slash(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Slash(_) => true,
        Node::If {
            branches,
            else_branch,
        } => {
            branches.iter().any(|(_, b)| nodes_can_slash(b))
                || else_branch.as_deref().is_some_and(nodes_can_slash)
        }
        Node::Text(_, _) | Node::Var(..) | Node::Optional(_) => false,
    })
}

/// Reject per-track variables in folder segments (before any reachable `/`),
/// which would scatter an album's tracks into separate 1-track folders and
/// leave its album cover behind.
fn validate_folder_vars(
    nodes: &[Node],
    slash_after: bool,
    source: &str,
    custom: &[rules::CustomTag],
) -> std::result::Result<(), ParseError> {
    for (i, node) in nodes.iter().enumerate() {
        let before_slash = slash_after || nodes_can_slash(&nodes[i + 1..]);
        match node {
            Node::Var(name, _, at) if before_slash && is_track_only(name, custom) => {
                return Err(err_at(
                    source,
                    *at,
                    format!(
                        "{{{name}}} is a per-track tag and can't be used in a folder name (before '/'); it would put each track in its own folder."
                    ),
                ));
            }
            Node::Optional(parts) if before_slash => {
                for part in parts {
                    if let Node::Var(name, _, at) = part
                        && is_track_only(name, custom)
                    {
                        return Err(err_at(
                            source,
                            *at,
                            format!(
                                "{{{name}}} is a per-track tag and can't be used in a folder name (before '/'); it would put each track in its own folder."
                            ),
                        ));
                    }
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                for (_, body) in branches {
                    validate_folder_vars(body, before_slash, source, custom)?;
                }
                if let Some(body) = else_branch {
                    validate_folder_vars(body, before_slash, source, custom)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn nodes_folder_can_vary(
    nodes: &[Node],
    slash_after: bool,
    album_custom: &HashSet<String>,
) -> bool {
    for (i, node) in nodes.iter().enumerate() {
        let before_slash = slash_after || nodes_can_slash(&nodes[i + 1..]);
        match node {
            Node::Var(name, _, _) if before_slash => {
                if !is_album_kind(kind_of(name), album_custom) {
                    return true;
                }
            }
            Node::Optional(parts) if before_slash => {
                if parts.iter().any(|p| {
                    matches!(p, Node::Var(name, _, _) if !is_album_kind(kind_of(name), album_custom))
                }) {
                    return true;
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let controls_folder = before_slash
                    || branches.iter().any(|(_, b)| nodes_can_slash(b))
                    || else_branch.as_deref().is_some_and(nodes_can_slash);
                if controls_folder {
                    let mut cond_vars = Vec::new();
                    for (cond, _) in branches {
                        expr_vars(cond, &mut cond_vars);
                    }
                    if cond_vars
                        .iter()
                        .any(|v| !is_album_kind(kind_of(v), album_custom))
                    {
                        return true;
                    }
                }
                if branches
                    .iter()
                    .any(|(_, b)| nodes_folder_can_vary(b, before_slash, album_custom))
                    || else_branch
                        .as_deref()
                        .is_some_and(|b| nodes_folder_can_vary(b, before_slash, album_custom))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Summary of the file-name tail (after the last `/`) of a node sequence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// Every execution path has a required variable after its last `/`.
    HasVar,
    /// Some execution path ends with a `/` and no required variable after it.
    Bad,
    /// No path failed, and at least one path had no `/` and no required variable.
    NeedsLeft,
}

fn check_tail(nodes: &[Node]) -> Tail {
    for node in nodes.iter().rev() {
        match node {
            Node::Var(..) => return Tail::HasVar,
            Node::Slash(_) => return Tail::Bad,
            Node::Text(_, _) | Node::Optional(_) => {}
            Node::If {
                branches,
                else_branch,
            } => {
                let mut all_have_var = true;
                let iter = branches
                    .iter()
                    .map(|(_, b)| b.as_slice())
                    .chain(std::iter::once(else_branch.as_deref().unwrap_or(&[])));
                for branch in iter {
                    match check_tail(branch) {
                        Tail::Bad => return Tail::Bad,
                        Tail::NeedsLeft => all_have_var = false,
                        Tail::HasVar => {}
                    }
                }
                if all_have_var {
                    return Tail::HasVar;
                }
            }
        }
    }
    Tail::NeedsLeft
}

fn push_unique(out: &mut Vec<String>, v: &str) {
    if !out.iter().any(|x| x == v) {
        out.push(v.to_string());
    }
}

/// Collect every variable referenced in `expr`, in order of first appearance.
fn expr_vars(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Var(v) | Expr::Eq(v, _) | Expr::Ne(v, _) | Expr::In(v, _) | Expr::NotIn(v, _) => {
            push_unique(out, v);
        }
        Expr::MultiDisc | Expr::Single => {}
        Expr::Not(e) => expr_vars(e, out),
        Expr::And(a, b) | Expr::Or(a, b) => {
            expr_vars(a, out);
            expr_vars(b, out);
        }
    }
}

fn expr_counts_discs(expr: &Expr) -> bool {
    match expr {
        Expr::MultiDisc | Expr::Single => true,
        Expr::Not(e) => expr_counts_discs(e),
        Expr::And(a, b) | Expr::Or(a, b) => expr_counts_discs(a) || expr_counts_discs(b),
        _ => false,
    }
}

/// Every variable referenced in `nodes` (including conditions and `< >`), in order.
fn collect_vars(nodes: &[Node], out: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) => {}
            Node::Var(v, _, _) => push_unique(out, v),
            Node::Optional(inner) => collect_vars(inner, out),
            Node::If {
                branches,
                else_branch,
            } => {
                for (cond, body) in branches {
                    expr_vars(cond, out);
                    collect_vars(body, out);
                }
                if let Some(body) = else_branch {
                    collect_vars(body, out);
                }
            }
        }
    }
}

fn collect_limits(nodes: &[Node], out: &mut Vec<(String, usize)>) {
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) => {}
            Node::Var(v, Some(max), _) => {
                if !out.iter().any(|(x, _)| x == v) {
                    out.push((v.clone(), *max));
                }
            }
            Node::Var(_, None, _) => {}
            Node::Optional(inner) => collect_limits(inner, out),
            Node::If {
                branches,
                else_branch,
            } => {
                for (_, body) in branches {
                    collect_limits(body, out);
                }
                if let Some(body) = else_branch {
                    collect_limits(body, out);
                }
            }
        }
    }
}

fn nodes_counts_discs(nodes: &[Node], in_optional: bool) -> bool {
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) => {}
            Node::Var(v, _, _) => {
                if in_optional && (v == "disc_number" || v == "track_number") {
                    return true;
                }
            }
            Node::Optional(inner) => {
                if nodes_counts_discs(inner, true) {
                    return true;
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                for (cond, body) in branches {
                    if expr_counts_discs(cond) || nodes_counts_discs(body, in_optional) {
                        return true;
                    }
                }
                if let Some(body) = else_branch
                    && nodes_counts_discs(body, in_optional)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Catalog kinds statically required on EVERY execution path through `nodes`.
fn collect_required_kinds(nodes: &[Node]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |k: &str| {
        if !out.iter().any(|x| x == k) {
            out.push(k.to_string());
        }
    };
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) | Node::Optional(_) => {}
            Node::Var(v, _, _) => push(kind_of(v)),
            Node::If {
                branches,
                else_branch,
            } => {
                let Some(else_body) = else_branch else {
                    continue;
                };
                let mut iter = branches
                    .iter()
                    .map(|(_, b)| collect_required_kinds(b))
                    .chain(std::iter::once(collect_required_kinds(else_body)));
                let Some(mut common) = iter.next() else {
                    continue;
                };
                for other in iter {
                    common.retain(|k| other.contains(k));
                }
                for k in common {
                    push(&k);
                }
            }
        }
    }
    out
}

fn nodes_has_conditionals(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| matches!(n, Node::If { .. }))
}

/// Collect variables actually inspected by `expr` for a single track (respecting short-circuiting).
fn eval_expr_vars(
    expr: &Expr,
    values: &HashMap<String, String>,
    separator: &str,
    out: &mut Vec<String>,
) -> bool {
    match expr {
        Expr::Not(e) => !eval_expr_vars(e, values, separator, out),
        Expr::And(a, b) => {
            eval_expr_vars(a, values, separator, out) && eval_expr_vars(b, values, separator, out)
        }
        Expr::Or(a, b) => {
            eval_expr_vars(a, values, separator, out) || eval_expr_vars(b, values, separator, out)
        }
        atom => {
            expr_vars(atom, out);
            eval_expr(atom, values, separator)
        }
    }
}

fn collect_shown_vars(
    nodes: &[Node],
    values: &HashMap<String, String>,
    separator: &str,
    out: &mut Vec<String>,
) {
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) => {}
            Node::Var(v, _, _) => push_unique(out, v),
            Node::Optional(parts) => {
                if optional(parts, values, separator).is_some() {
                    collect_vars(parts, out);
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let mut matched = false;
                for (cond, body) in branches {
                    if eval_expr_vars(cond, values, separator, out) {
                        collect_shown_vars(body, values, separator, out);
                        matched = true;
                        break;
                    }
                }
                if !matched && let Some(body) = else_branch {
                    collect_shown_vars(body, values, separator, out);
                }
            }
        }
    }
}

/// Values of `var` for condition matching: for multi-value tags (`holds_several`)
/// with a non-blank separator, every split value (keeping brackets whole); for
/// everything else, the single value as [`value`] sees it.
fn condition_values(values: &HashMap<String, String>, var: &str, separator: &str) -> Vec<String> {
    if split::holds_several(var) && !separator.trim().is_empty() {
        let Some(whole) = values.get(var).map(|v| v.trim()).filter(|v| !v.is_empty()) else {
            return Vec::new();
        };
        let parts = split::split_values(&values[var], separator);
        if parts.is_empty() {
            vec![whole.to_string()]
        } else {
            parts.into_iter().map(str::to_string).collect()
        }
    } else {
        value(values, var, separator).into_iter().collect()
    }
}

fn eval_expr(expr: &Expr, values: &HashMap<String, String>, separator: &str) -> bool {
    match expr {
        Expr::Var(v) => !condition_values(values, v, separator).is_empty(),
        Expr::MultiDisc => !one_disc(values),
        Expr::Single => one_disc(values) && one_track(values),
        Expr::Eq(v, want) => condition_values(values, v, separator).contains(want),
        Expr::Ne(v, want) => !condition_values(values, v, separator).contains(want),
        Expr::In(v, list) => condition_values(values, v, separator)
            .iter()
            .any(|val| list.contains(val)),
        Expr::NotIn(v, list) => !condition_values(values, v, separator)
            .iter()
            .any(|val| list.contains(val)),
        Expr::Not(e) => !eval_expr(e, values, separator),
        Expr::And(a, b) => eval_expr(a, values, separator) && eval_expr(b, values, separator),
        Expr::Or(a, b) => eval_expr(a, values, separator) || eval_expr(b, values, separator),
    }
}

fn is_album_kind(kind: &str, album_custom: &HashSet<String>) -> bool {
    rules::ALBUM_KINDS.contains(&kind) || album_custom.contains(kind)
}

/// Attribute a boolean disagreement in `expr` across `tracks` (each paired with
/// a `depth`-bit bitmask of every enclosing ancestor expression's outcome from
/// the root predicate down to `expr`) only to sub-expressions where EVERY
/// enclosing ancestor outcome and this sub-expression's own result varied
/// across the tracks reaching it, respecting `and`/`or` short-circuiting.
fn blame_expr(
    expr: &Expr,
    tracks: &[(&HashMap<String, String>, u128)],
    depth: u32,
    separator: &str,
    album_custom: &HashSet<String>,
    out: &mut Vec<String>,
) {
    let Some(&(first, _)) = tracks.first() else {
        return;
    };
    if tracks.len() < 2 {
        return;
    }
    if depth > 0 {
        let mask = if depth >= 128 {
            u128::MAX
        } else {
            (1u128 << depth) - 1
        };
        let mut all_ones = mask;
        let mut all_zeros = mask;
        for &(_, anc) in tracks {
            all_ones &= anc;
            all_zeros &= !anc;
        }
        if (all_ones | all_zeros) & mask != 0 {
            return;
        }
    }
    let results: Vec<bool> = tracks
        .iter()
        .map(|(t, _)| eval_expr(expr, t, separator))
        .collect();
    let first_res = results[0];
    if !results.iter().skip(1).any(|&r| r != first_res) {
        return;
    }
    let next_depth = depth.saturating_add(1);
    let children = || -> Vec<(&HashMap<String, String>, u128)> {
        tracks
            .iter()
            .zip(&results)
            .map(|(&(t, anc), &mine)| {
                let next_anc = if depth < 128 {
                    (anc << 1) | u128::from(mine)
                } else {
                    anc
                };
                (t, next_anc)
            })
            .collect()
    };
    match expr {
        Expr::Not(e) => {
            let next = children();
            blame_expr(e, &next, next_depth, separator, album_custom, out);
        }
        Expr::And(a, b) => {
            let next = children();
            blame_expr(a, &next, next_depth, separator, album_custom, out);
            let reaching_b: Vec<_> = next
                .iter()
                .copied()
                .filter(|(t, _)| eval_expr(a, t, separator))
                .collect();
            blame_expr(b, &reaching_b, next_depth, separator, album_custom, out);
        }
        Expr::Or(a, b) => {
            let next = children();
            blame_expr(a, &next, next_depth, separator, album_custom, out);
            let reaching_b: Vec<_> = next
                .iter()
                .copied()
                .filter(|(t, _)| !eval_expr(a, t, separator))
                .collect();
            blame_expr(b, &reaching_b, next_depth, separator, album_custom, out);
        }
        Expr::Var(v) | Expr::Eq(v, _) | Expr::Ne(v, _) | Expr::In(v, _) | Expr::NotIn(v, _) => {
            let k = kind_of(v);
            if is_album_kind(k, album_custom) {
                push_unique(out, k);
            }
        }
        Expr::MultiDisc => push_unique(out, "disc_total"),
        Expr::Single => {
            let first_disc = one_disc(first);
            if tracks
                .iter()
                .skip(1)
                .any(|(t, _)| one_disc(t) != first_disc)
            {
                push_unique(out, "disc_total");
            }
            // At least one track is single; only a one-disc non-single also inspected track_total.
            if tracks.iter().any(|(t, _)| one_disc(t) && !one_track(t)) {
                push_unique(out, "track_total");
            }
        }
    }
}

#[derive(Default)]
struct RenderedValues {
    sources: HashSet<Option<String>>,
    names: HashMap<Option<usize>, Option<String>>,
}

#[derive(Default)]
struct Agreement {
    kinds: Vec<String>,
    rendered: BTreeMap<String, RenderedValues>,
    first_one_disc: Option<bool>,
    first_one_track: Option<bool>,
}

fn check_rendered_var(
    v: &str,
    limit: Option<usize>,
    track: &HashMap<String, String>,
    separator: &str,
    album_custom: &HashSet<String>,
    rendered: bool,
    out: &mut Agreement,
) {
    let k = kind_of(v);
    if !is_album_kind(k, album_custom) || out.kinds.iter().any(|x| x == k) {
        return;
    }
    let source = value(track, v, separator);
    if !rendered && source.is_some() {
        return;
    }
    let seen = out.rendered.entry(v.to_string()).or_default();
    let name = source.as_deref().map(|s| shown(s, limit));
    if let Some(first) = seen.names.get(&limit) {
        if *first != name {
            out.kinds.push(k.to_string());
            return;
        }
    } else {
        seen.names.insert(limit, name);
    }
    seen.sources.insert(source);
}

fn check_node_disagreements(
    nodes: &[Node],
    tracks: &[&HashMap<String, String>],
    separator: &str,
    album_custom: &HashSet<String>,
    out: &mut Agreement,
) {
    if tracks.is_empty() {
        return;
    }
    for node in nodes {
        match node {
            Node::Text(_, _) | Node::Slash(_) => {}
            Node::Var(v, limit, _) => {
                for track in tracks {
                    check_rendered_var(v, *limit, track, separator, album_custom, true, out);
                }
            }
            Node::Optional(parts) => {
                if nodes_counts_discs(parts, true) {
                    let counts_tracks = !parts
                        .iter()
                        .any(|p| matches!(p, Node::Var(v, _, _) if v == "disc_number"));
                    for track in tracks {
                        let single_disc = one_disc(track);
                        if *out.first_one_disc.get_or_insert(single_disc) != single_disc {
                            push_unique(&mut out.kinds, "disc_total");
                        }
                        if counts_tracks && single_disc {
                            let single = one_track(track);
                            if out.first_one_track != Some(single)
                                && parts.iter().all(|p| match p {
                                    Node::Var(v, _, _) => value(track, v, separator).is_some(),
                                    _ => true,
                                })
                                && *out.first_one_track.get_or_insert(single) != single
                            {
                                push_unique(&mut out.kinds, "track_total");
                            }
                        }
                    }
                }
                let vars: Vec<(&str, Option<usize>)> = parts
                    .iter()
                    .filter_map(|part| match part {
                        Node::Var(v, limit, _) => Some((v.as_str(), *limit)),
                        _ => None,
                    })
                    .collect();
                if !vars
                    .iter()
                    .any(|(v, _)| is_album_kind(kind_of(v), album_custom))
                {
                    continue;
                }
                for track in tracks {
                    if vars.iter().any(|(v, _)| hidden_optional_number(v, track)) {
                        continue;
                    }
                    let rendered = optional(parts, track, separator).is_some();
                    for &(v, limit) in &vars {
                        check_rendered_var(v, limit, track, separator, album_custom, rendered, out);
                    }
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let mut remaining: Vec<&HashMap<String, String>> = tracks.to_vec();
                for (cond, body) in branches {
                    if remaining.is_empty() {
                        break;
                    }
                    let mut taken = Vec::new();
                    let mut next_remaining = Vec::new();
                    for t in remaining {
                        if eval_expr(cond, t, separator) {
                            taken.push(t);
                        } else {
                            next_remaining.push(t);
                        }
                    }
                    if !taken.is_empty() && !next_remaining.is_empty() {
                        let mut both = Vec::with_capacity(taken.len() + next_remaining.len());
                        both.extend(taken.iter().copied().map(|t| (t, 0u128)));
                        both.extend(next_remaining.iter().copied().map(|t| (t, 0u128)));
                        blame_expr(cond, &both, 0, separator, album_custom, &mut out.kinds);
                    }
                    check_node_disagreements(body, &taken, separator, album_custom, out);
                    remaining = next_remaining;
                }
                if let Some(body) = else_branch {
                    check_node_disagreements(body, &remaining, separator, album_custom, out);
                }
            }
        }
    }
}

struct RenderedSeg {
    text: String,
    /// True while only omitted optional/conditional parts have touched this segment.
    omittable: bool,
    /// True once any non-empty or non-omittable piece has been emitted into this segment.
    has_content: bool,
}

impl RenderedSeg {
    fn empty() -> Self {
        Self {
            text: String::new(),
            omittable: true,
            has_content: false,
        }
    }
}

fn eval_nodes(
    nodes: &[Node],
    values: &HashMap<String, String>,
    separator: &str,
    segs: &mut Vec<RenderedSeg>,
    missing: &mut Vec<String>,
) {
    for node in nodes {
        match node {
            Node::Slash(_) => {
                segs.push(RenderedSeg::empty());
            }
            Node::Text(t, _) => {
                let seg = segs.last_mut().expect("at least one segment");
                seg.text.push_str(t);
                // Whitespace-only text beside optional parts shouldn't force an
                // otherwise-omitted folder to stay as `_`.
                if !t.trim().is_empty() {
                    seg.omittable = false;
                    seg.has_content = true;
                }
            }
            Node::Var(v, limit, _) => {
                let seg = segs.last_mut().expect("at least one segment");
                seg.omittable = false;
                match value(values, v, separator) {
                    Some(val) => {
                        seg.text.push_str(&shown(&val, *limit));
                        seg.has_content = true;
                    }
                    None => {
                        push_unique(missing, v);
                    }
                }
            }
            Node::Optional(parts) => {
                if let Some(t) = optional(parts, values, separator) {
                    let seg = segs.last_mut().expect("at least one segment");
                    seg.text.push_str(&t);
                    seg.omittable = false;
                    seg.has_content = true;
                }
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let mut matched = false;
                for (cond, body) in branches {
                    if eval_expr(cond, values, separator) {
                        eval_nodes(body, values, separator, segs, missing);
                        matched = true;
                        break;
                    }
                }
                if !matched && let Some(body) = else_branch {
                    eval_nodes(body, values, separator, segs, missing);
                }
            }
        }
    }
}

impl Template {
    pub fn parse(source: &str) -> Result<Self> {
        Self::parse_with_custom(source, &[])
    }

    pub fn parse_with_custom(source: &str, custom: &[rules::CustomTag]) -> Result<Self> {
        Self::parse_with_pos_and_custom(source, custom).map_err(|e| Error::Invalid(e.message))
    }

    /// Parse a structure template, reporting 1-based line and column on error.
    pub fn parse_with_pos(source: &str) -> std::result::Result<Self, ParseError> {
        Self::parse_with_pos_and_custom(source, &[])
    }

    /// Parse a structure template already stored in the database, allowing
    /// legacy folder-segment layouts saved before stricter validation so
    /// upgrades don't break existing installations or silently reset devices.
    pub fn parse_stored_with_custom(source: &str, custom: &[rules::CustomTag]) -> Result<Self> {
        Self::parse_inner(source, custom, false).map_err(|e| Error::Invalid(e.message))
    }

    /// Parse a structure template with user-defined custom tags, reporting
    /// 1-based line and column on error.
    pub fn parse_with_pos_and_custom(
        source: &str,
        custom: &[rules::CustomTag],
    ) -> std::result::Result<Self, ParseError> {
        Self::parse_inner(source, custom, true)
    }

    fn parse_inner(
        source: &str,
        custom: &[rules::CustomTag],
        check_folder_vars: bool,
    ) -> std::result::Result<Self, ParseError> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return Err(err_at(source, 0, "The folder structure is empty."));
        }
        let start = source
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(source.len());
        let end = source
            .rfind(|c: char| !c.is_whitespace())
            .map_or(start, |i| {
                i + source[i..].chars().next().unwrap().len_utf8()
            });
        let mut parser = Parser {
            source,
            pos: start,
            end,
            custom,
            vars: HashMap::new(),
            node_budget: MAX_EXPANDED_NODES,
            check_folder_vars,
        };
        let (nodes, stop) = parser.parse_nodes(ParseCtx::TopLevel, 0)?;
        debug_assert!(matches!(stop, Stop::End));
        if nodes.is_empty() {
            let msg = if parser.vars.is_empty() {
                "The folder structure is empty."
            } else {
                "The folder structure has no path after {% set %}."
            };
            return Err(err_at(source, start, msg));
        }
        validate_all(&nodes, source, end)?;
        if check_folder_vars {
            validate_folder_vars(&nodes, false, source, custom)?;
        }
        if check_tail(&nodes) != Tail::HasVar {
            return Err(err_at(
                source,
                end,
                "The file name (after the last /) needs at least one variable outside < > on every branch.",
            ));
        }
        let album_custom = custom
            .iter()
            .filter(|c| c.scope == rules::CustomTagScope::Album)
            .map(|c| c.id.clone())
            .collect();
        Ok(Self {
            nodes,
            separator: String::new(),
            album_custom,
        })
    }

    /// Whether any folder segment (before a reachable `/`) or any `{% if %}`
    /// condition controlling a folder segment references a non-album variable
    /// (such as `artist`, `composer`, `disc_number`, or `track_number`). When
    /// false, an album whose album-wide tags agree can never split across folders.
    pub fn folders_can_vary_within_album(&self) -> bool {
        nodes_folder_can_vary(&self.nodes, false, &self.album_custom)
    }

    /// With names made from the first of the values `separator` joins, in
    /// tags that hold several (Library setup's separator).
    pub fn with_separator(mut self, separator: &str) -> Self {
        self.separator = separator.to_string();
        self
    }

    /// Variables used anywhere (rendered values, `< >`, and `{% if %}` conditions),
    /// in order of first appearance.
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_vars(&self.nodes, &mut out);
        out
    }

    /// Catalog kinds referenced anywhere in the template (variables and conditions).
    pub fn used_kinds(&self) -> Vec<String> {
        let mut out = Vec::new();
        for v in self.variables() {
            push_unique(&mut out, kind_of(&v));
        }
        out
    }

    /// Album-wide catalog kinds (and `disc_total`/`track_total`) that disagree
    /// across `tracks` in a way that affects where this template places them.
    pub fn disagreeing(&self, tracks: &[&HashMap<String, String>]) -> Vec<String> {
        if tracks.len() < 2 {
            return Vec::new();
        }
        let mut out = Agreement::default();
        check_node_disagreements(
            &self.nodes,
            tracks,
            &self.separator,
            &self.album_custom,
            &mut out,
        );
        for (v, seen) in out.rendered {
            if v == "album" && seen.sources.len() > 1 {
                let mut titles = seen
                    .sources
                    .iter()
                    .map(|s| s.as_deref().unwrap_or_default().to_lowercase());
                if let Some(first) = titles.next()
                    && titles.any(|title| title != first)
                {
                    push_unique(&mut out.kinds, "album");
                    continue;
                }
            }
            if seen.names.len() > 1
                && !seen.sources.iter().any(|source| {
                    seen.names
                        .iter()
                        .all(|(&limit, name)| source.as_deref().map(|s| shown(s, limit)) == *name)
                })
            {
                push_unique(&mut out.kinds, kind_of(&v));
            }
        }
        out.kinds
    }

    /// Variables whose values affect a file's path with these values:
    /// condition variables evaluated, those outside optional parts in taken
    /// branches, and those in optional parts that aren't left out.
    pub fn shown_variables(&self, values: &HashMap<String, String>) -> Vec<String> {
        let mut out = Vec::new();
        collect_shown_vars(&self.nodes, values, &self.separator, &mut out);
        out
    }

    /// Whether the template contains any `{% if %}` conditional blocks.
    pub fn has_conditionals(&self) -> bool {
        nodes_has_conditionals(&self.nodes)
    }

    /// Catalog kinds missing for a track on the branch it takes (empty when
    /// every variable on that branch has a value).
    pub fn missing_kinds(&self, values: &HashMap<String, String>) -> Vec<String> {
        let mut missing = Vec::new();
        let mut segs = vec![RenderedSeg::empty()];
        eval_nodes(
            &self.nodes,
            values,
            &self.separator,
            &mut segs,
            &mut missing,
        );
        let mut kinds = Vec::new();
        for v in missing {
            push_unique(&mut kinds, kind_of(&v));
        }
        kinds
    }

    /// Variables with a length limit, and the limit (the first, if a
    /// variable appears more than once).
    pub fn limits(&self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        collect_limits(&self.nodes, &mut out);
        out
    }

    /// Catalog kinds a file needs values for on every branch of this template:
    /// those outside optional parts and present on all branches of `{% if %}`.
    pub fn required_kinds(&self) -> Vec<String> {
        collect_required_kinds(&self.nodes)
    }

    /// Whether the template depends on the album having one disc or one track
    /// (see [`one_disc`]): a `< >` holds `disc_number`/`track_number`, or a
    /// condition uses `multi_disc` or `single`.
    pub fn counts_discs(&self) -> bool {
        nodes_counts_discs(&self.nodes, false)
    }

    /// Catalog kinds whose values this template reads: every variable's (values
    /// and conditions), and the disc and track numbers and totals when the
    /// template depends on the album having one disc or one track.
    pub fn value_kinds(&self) -> Vec<String> {
        let mut out = self.used_kinds();
        if self.counts_discs() {
            for id in ["disc_number", "disc_total", "track_number", "track_total"] {
                push_unique(&mut out, id);
            }
        }
        out
    }

    /// The relative path for a file with these tag values, keeping `extension`.
    /// Fails with the variables that have no value.
    pub fn render(
        &self,
        values: &HashMap<String, String>,
        extension: &str,
    ) -> std::result::Result<PathBuf, Vec<String>> {
        let (path, missing) = self.render_partial(values, extension);
        if missing.is_empty() {
            Ok(path)
        } else {
            Err(missing)
        }
    }

    /// The relative path even when variables have no value: those are left
    /// empty, and a name left empty is `_`. Also gives the variables that
    /// had no value, optional parts' aside.
    pub fn render_partial(
        &self,
        values: &HashMap<String, String>,
        extension: &str,
    ) -> (PathBuf, Vec<String>) {
        let mut missing = Vec::new();
        let mut segs = vec![RenderedSeg::empty()];
        eval_nodes(
            &self.nodes,
            values,
            &self.separator,
            &mut segs,
            &mut missing,
        );
        let mut path = PathBuf::new();
        let last = segs.len() - 1;
        for (i, seg) in segs.into_iter().enumerate() {
            if i != last && seg.omittable && !seg.has_content {
                continue;
            }
            let mut name = finish(&seg.text);
            // A scan skips files whose name starts with a dot, and
            // `.coversync` folders are coversync's own.
            let taken = match i == last {
                true => name.starts_with('.'),
                false => name.to_ascii_lowercase().starts_with(".coversync"),
            };
            if taken || reserved(&name) {
                name = finish(&format!("_{name}"));
            }
            if name.is_empty() {
                name = "_".into();
            }
            if i == last && !extension.is_empty() {
                name = format!("{name}.{}", extension.to_lowercase());
            }
            path.push(name);
        }
        (path, missing)
    }
}

/// The catalog kind a variable's value comes from.
fn kind_of(var: &str) -> &str {
    if var == YEAR { "date" } else { var }
}

/// A value as a name holds it, cut to `limit` characters.
fn shown(value: &str, limit: Option<usize>) -> String {
    let value = clean(value);
    match limit {
        Some(max) => shorten(&value, max),
        None => value,
    }
}

fn hidden_optional_number(v: &str, values: &HashMap<String, String>) -> bool {
    match v {
        "disc_number" => one_disc(values),
        "track_number" => one_disc(values) && one_track(values),
        _ => false,
    }
}

/// An optional part's text, or None when it's left out.
fn optional(parts: &[Node], values: &HashMap<String, String>, separator: &str) -> Option<String> {
    let mut text = String::new();
    for part in parts {
        match part {
            Node::Text(t, _) => text.push_str(t),
            Node::Var(v, limit, _) => {
                if hidden_optional_number(v, values) {
                    return None;
                }
                text.push_str(&shown(&value(values, v, separator)?, *limit));
            }
            Node::Optional(_) | Node::Slash(_) | Node::If { .. } => {
                unreachable!("legacy optional parts hold only text and variables")
            }
        }
    }
    Some(text)
}

/// The album's disc or track total (`what` is "disc" or "track"): its
/// `_total` value, or what follows the `/` in a `2/3` style number. Only
/// the leading digits count, as tags written by hand can have more after.
fn total(values: &HashMap<String, String>, what: &str) -> Option<u32> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    let number = |v: &str| {
        let v = v.trim();
        v[..v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len())]
            .parse::<u32>()
            .ok()
    };
    get(&format!("{what}_total"))
        .and_then(number)
        .or_else(|| number(get(&format!("{what}_number"))?.split_once('/')?.1))
}

/// Whether a track's album has one disc, as optional parts decide it: a
/// disc total of 1, or no disc number or total at all. A disc number
/// without a total, or a total that isn't 1 or can't be read, could be one
/// of several, so it doesn't count.
pub fn one_disc(values: &HashMap<String, String>) -> bool {
    let empty = |k: &str| values.get(k).is_none_or(|v| v.trim().is_empty());
    match total(values, "disc") {
        Some(n) => n == 1,
        None => empty("disc_number") && empty("disc_total"),
    }
}

/// Whether a track's album has a track total of 1 (from `track_total` or `1/1`).
fn one_track(values: &HashMap<String, String>) -> bool {
    total(values, "track") == Some(1)
}

/// A variable's value as names use it: a tag that holds several gives its
/// first (see [`Template::with_separator`]).
pub(crate) fn value(
    values: &HashMap<String, String>,
    var: &str,
    separator: &str,
) -> Option<String> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    match var {
        YEAR => year(get("date")?).map(str::to_string),
        "track_number" => {
            let v = get(var)?;
            let n = v.split('/').next().unwrap_or(v).trim();
            Some(match n.parse::<u32>() {
                Ok(n) => format!("{n:02}"),
                Err(_) => n.to_string(),
            })
        }
        "disc_number" => {
            let v = get(var)?;
            Some(v.split('/').next().unwrap_or(v).trim().to_string())
        }
        _ if split::holds_several(var) && !separator.trim().is_empty() => {
            let whole = get(var)?;
            let first = split::first_value(&values[var], separator);
            // Nothing but separators: the value as it is.
            Some(first.unwrap_or(whole).to_string())
        }
        _ => get(var).map(str::to_string),
    }
}

/// Make a tag value safe inside one path component, also on SMB/Windows clients.
fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '/' | '\\' => '-',
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

/// At most `max` characters of `value`. A cut mid-word moves back to the
/// last space if that keeps two thirds of the limit (titles in scripts
/// without spaces are cut where the limit falls), and trailing spaces and
/// separators go.
fn shorten(value: &str, max: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max {
        return value.to_string();
    }
    let mut cut = max;
    if chars[max].is_alphanumeric()
        && chars[max - 1].is_alphanumeric()
        && let Some(space) = chars[..max].iter().rposition(|c| c.is_whitespace())
        && space >= max * 2 / 3
    {
        cut = space;
    }
    let kept: String = chars[..cut].iter().collect();
    let tidy = kept.trim_end_matches(|c: char| c.is_whitespace() || "-_,.;&+~([{".contains(c));
    if tidy.is_empty() {
        kept
    } else {
        tidy.to_string()
    }
}

/// Trim, drop trailing dots (Windows), and cap the length of one component.
/// Dots and spaces go together, so no name is left as `.` or `..`.
fn finish(component: &str) -> String {
    let trailing = |c: char| c == '.' || c.is_whitespace();
    let s = component.trim().trim_end_matches(trailing);
    cut(s, MAX_NAME).trim_end_matches(trailing).to_string()
}

/// The most bytes of UTF-8 a folder name, or a file's name before its
/// extension, gets: leaving room for the extension within what Linux (255
/// bytes), FAT32 and exFAT (255 UTF-16 units) allow.
pub const MAX_NAME: usize = 180;

/// At most `max` bytes of `s`, never splitting a character. Nor does it
/// part a character from the common marks that combine with it (accents,
/// dakuten, variation selectors, emoji joined by ZWJ; see
/// [`joins_previous`]), though it doesn't know every script's.
pub fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    loop {
        let next = s[end..].chars().next();
        let last = s[..end].chars().next_back();
        // A mark after the cut belongs to the character before it; a
        // joiner before the cut joins that character to the next.
        if next.is_some_and(joins_previous) || last == Some('\u{200d}') {
            end -= last.map_or(0, char::len_utf8);
        } else {
            return &s[..end];
        }
        if end == 0 {
            return "";
        }
    }
}

/// Characters drawn together with the one before them.
fn joins_previous(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036f}' // combining diacritical marks
        | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}'
        | '\u{200c}'..='\u{200d}' // zero-width (non-)joiner
        | '\u{20d0}'..='\u{20ff}'
        | '\u{3099}'..='\u{309a}' // kana voicing marks
        | '\u{fe00}'..='\u{fe0f}' // variation selectors
        | '\u{fe20}'..='\u{fe2f}'
        | '\u{1f3fb}'..='\u{1f3ff}' // skin tones
        | '\u{e0020}'..='\u{e007f}' // emoji tag sequences
        | '\u{e0100}'..='\u{e01ef}')
}

/// Characters a name can't hold on Windows, SMB shares, or FAT32 and
/// exFAT cards, besides `/` and control characters. Values have them
/// replaced (see [`clean`]); a template's own text can't have them.
pub(crate) const NOT_IN_NAMES: &[char] = &['"', '*', ':', '<', '>', '?', '\\', '|'];

/// A file name's stem and its extension, dot included ("" for none).
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot)
            if name.len() - dot <= 17 && name.len() - dot > 1 && !name[dot..].contains(' ') =>
        {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

/// Whether Windows keeps `stem` (up to its first dot) for a device, as
/// CON, NUL, COM1 and the like, which FAT cards and SMB shares can't hold
/// either. Such a name gets a `_` in front.
pub(crate) fn reserved(stem: &str) -> bool {
    // The device names Library setup's cover file name check has.
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³])\s*(?:\.|$)")
            .unwrap()
    });
    DEVICE.is_match(stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn renders_default_with_padding_and_extension() {
        let t = Template::parse(DEFAULT).unwrap();
        let v = vals(&[
            ("album_artist", "4ikai"),
            ("album", "Thaw"),
            ("track_number", "1/2"),
            ("title", "Thaw"),
        ]);
        assert_eq!(
            t.render(&v, "FLAC").unwrap(),
            PathBuf::from("4ikai/Thaw/01 - Thaw.flac")
        );
    }

    #[test]
    fn names_take_the_first_of_several_values() {
        let structure = "{album_artist}/{collection}/{album}/<{genre} - >{title}";
        let t = Template::parse(structure).unwrap().with_separator("; ");
        let v = vals(&[
            ("album_artist", "Minase Inori; Hanazawa Kana"),
            // One name, and tags that don't hold several, stay whole.
            ("collection", "Steins; Gate"),
            ("album", "Steins; Gate OST"),
            ("genre", "; Anime; Pop"),
            ("title", "A; B"),
        ]);
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("Minase Inori/Steins; Gate/Steins; Gate OST/Anime - A; B.flac")
        );
        let with = |artist: &str| {
            let mut v = v.clone();
            v.insert("album_artist".into(), artist.into());
            t.render(&v, "flac")
        };
        // The separator as typed: "; " doesn't split "A;B".
        assert_eq!(
            with("A;B").unwrap(),
            PathBuf::from("A;B/Steins; Gate/Steins; Gate OST/Anime - A; B.flac")
        );
        // Nothing but separators stays as it is.
        assert_eq!(
            with(" ; ; ").unwrap(),
            PathBuf::from("; ;/Steins; Gate/Steins; Gate OST/Anime - A; B.flac")
        );
        // Without a separator, nothing is split.
        assert_eq!(
            Template::parse(structure)
                .unwrap()
                .render(&v, "flac")
                .unwrap(),
            PathBuf::from(
                "Minase Inori; Hanazawa Kana/Steins; Gate/Steins; Gate OST/; Anime; Pop - A; B.flac"
            )
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_first_value_keeps_its_brackets_whole() {
        // A group credited with its members, split at "," inside the
        // brackets (live 2026-11-24): the folder was "Jouhoushori-bu (Ookubo Rumi".
        let t = Template::parse("{album_artist}/{title}")
            .unwrap()
            .with_separator("; ");
        let name = |artist: &str| {
            let v = vals(&[("album_artist", artist), ("title", "Seeno!")]);
            t.render(&v, "flac").unwrap()
        };
        assert_eq!(
            name("Jouhoushori-bu (Ookubo Rumi; Tsuda Minami; Taneda Risa)"),
            PathBuf::from("Jouhoushori-bu (Ookubo Rumi; Tsuda Minami; Taneda Risa)/Seeno!.flac")
        );
        // The value after the group is still left out, whatever the brackets.
        assert_eq!(
            name("情報処理部（大久保瑠美; 津田美波）; Mayumi Morinaga"),
            PathBuf::from("情報処理部（大久保瑠美; 津田美波）/Seeno!.flac")
        );
        assert_eq!(
            name("Unit [A; B] feat. C; D"),
            PathBuf::from("Unit [A; B] feat. C/Seeno!.flac")
        );
        // A bracket never closed: up to the first separator, as before.
        assert_eq!(
            name("Ado (live; Eve"),
            PathBuf::from("Ado (live/Seeno!.flac")
        );
    }

    #[test]
    fn optional_parts_leave_out_an_only_disc_and_a_single_track_number() {
        let t = Template::parse(DEFAULT).unwrap();
        let path = |pairs: &[(&'static str, &str)]| {
            let mut v = vals(&[("album_artist", "A"), ("album", "B"), ("title", "T")]);
            v.extend(vals(pairs));
            t.render(&v, "flac").unwrap()
        };
        for (pairs, want) in [
            // More than one disc: the disc number is there.
            (
                &[("disc_number", "2/2"), ("track_number", "5/12")][..],
                "2-05 - T",
            ),
            (
                &[
                    ("disc_number", "2"),
                    ("disc_total", "3"),
                    ("track_number", "5"),
                ],
                "2-05 - T",
            ),
            // One disc, by its total or for want of any disc number.
            (
                &[("disc_number", "1/1"), ("track_number", "5/12")],
                "05 - T",
            ),
            (
                &[
                    ("disc_number", "1"),
                    ("disc_total", "1"),
                    ("track_number", "5"),
                ],
                "05 - T",
            ),
            (&[("track_number", "5")], "05 - T"),
            // A single: no track number either.
            (&[("disc_number", "1/1"), ("track_number", "1/1")], "T"),
            // Totals as tagging tools sometimes leave them.
            (
                &[
                    ("disc_number", "1"),
                    ("disc_total", "1--tag=totaldiscs="),
                    ("track_number", "1"),
                    ("track_total", " 01 "),
                ],
                "T",
            ),
            (&[("track_number", "1"), ("track_total", "1")], "T"),
            // A disc of one track on a two-disc album keeps both.
            (
                &[("disc_number", "2/2"), ("track_number", "1/1")],
                "2-01 - T",
            ),
            // A disc number without a total could be one of several, as
            // could a total of 0 or one that can't be read.
            (&[("disc_number", "1"), ("track_number", "5")], "1-05 - T"),
            (
                &[
                    ("disc_number", "2"),
                    ("disc_total", "0"),
                    ("track_number", "1"),
                    ("track_total", "1"),
                ],
                "2-01 - T",
            ),
            (&[("disc_total", "?"), ("track_number", "1/1")], "01 - T"),
            (&[("disc_number", "1"), ("track_number", "1/1")], "1-01 - T"),
            // No track number: left out, not missing.
            (&[("disc_number", "1/1")], "T"),
        ] {
            assert_eq!(
                path(pairs),
                PathBuf::from(format!("A/B/{want}.flac")),
                "{pairs:?}"
            );
        }
        // Variables only in optional parts aren't required; the totals
        // they depend on are read.
        assert_eq!(t.required_kinds(), ["album_artist", "album", "title"]);
        assert_eq!(
            t.value_kinds(),
            [
                "album_artist",
                "album",
                "disc_number",
                "track_number",
                "title",
                "disc_total",
                "track_total",
            ]
        );
        assert_eq!(
            t.variables(),
            [
                "album_artist",
                "album",
                "disc_number",
                "track_number",
                "title"
            ]
        );
    }

    #[test]
    fn optional_parts_go_without_their_values_and_take_their_folder() {
        let t = Template::parse("{album}< ({year:4})>/<Disc {disc_number}>/{title}").unwrap();
        assert_eq!(t.required_kinds(), ["album", "title"]);
        assert_eq!(t.limits(), [("year".to_string(), 4)]);
        let v = vals(&[
            ("album", "B"),
            ("date", "2003-01-02"),
            ("disc_number", "2/2"),
            ("title", "T"),
        ]);
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("B (2003)/Disc 2/T.flac")
        );
        assert_eq!(
            t.shown_variables(&v),
            ["album", "year", "disc_number", "title"]
        );
        // No date, one disc: the year goes, and so does the disc's folder.
        let v = vals(&[("album", "B"), ("title", "T")]);
        assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from("B/T.flac"));
        assert_eq!(t.shown_variables(&v), ["album", "title"]);
        // A folder with more than optional parts stays, as `_` if empty.
        let t = Template::parse("{album}/{genre}<{disc_number}>/{title}").unwrap();
        let (path, missing) = t.render_partial(&v, "flac");
        assert_eq!(
            (path, missing),
            (PathBuf::from("B/_/T.flac"), vec!["genre".to_string()])
        );
        // A folder of text alone, or an optional part that's there but
        // makes no name, is `_` as before.
        let v = vals(&[("album", "B"), ("genre", "..."), ("title", "T")]);
        for structure in ["{album}/.../{title}", "{album}/<{genre}>/{title}"] {
            let t = Template::parse(structure).unwrap();
            assert_eq!(
                t.render(&v, "flac").unwrap(),
                PathBuf::from("B/_/T.flac"),
                "{structure}"
            );
        }
        // Structures without < > render as they did.
        let t = Template::parse("{album}/{disc_number}-{track_number} - {title}").unwrap();
        let v = vals(&[
            ("album", "B"),
            ("disc_number", "1/1"),
            ("track_number", "1/1"),
            ("title", "T"),
        ]);
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("B/1-01 - T.flac")
        );
    }

    #[test]
    fn year_comes_from_date_and_counts_as_date() {
        let t = Template::parse("{album_artist}/{year} - {album}/{title}").unwrap();
        assert_eq!(
            t.required_kinds(),
            ["album_artist", "date", "album", "title"]
        );
        let v = vals(&[
            ("album_artist", "A"),
            ("date", "2003-04-01"),
            ("album", "B"),
            ("title", "C"),
        ]);
        assert_eq!(
            t.render(&v, "mp3").unwrap(),
            PathBuf::from("A/2003 - B/C.mp3")
        );
        // The year's four digits in a row, wherever they are.
        assert_eq!(year("05/2003"), Some("2003"));
        assert_eq!(year("20030401"), Some("2003"));
        assert_eq!(year("03.05.99"), None);
    }

    #[test]
    fn windows_device_names_are_reserved() {
        for name in ["CON", "con.txt", "Nul ", "COM1", "lpt¹.x", "CONIN$"] {
            assert!(reserved(name), "{name}");
        }
        for name in ["COM10", "CONSOLE", "con2", "Cover"] {
            assert!(!reserved(name), "{name}");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn hidden_files_and_coversyncs_own_folders_get_an_underscore() {
        let t = Template::parse("{album}/{title}").unwrap();
        for (album, title, path) in [
            ("A", "...Ready?", "A/_...Ready_.flac"),
            (".CoverSync-Uploads", "T", "_.CoverSync-Uploads/T.flac"),
            (".38 Special", "T", ".38 Special/T.flac"),
        ] {
            let v = vals(&[("album", album), ("title", title)]);
            assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from(path));
        }
    }

    #[test]
    fn values_cannot_add_folders_or_reserved_characters() {
        let t = Template::parse("{artist}/{title}").unwrap();
        let v = vals(&[("artist", "AC/DC"), ("title", "What? Why: \"Now\"..")]);
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("AC-DC/What_ Why_ _Now_.flac")
        );
    }

    #[test]
    fn a_name_is_never_dots_alone() {
        // With the value missing, or there, the folder isn't `..`.
        let t = Template::parse(".. .{composer}/{title}").unwrap();
        let (path, missing) = t.render_partial(&vals(&[("title", "T")]), "flac");
        assert_eq!(
            (path, missing),
            (PathBuf::from("_/T.flac"), vec!["composer".to_string()])
        );
        let t = Template::parse("{album}/{title}").unwrap();
        let v = vals(&[("album", ".. ."), ("title", "T")]);
        assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from("_/T.flac"));
    }

    #[test]
    fn limits_cut_values_at_word_breaks() {
        assert_eq!(
            shorten("MADE IN ABYSS ORIGINAL SOUNDTRACK", 20),
            "MADE IN ABYSS"
        );
        assert_eq!(shorten("Thaw", 20), "Thaw");
        // No space close enough: cut where the limit falls.
        assert_eq!(
            shorten("Supercalifragilistic Expialidocious", 10),
            "Supercalif"
        );
        assert_eq!(shorten("ラブライブ! Solo Live! III", 5), "ラブライブ");
        // Separators and spaces left dangling at the end go.
        assert_eq!(shorten("Kevin Penkin - Made in Abyss", 15), "Kevin Penkin");
        assert_eq!(shorten("Who (Live)", 5), "Who");

        let t =
            Template::parse("{album_artist:12}/{year} - {album:20}/{track_number} - {title : 8}")
                .unwrap();
        assert_eq!(
            t.required_kinds(),
            ["album_artist", "date", "album", "track_number", "title"]
        );
        assert_eq!(
            t.limits(),
            [
                ("album_artist".to_string(), 12),
                ("album".to_string(), 20),
                ("title".to_string(), 8)
            ]
        );
        let v = vals(&[
            ("album_artist", "Kevin Penkin feat. Raj Ramayya"),
            ("date", "2017"),
            ("album", "MADE IN ABYSS ORIGINAL SOUNDTRACK"),
            ("track_number", "3"),
            ("title", "Hanezeve Caradhina"),
        ]);
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("Kevin Penkin/2017 - MADE IN ABYSS/03 - Hanezeve.flac")
        );
    }

    #[test]
    fn names_windows_keeps_for_itself_get_a_mark() {
        let t = Template::parse("{album}/{title}").unwrap();
        for (album, title, path) in [
            ("CON", "nul", "_CON/_nul.flac"),
            ("Aux. Live", "LPT¹", "_Aux. Live/_LPT¹.flac"),
            ("COM10", "Console", "COM10/Console.flac"),
        ] {
            let v = vals(&[("album", album), ("title", title)]);
            assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from(path));
        }
        // Also when the length cut leaves one behind.
        let padded = format!("CON{}X", " ".repeat(178));
        let v = vals(&[("album", padded.as_str()), ("title", "T")]);
        assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from("_CON/T.flac"));
    }

    #[test]
    fn cuts_keep_characters_whole() {
        // Never inside a character, between a letter and its accent, or
        // inside an emoji.
        assert_eq!(cut(&"曲".repeat(100), MAX_NAME), "曲".repeat(60));
        let accent = format!("{}e\u{301}x", "a".repeat(179));
        assert_eq!(cut(&accent, MAX_NAME), "a".repeat(179));
        let family = format!("{}👨\u{200d}👩", "b".repeat(170));
        assert_eq!(cut(&family, MAX_NAME), "b".repeat(170));
    }

    #[test]
    fn reports_missing_variables() {
        let t = Template::parse("{album_artist}/{album}/{track_number} - {title}").unwrap();
        let v = vals(&[("album_artist", "A"), ("album", " "), ("title", "T")]);
        assert_eq!(t.render(&v, "flac").unwrap_err(), ["album", "track_number"]);
    }

    #[test]
    fn rejects_bad_templates() {
        for bad in [
            "",
            "/{album}/{title}",
            "{album}//{title}",
            "{album}/..",
            "{nope}/{title}",
            "{album/{title}",
            "{album}}/{title}",
            "{album}/fixed",
            "{album:0}/{title}",
            "{album:x}/{title}",
            "{album:-3}/{title}",
            "{album:999}/{title}",
            "{album:}/{title}",
            "{album_artist}: {album}/{title}",
            "{album}/{track_number} | {title}",
            "{album}/a\\b {title}",
            "<{album}/{title}",
            "{album}>/{title}",
            "{album}/<{track_number} - {title}",
            "{album}/<<{disc_number}>>{title}",
            "{album}/<{disc_number}<{track_number}>>{title}",
            "{album}/<Disc >{title}",
            "{album}/<>{title}",
            "{album}/<{track_number} - ><{title}>",
            "{album}/<{disc_number}-{track_number> {title}",
        ] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }
        for good in SUGGESTIONS {
            assert!(Template::parse(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn an_album_in_no_collection_has_no_folder_for_it() {
        let t = Template::parse("{collection}/{album}/{collection} {title}").unwrap();
        assert!(t.required_kinds().iter().all(|k| *k != "collection"));
        let mut v = vals(&[("album", "B"), ("title", "T")]);
        assert_eq!(t.render(&v, "flac").unwrap(), PathBuf::from("B/T.flac"));
        v.insert("collection".into(), "Saga".into());
        assert_eq!(
            t.render(&v, "flac").unwrap(),
            PathBuf::from("Saga/B/Saga T.flac")
        );
    }

    // Multi-line Jinja-style conditionals: equality, elif, else, multi-folder
    // branches, multi_disc/single flags, and inline spacing.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn jinja_conditionals_route_across_folders_and_preserve_inline_spacing() {
        let src = r#"
{% if collection == "Soundtracks" %}
  {collection}/{album}
{% elif collection %}
  {collection}/{album_artist}/{album}
{% else %}
  {album_artist}/{album}
{% endif %}
/{% if multi_disc %}{disc_number}-{% endif %}{% if not single %}{track_number} - {% endif %}{title}
"#;
        let t = Template::parse(src).unwrap();
        // Required on EVERY branch: album and title (not album_artist, not collection).
        assert_eq!(t.required_kinds(), ["album", "title"]);
        assert!(t.counts_discs());
        assert!(t.used_kinds().iter().any(|k| k == "collection"));
        assert!(t.used_kinds().iter().any(|k| k == "album_artist"));

        // Branch 1: Soundtracks, multi-disc -> doesn't even need album_artist.
        let ost = vals(&[
            ("collection", "Soundtracks"),
            ("album", "Nier"),
            ("disc_number", "2/2"),
            ("track_number", "3/12"),
            ("title", "City Ruins"),
        ]);
        assert_eq!(
            t.render(&ost, "flac").unwrap(),
            PathBuf::from("Soundtracks/Nier/2-03 - City Ruins.flac")
        );
        assert_eq!(
            t.shown_variables(&ost),
            [
                "collection",
                "album",
                "disc_number",
                "track_number",
                "title"
            ]
        );

        // Exact match: wrong case falls into `elif collection`.
        let lower = vals(&[
            ("collection", "soundtracks"),
            ("album_artist", "Keiichi Okabe"),
            ("album", "Nier"),
            ("disc_number", "1/1"),
            ("track_number", "1/1"),
            ("title", "City Ruins"),
        ]);
        assert_eq!(
            t.render(&lower, "flac").unwrap(),
            PathBuf::from("soundtracks/Keiichi Okabe/Nier/City Ruins.flac")
        );

        // Branch 3: no collection, single disc, 5 tracks -> requires album_artist.
        let plain = vals(&[
            ("album_artist", "4ikai"),
            ("album", "Thaw"),
            ("track_number", "5/10"),
            ("title", "Thaw"),
        ]);
        assert_eq!(
            t.render(&plain, "flac").unwrap(),
            PathBuf::from("4ikai/Thaw/05 - Thaw.flac")
        );
        // Missing album_artist in taken branch reports missing, preserving existing behavior.
        let missing_aa = vals(&[
            ("album", "Thaw"),
            ("track_number", "5/10"),
            ("title", "Thaw"),
        ]);
        assert_eq!(t.render(&missing_aa, "flac").unwrap_err(), ["album_artist"]);
    }

    // Multi-value tags match any split value (respecting brackets); absent tags
    // satisfy `!=` and `not in`; `and`/`or`/`not`/parens work with precedence.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn condition_matching_handles_multi_value_tags_negation_and_missing() {
        let src = r#"
{% if genre == "Rock" and collection != "Live" %}
  Rock/{album_artist}/{album}
{% elif collection in ("Anime", "Games") or genre not in ("Classical", "Jazz") %}
  Other/{album}
{% else %}
  Special/{album}
{% endif %}
/{title}
"#;
        let t = Template::parse(src).unwrap().with_separator("; ");

        // Any split value matches "Rock"; absent collection satisfies `!= "Live"`.
        let rock = vals(&[
            ("genre", "Electronic; Rock; Pop"),
            ("album_artist", "Band"),
            ("album", "LP"),
            ("title", "Song"),
        ]);
        assert_eq!(
            t.render(&rock, "flac").unwrap(),
            PathBuf::from("Rock/Band/LP/Song.flac")
        );

        // Collection == "Live" blocks branch 1; missing/other genre triggers `not in`.
        let live_rock = vals(&[
            ("genre", "Rock"),
            ("collection", "Live"),
            ("album", "Budokan"),
            ("title", "Encore"),
        ]);
        assert_eq!(
            t.render(&live_rock, "flac").unwrap(),
            PathBuf::from("Other/Budokan/Encore.flac")
        );

        // Classical with no collection: branch 1 false, branch 2 false -> else.
        let classical = vals(&[
            ("genre", "Orchestral; Classical"),
            ("album", "Symphony"),
            ("title", "Adagio"),
        ]);
        assert_eq!(
            t.render(&classical, "flac").unwrap(),
            PathBuf::from("Special/Symphony/Adagio.flac")
        );

        // Classical in Anime collection: `in ("Anime", "Games")` makes branch 2 true.
        let anime_classical = vals(&[
            ("collection", "Anime"),
            ("genre", "Classical"),
            ("album", "OST"),
            ("title", "Overture"),
        ]);
        assert_eq!(
            t.render(&anime_classical, "flac").unwrap(),
            PathBuf::from("Other/OST/Overture.flac")
        );
    }

    // Both slash-outside (`{% if c %}{a}{% endif %}/{b}`) and slash-inside
    // (`{% if c %}{a}/{% endif %}{b}`) omit empty folders cleanly.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn conditional_folders_omit_cleanly_with_slash_inside_or_outside() {
        for src in [
            "{% if collection %}{album_artist}{% endif %}/{album}/{title}",
            "{% if collection %}{album_artist}/{% endif %}{album}/{title}",
        ] {
            let t = Template::parse(src).unwrap();
            let without = vals(&[("album", "B"), ("title", "T")]);
            assert_eq!(
                t.render(&without, "flac").unwrap(),
                PathBuf::from("B/T.flac"),
                "{src}"
            );
            let with = vals(&[
                ("collection", "C"),
                ("album_artist", "A"),
                ("album", "B"),
                ("title", "T"),
            ]);
            assert_eq!(
                t.render(&with, "flac").unwrap(),
                PathBuf::from("A/B/T.flac"),
                "{src}"
            );
        }
    }

    // Invalid conditional syntax reports errors with accurate 1-based line and column.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn bad_conditionals_are_rejected_with_line_and_column() {
        for bad in [
            "{% if collection %}{album}/{title}",
            "{% endif %}{album}/{title}",
            "{% else %}{album}/{title}",
            "{% elif collection %}{album}/{title}",
            "{% if collection %}{album}{% else %}{artist}{% elif genre %}{genre}{% endif %}/{title}",
            "{% if collection %}{album}{% else %}{artist}{% else %}{genre}{% endif %}/{title}",
            "{% if nope %}{album}{% endif %}/{title}",
            "{% if {collection} %}{album}{% endif %}/{title}",
            "{% if collection = \"X\" %}{album}{% endif %}/{title}",
            "{% if multi_disc == \"1\" %}{album}{% endif %}/{title}",
            "{% if collection in () %}{album}{% endif %}/{title}",
            "{% if collection %}{album}/{title}{% endif %}",
            "{album}/{% if collection %}{title}{% endif %}",
            "{album}/{title}{% if collection %}/{% endif %}",
            "{% if collection %}{album}//x{% endif %}/{title}",
            "{% if collection %}..{% endif %}/{title}",
            "<{album}{% if collection %}{artist}{% endif %}>/{title}",
            "{% unknown %}{title}",
            "{% if collection == \"unclosed %}{title}",
        ] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }

        // Line and column point at the error on line 2.
        let e = Template::parse_with_pos("{album}/\n  {% if nope %}{title}{% endif %}/{title}")
            .unwrap_err();
        assert_eq!((e.line, e.column), (2, 9));
        assert!(e.message.contains("nope"), "{}", e.message);

        // Unicode filename without a variable doesn't panic on byte boundaries.
        let uni = Template::parse_with_pos("{album}/音楽").unwrap_err();
        assert_eq!((uni.line, uni.column), (1, 11));

        // Tab indentation is ignored; a later mid-line tab reports its own column.
        let tab = Template::parse_with_pos("{album}/\n\tgood\tbad/{title}").unwrap_err();
        assert_eq!((tab.line, tab.column), (2, 6));

        // Excessively long flat boolean chain hits the operator cap.
        let long_cond = format!(
            "{{% if {} %}}{{album}}{{% endif %}}/{{title}}",
            vec!["collection"; MAX_DEPTH + 2].join(" and ")
        );
        assert!(Template::parse(&long_cond).is_err());
    }

    // Component fragments across branches, nested conditionals, branch-boundary
    // slashes, empty-string comparisons, and legacy whitespace beside `/`.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn branch_boundary_validation_nesting_empty_operands_and_legacy_whitespace() {
        // A dot inside a conditional fragment of a filename is valid.
        let dot_frag =
            Template::parse("{album}/{artist}{% if genre %}.{% endif %}{title}").unwrap();
        assert_eq!(
            dot_frag
                .render(
                    &vals(&[
                        ("album", "B"),
                        ("artist", "A"),
                        ("genre", "Rock"),
                        ("title", "T")
                    ]),
                    "flac"
                )
                .unwrap(),
            PathBuf::from("B/A.T.flac")
        );
        assert_eq!(
            dot_frag
                .render(
                    &vals(&[("album", "B"), ("artist", "A"), ("title", "T")]),
                    "flac"
                )
                .unwrap(),
            PathBuf::from("B/AT.flac")
        );

        // Leading `/` or adjacent `//` across a branch boundary is rejected.
        for bad in [
            "{% if collection %}/{album}{% else %}{album}{% endif %}/{title}",
            "{% if collection %}{album}/{% endif %}/{title}",
            "{album}/{% if collection %}.{% endif %}/{title}",
            "{album}/.{title}{% if collection %}/{% endif %}",
        ] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }

        // Nested conditionals work.
        let nested = Template::parse(
            "{% if collection %}{collection}/{% if genre == \"Live\" %}Live/{% endif %}{% endif %}{album}/{title}",
        )
        .unwrap();
        assert_eq!(
            nested
                .render(
                    &vals(&[
                        ("collection", "C"),
                        ("genre", "Live"),
                        ("album", "B"),
                        ("title", "T")
                    ]),
                    "flac"
                )
                .unwrap(),
            PathBuf::from("C/Live/B/T.flac")
        );

        // Empty quoted operands follow the uniform any-value rule: an absent tag
        // satisfies `!=` and `not in`, and fails `==` and `in`.
        let ne_empty = Template::parse(
            "{% if collection != \"\" and collection not in (\"\", \"Live\") %}Hit{% else %}Miss{% endif %}/{title}",
        )
        .unwrap();
        assert_eq!(
            ne_empty.render(&vals(&[("title", "T")]), "flac").unwrap(),
            PathBuf::from("Hit/T.flac")
        );
        let eq_empty =
            Template::parse("{% if collection == \"\" %}Hit{% else %}Miss{% endif %}/{title}")
                .unwrap();
        assert_eq!(
            eq_empty.render(&vals(&[("title", "T")]), "flac").unwrap(),
            PathBuf::from("Miss/T.flac")
        );

        // Legacy saved templates with tab beside `/` or newline inside `{...}` still parse.
        let legacy = Template::parse("{album}/\t{\n title }").unwrap();
        assert_eq!(
            legacy
                .render(&vals(&[("album", "B"), ("title", "T")]), "flac")
                .unwrap(),
            PathBuf::from("B/T.flac")
        );
    }

    // Path validator rejects trimmed `..` across branches, accepts space-only
    // branches as omittable, allows `. .`, and preserves legacy `<{genre}>./`.
    // Bugs caught: 0, False positives: 1
    #[test]
    fn validator_dot_trimming_space_branches_and_legacy_optionals() {
        // Trimmed `..` formed across a branch boundary is rejected.
        let err = Template::parse(".{% if genre %}. {% else %}x{% endif %}/{title}").unwrap_err();
        assert!(err.to_string().contains(".."), "{err}");

        // A space between dots makes `. .`, not `..` (cleaned by `finish` to `_`).
        let spaced = Template::parse(". {% if genre %}.{% else %}x{% endif %}/{title}").unwrap();
        assert_eq!(
            spaced
                .render(&vals(&[("genre", "Rock"), ("title", "T")]), "flac")
                .unwrap(),
            PathBuf::from("_/T.flac")
        );

        // A whitespace-only branch leaves a segment omittable just like an empty branch.
        let space_branch =
            Template::parse("{% if genre %} {% else %}Rock{% endif %}/{title}").unwrap();
        assert_eq!(
            space_branch
                .render(&vals(&[("genre", "Pop"), ("title", "T")]), "flac")
                .unwrap(),
            PathBuf::from("T.flac")
        );

        // Pure legacy structures preserve original acceptance of `<{genre}>./{title}`.
        let legacy = Template::parse("<{genre}>./{title}").unwrap();
        assert_eq!(
            legacy
                .render(&vals(&[("genre", "Rock"), ("title", "T")]), "flac")
                .unwrap(),
            PathBuf::from("Rock/T.flac")
        );
        assert_eq!(
            legacy.render(&vals(&[("title", "T")]), "flac").unwrap(),
            PathBuf::from("_/T.flac")
        );
    }

    // None of the expression keywords collide with catalog variable ids.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn expression_keywords_never_shadow_catalog_variables() {
        for kw in [
            "if",
            "elif",
            "else",
            "endif",
            "and",
            "or",
            "not",
            "in",
            "multi_disc",
            "single",
        ] {
            assert!(known(kw, &[]).is_none(), "{kw}");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn custom_tags_in_paths_conditionals_and_disagreements() {
        let custom = vec![
            rules::CustomTag {
                id: "series".into(),
                label: "Series".into(),
                scope: rules::CustomTagScope::Album,
            },
            rules::CustomTag {
                id: "mood_note".into(),
                label: "Mood note".into(),
                scope: rules::CustomTagScope::Track,
            },
        ];
        let tmpl = r#"{% if series == "Macross" %}{series:4}/{% elif series %}{series}/{% endif %}{album}/{title}< [{mood_note}]>"#;
        // Unknown without custom tags.
        assert!(Template::parse(tmpl).is_err());

        let parsed = Template::parse_with_custom(tmpl, &custom).unwrap();
        assert_eq!(
            parsed
                .render(
                    &vals(&[
                        ("series", "Macross"),
                        ("album", "Record"),
                        ("title", "Song"),
                        ("mood_note", "Chill"),
                    ]),
                    "flac"
                )
                .unwrap(),
            PathBuf::from("Macr/Record/Song [Chill].flac")
        );
        assert_eq!(
            parsed
                .render(
                    &vals(&[("series", "Gundam"), ("album", "Record"), ("title", "Song")]),
                    "flac"
                )
                .unwrap(),
            PathBuf::from("Gundam/Record/Song.flac")
        );
        assert_eq!(
            parsed
                .render(&vals(&[("album", "Record"), ("title", "Song")]), "flac")
                .unwrap(),
            PathBuf::from("Record/Song.flac")
        );

        // Album-scoped custom tag flags disagreements; track-scoped custom tag does not.
        let t1 = vals(&[
            ("series", "Macross"),
            ("album", "Record"),
            ("title", "One"),
            ("mood_note", "Upbeat"),
        ]);
        let t2_same_series = vals(&[
            ("series", "Macross"),
            ("album", "Record"),
            ("title", "Two"),
            ("mood_note", "Calm"),
        ]);
        let t2_diff_series = vals(&[
            ("series", "Gundam"),
            ("album", "Record"),
            ("title", "Two"),
            ("mood_note", "Calm"),
        ]);
        assert!(parsed.disagreeing(&[&t1, &t2_same_series]).is_empty());
        assert_eq!(parsed.disagreeing(&[&t1, &t2_diff_series]), ["series"]);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn per_track_variables_are_rejected_in_folder_segments() {
        let custom = vec![
            rules::CustomTag {
                id: "series".into(),
                label: "Series".into(),
                scope: rules::CustomTagScope::Album,
            },
            rules::CustomTag {
                id: "mood_note".into(),
                label: "Mood note".into(),
                scope: rules::CustomTagScope::Track,
            },
        ];

        // Accidental duplicated trailing path puts branch `{track_number}`/`{title}` before `/`.
        let duplicated = "\
{% if not collection %}{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}
{% elif series %}{collection}/{series}/{album}/<{disc_number}-><{track_number} - >{title}
{% else %}{collection}/{album}/<{disc_number}-><{track_number} - >{title}
{% endif %}

{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}";
        let err = Template::parse_with_pos_and_custom(duplicated, &custom).unwrap_err();
        assert_eq!(err.line, 1, "{err:?}");
        assert!(err.message.contains("{track_number}"), "{err:?}");
        assert!(err.message.contains("per-track"), "{err:?}");

        // Direct per-track variables (built-in and track-scoped custom) before `/` are rejected.
        for (bad, expect) in [
            ("{title}/{album}", "{title}"),
            ("{album}/<{track_number}>/{title}", "{track_number}"),
            ("{isrc}/{title}", "{isrc}"),
            ("{mood_note}/{album}/{title}", "{mood_note}"),
            (
                "{% if mood_note %}{mood_note}/{% endif %}{album}/{title}",
                "{mood_note}",
            ),
        ] {
            let e = Template::parse_with_pos_and_custom(bad, &custom).unwrap_err();
            assert!(
                e.message.contains(expect),
                "{bad}: expected {expect}, got {e:?}"
            );
        }

        // Valid folder variables: disc_number, album-scoped custom tag, and per-track tags in the file name.
        for good in [
            "{album_artist}/{album}/Disc {disc_number}/<{track_number} - >{title}",
            "{% if not collection %}{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}\n{% elif series %}{collection}/{series}/{album}/<{disc_number}-><{track_number} - >{title}\n{% else %}{collection}/{album}/<{disc_number}-><{track_number} - >{title}\n{% endif %}",
            "{series}/{album}/{track_number} - {title}< [{mood_note}]>",
        ] {
            Template::parse_with_pos_and_custom(good, &custom)
                .unwrap_or_else(|e| panic!("{good} failed unexpectedly: {e:?}"));
        }

        // Stored templates saved before this check still parse through `parse_stored_with_custom`.
        assert!(Template::parse_stored_with_custom("{title}/{album}", &custom).is_ok());

        // Fast-path check for whether folder segments can vary within an agreeing album.
        assert!(
            !Template::parse_with_custom(
                "{% if not collection %}{album_artist}/{album}/{title}{% elif series %}{collection}/{series}/{album}/{title}{% else %}{collection}/{album}/{title}{% endif %}",
                &custom
            )
            .unwrap()
            .folders_can_vary_within_album()
        );
        assert!(
            Template::parse_with_custom("{artist}/{album}/{title}", &custom)
                .unwrap()
                .folders_can_vary_within_album()
        );
        assert!(
            Template::parse_with_custom(
                "{% if track_number == \"01\" %}Leads/{% endif %}{album}/{title}",
                &custom
            )
            .unwrap()
            .folders_can_vary_within_album()
        );
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn set_declarations_expand_inline_and_block_fragments_across_branches() {
        let custom = vec![rules::CustomTag {
            id: "series".into(),
            label: "Series".into(),
            scope: rules::CustomTagScope::Album,
        }];
        let inline_src = "\
{% set album_slug = {album:40}/<{disc_number}-><{track_number} - >{title} %}
{% if collection %}
  {% if series %}{collection}/{series}/{album_slug}
  {% else %}{collection}/{album_artist}/{album_slug}
  {% endif %}
{% else %}Uncategorized/{album_artist}/{album_slug}
{% endif %}";
        let t = Template::parse_with_pos_and_custom(inline_src, &custom).unwrap();
        assert!(!t.folders_can_vary_within_album());
        assert!(t.counts_discs());
        assert_eq!(t.limits(), vec![("album".to_string(), 40)]);
        assert_eq!(t.required_kinds(), vec!["album", "title"]);
        let used = t.used_kinds();
        for k in [
            "collection",
            "series",
            "album",
            "disc_number",
            "track_number",
            "title",
            "album_artist",
        ] {
            assert!(used.iter().any(|u| u == k), "missing {k} in {used:?}");
        }

        let base = vals(&[
            ("album_artist", "Nomi Yuji"),
            ("album", "Nichijou OST"),
            ("track_number", "3"),
            ("track_total", "12"),
            ("disc_number", "2"),
            ("disc_total", "2"),
            ("title", "Opening"),
        ]);
        let mut with_series = base.clone();
        with_series.insert("collection".into(), "Anime".into());
        with_series.insert("series".into(), "Nichijou".into());
        assert_eq!(
            t.render(&with_series, "flac").unwrap(),
            PathBuf::from("Anime/Nichijou/Nichijou OST/2-03 - Opening.flac")
        );

        let mut with_coll = base.clone();
        with_coll.insert("collection".into(), "Anime".into());
        assert_eq!(
            t.render(&with_coll, "flac").unwrap(),
            PathBuf::from("Anime/Nomi Yuji/Nichijou OST/2-03 - Opening.flac")
        );

        assert_eq!(
            t.render(&base, "flac").unwrap(),
            PathBuf::from("Uncategorized/Nomi Yuji/Nichijou OST/2-03 - Opening.flac")
        );

        // Block `{% set %}...{% endset %}` supports `{% if %}` conditionals and chaining.
        let block_src = "\
{% set track_name %}
  {% if multi_disc %}{disc_number}-{% endif %}{% if not single %}{track_number} - {% endif %}{title}
{% endset %}
{% set album_slug = {album}/{track_name} %}
{% set fallback_root = O'Brien's %}
{% if collection %}
  {collection}/{album_artist}/{album_slug}
{% else %}
  {fallback_root}/{album_artist}/{album_slug}
{% endif %}";
        let bt = Template::parse_with_pos_and_custom(block_src, &custom).unwrap();
        assert_eq!(
            bt.render(&base, "flac").unwrap(),
            PathBuf::from("O'Brien's/Nomi Yuji/Nichijou OST/2-03 - Opening.flac")
        );
        let single = vals(&[
            ("album_artist", "Aimer"),
            ("album", "Refrain"),
            ("track_number", "1"),
            ("track_total", "1"),
            ("disc_number", "1"),
            ("disc_total", "1"),
            ("title", "Refrain"),
            ("collection", "Anime"),
        ]);
        assert_eq!(
            bt.render(&single, "flac").unwrap(),
            PathBuf::from("Anime/Aimer/Refrain/Refrain.flac")
        );

        // Leading `/` inside a declared tail fragment is valid when appended after a folder.
        let tail_src = "\
{% set tail = /{album}/{title} %}
{album_artist}{tail}";
        let tt = Template::parse_with_pos(tail_src).unwrap();
        assert_eq!(
            tt.render(&base, "mp3").unwrap(),
            PathBuf::from("Nomi Yuji/Nichijou OST/Opening.mp3")
        );

        // Same-line space after a top-level `{% set %}` is trimmed before output begins.
        let same_line =
            Template::parse_with_pos("{% set a = {album} %} {album_artist}/{a}/{title}").unwrap();
        assert_eq!(
            same_line.render(&base, "flac").unwrap(),
            PathBuf::from("Nomi Yuji/Nichijou OST/Opening.flac")
        );

        // Existing custom tags named `set` or `endset` still work in conditions and paths.
        let set_custom = vec![rules::CustomTag {
            id: "set".into(),
            label: "Set".into(),
            scope: rules::CustomTagScope::Album,
        }];
        let with_set_tag = Template::parse_with_pos_and_custom(
            "{% set slug = {album}/{title} %}\n{% if set == \"Live\" %}{set}/{slug}{% else %}{album_artist}/{slug}{% endif %}",
            &set_custom,
        )
        .unwrap();
        let mut live = base.clone();
        live.insert("set".into(), "Live".into());
        assert_eq!(
            with_set_tag.render(&live, "flac").unwrap(),
            PathBuf::from("Live/Nichijou OST/Opening.flac")
        );

        // `parse_stored_with_custom` expands `{% set %}` and tolerates a stored declaration
        // whose name collides with a tag added in a later release.
        let stored = Template::parse_stored_with_custom(
            "{% set label = Fallback %}\n{label}/{album}/{title}",
            &custom,
        )
        .unwrap();
        assert_eq!(
            stored.render(&base, "flac").unwrap(),
            PathBuf::from("Fallback/Nichijou OST/Opening.flac")
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn set_declarations_reject_invalid_scopes_shadowing_safeguards_and_blowup() {
        let custom = vec![rules::CustomTag {
            id: "series".into(),
            label: "Series".into(),
            scope: rules::CustomTagScope::Album,
        }];

        for (bad, expect) in [
            // Use before declaration
            (
                "{slug}\n{% set slug = {album}/{title} %}",
                "Unknown variable {slug}",
            ),
            // Duplicate / reassignment
            (
                "{% set a = {album} %}\n{% set a = {artist} %}\n{a}/{title}",
                "already declared",
            ),
            // Shadowing built-in, year, custom, flag, and keyword names
            (
                "{% set album = x %}\n{album}/{title}",
                "already a tag variable",
            ),
            (
                "{% set year = x %}\n{album}/{title}",
                "already a tag variable",
            ),
            (
                "{% set series = x %}\n{album}/{title}",
                "already a tag variable",
            ),
            ("{% set multi_disc = x %}\n{album}/{title}", "reserved name"),
            ("{% set if = x %}\n{album}/{title}", "reserved name"),
            ("{% set set = x %}\n{album}/{title}", "reserved name"),
            ("{% set endset = x %}\n{album}/{title}", "reserved name"),
            // Length limit on declared variable
            (
                "{% set slug = {album}/{title} %}\n{album_artist}/{slug:40}",
                "only work on tag variables",
            ),
            // Declared variable inside `{% if %}` condition
            (
                "{% set slug = {album} %}\n{% if slug %}{slug}/{title}{% endif %}",
                "can't be used in a condition",
            ),
            // Declared variable inside legacy `< >`
            (
                "{% set slug = {album} %}\n<{slug}>/{title}",
                "can't be used inside < >",
            ),
            // `{% set %}` inside `{% if %}` or nested inside `{% set %}`
            (
                "{% if collection %}{% set a = {album} %}{a}/{title}{% endif %}",
                "must be at the top level",
            ),
            (
                "{% set a %}{% set b = {album} %}{b}{% endset %}\n{a}/{title}",
                "can't be nested",
            ),
            // Inline `{% set = %}` containing `{% if %}`
            (
                "{% set a = {% if multi_disc %}{disc_number}-{% endif %}{title} %}\n{album}/{a}",
                "can't contain {% ... %}",
            ),
            // Unclosed / mismatched `{% set %}` / `{% endset %}`
            ("{% set a %}\n{album}/{title}", "missing {% endset %}"),
            (
                "{% endset %}\n{album}/{title}",
                "without a matching {% set %}",
            ),
            (
                "{% set a %}{% if collection %}{album}{% endset %}{% endif %}\n{a}/{title}",
                "close {% if %} with {% endif %} first",
            ),
            // Empty declarations and declaration-only templates
            (
                "{% set a =   %}\n{album}/{title}",
                "Expected a value after '='",
            ),
            (
                "{% set a %}\n  \n{% endset %}\n{album}/{title}",
                "Empty {% set a %}",
            ),
            ("{% set a = {album}/{title} %}", "no path after {% set %}"),
            // Path traversal and adjacent `/` caught after expansion
            (
                "{% set dot = . %}\n{dot}/{album}/{title}",
                "'.' isn't allowed",
            ),
            (
                "{% set dot = . %}\n{dot}{dot}/{album}/{title}",
                "'..' isn't allowed",
            ),
            ("{% set dir = {album}/ %}\n{dir}/{title}", "consecutive /"),
        ] {
            let err = Template::parse_with_pos_and_custom(bad, &custom)
                .expect_err(&format!("expected error for:\n{bad}"));
            assert!(
                err.message.contains(expect),
                "for:\n{bad}\nexpected {expect:?}, got {err:?}"
            );
        }

        // Per-track folder safeguard points at line 1 when bad inside `{% set %}` itself...
        let bad_def = "{% set bad = {title}/{album} %}\n{album_artist}/{bad}";
        let e1 = Template::parse_with_pos_and_custom(bad_def, &custom).unwrap_err();
        assert_eq!(e1.line, 1, "{e1:?}");
        assert!(e1.message.contains("{title}"), "{e1:?}");

        // ...and points at the line 2 `{slug}` usage when a valid `slug` is placed before `/`.
        let bad_use = "{% set slug = {album}/{title} %}\n{album_artist}/{slug}/{slug}";
        let e2 = Template::parse_with_pos_and_custom(bad_use, &custom).unwrap_err();
        assert_eq!(e2.line, 2, "{e2:?}");
        assert!(e2.message.contains("{title}"), "{e2:?}");

        // Exponential macro expansion bomb is bounded cleanly.
        let mut bomb = String::from("{% set v0 = a %}\n");
        for i in 1..=20 {
            bomb.push_str(&format!(
                "{{% set v{i} = {{v{prev}}}{{v{prev}}} %}}\n",
                prev = i - 1
            ));
        }
        bomb.push_str("{v20}/{title}");
        let eb = Template::parse_with_pos(&bomb).unwrap_err();
        assert!(eb.message.contains("expands too many"), "{eb:?}");

        // Combined `{% if %}` nesting across a block `{% set %}` respects `MAX_DEPTH`.
        let mut deep_block = String::from("{% set inner %}\n");
        for _ in 0..20 {
            deep_block.push_str("{% if collection %}");
        }
        deep_block.push_str("{title}");
        for _ in 0..20 {
            deep_block.push_str("{% endif %}");
        }
        deep_block.push_str("\n{% endset %}\n{album}/");
        for _ in 0..15 {
            deep_block.push_str("{% if collection %}");
        }
        deep_block.push_str("{inner}");
        for _ in 0..15 {
            deep_block.push_str("{% endif %}");
        }
        let ed = Template::parse_with_pos(&deep_block).unwrap_err();
        assert!(ed.message.contains("nested too deeply"), "{ed:?}");
    }
}
