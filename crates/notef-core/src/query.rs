//! Zero-panic `notef-query` parser, evaluator, and fenced block extractor.
//!
//! Supports boolean expressions (`AND`, `OR`, `NOT`, implicit `AND`, parentheses),
//! predicates (`tag:`, `folder:`, `prop:`, `links-to:`, `linked-from:`, `title:`,
//! and bare/quoted text), and trailing clauses (`SORT`, `LIMIT`, `VIEW`).

use std::collections::HashSet;
use std::ops::Range;
use std::time::Instant;

use thiserror::Error;

use crate::index::{NoteId, NoteIndex, NoteRecord};
use crate::parser::parse_markdown;

/// Maximum permitted nesting depth for parentheses and `NOT` chains.
pub const MAX_AST_DEPTH: usize = 64;

/// Maximum permitted `LIMIT` value in a `notef-query`.
pub const MAX_QUERY_LIMIT: usize = 10_000;

/// Structured errors returned when lexing or parsing a `notef-query`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QueryError {
    /// The query string was empty or contained only whitespace.
    #[error("query cannot be empty")]
    EmptyQuery,
    /// A quoted string literal was missing its closing quote.
    #[error("unclosed quoted literal in query")]
    UnclosedQuote,
    /// An opening `(` did not have a matching `)`.
    #[error("unclosed '(' in query")]
    UnclosedParen,
    /// An unexpected closing `)` was encountered without a matching `(`.
    #[error("unexpected ')' in query")]
    UnexpectedClosingParen,
    /// An unexpected token was encountered while parsing an expression.
    #[error("unexpected token `{0}` in query")]
    UnexpectedToken(String),
    /// A predicate had invalid syntax or an empty target.
    #[error("invalid predicate: {0}")]
    InvalidPredicate(String),
    /// A trailing `SORT` or `VIEW` clause was malformed or duplicated.
    #[error("invalid clause: {0}")]
    InvalidClause(String),
    /// A `LIMIT` clause was non-numeric, zero, or exceeded [`MAX_QUERY_LIMIT`].
    #[error("invalid LIMIT value `{0}` (expected 1..=10000)")]
    InvalidLimit(String),
    /// Parenthesis or `NOT` nesting exceeded [`MAX_AST_DEPTH`].
    #[error("query nesting exceeds maximum depth of {MAX_AST_DEPTH}")]
    NestingTooDeep,
    /// Unexpected tokens remained after trailing query clauses.
    #[error("unexpected trailing tokens `{0}` after query clauses")]
    TrailingTokens(String),
}

/// Leaf predicate in a parsed `notef-query` AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryPredicate {
    /// `tag:#name` or `tag:name` (normalized lowercase, stripped `#`).
    Tag(String),
    /// `folder:path/` (forward-slash normalized, trailing `/`, lowercase prefix).
    Folder(String),
    /// `prop:key=val` (exact case-insensitive value match).
    PropertyEq(String, String),
    /// `prop:key!=val` (key exists and no value equals `val` case-insensitively).
    PropertyNe(String, String),
    /// `prop:key~val` (case-insensitive substring match on property values).
    PropertyContains(String, String),
    /// `links-to:[[Target]]` or `links-to:Target`.
    LinksTo(String),
    /// `linked-from:[[Source]]` or `linked-from:Source`.
    LinkedFrom(String),
    /// `title:text` (case-insensitive substring on note title).
    Title(String),
    /// Bare or quoted text (case-insensitive substring on note title or path).
    Text(String),
}

/// Boolean expression AST node for a `notef-query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryExpr {
    /// Leaf predicate.
    Predicate(QueryPredicate),
    /// Logical negation (`NOT expr`).
    Not(Box<QueryExpr>),
    /// Logical conjunction (`lhs AND rhs` or implicit `lhs rhs`).
    And(Box<QueryExpr>, Box<QueryExpr>),
    /// Logical disjunction (`lhs OR rhs`).
    Or(Box<QueryExpr>, Box<QueryExpr>),
}

/// Field used by a `SORT` clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    /// Sort by note display title.
    Title,
    /// Sort by incoming backlink count.
    Backlinks,
    /// Sort by last-modified timestamp (`modified_ns`).
    Modified,
    /// Sort by vault-relative path.
    Path,
}

/// Sort direction used by a `SORT` clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Ascending order.
    Asc,
    /// Descending order.
    Desc,
}

/// Presentation layout requested by a `VIEW` clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueryView {
    /// Tabular grid view (`VIEW table`).
    #[default]
    Table,
    /// Compact bulleted list view (`VIEW list`).
    List,
}

/// Fully parsed `notef-query` AST and presentation clauses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Boolean filter expression.
    pub expr: QueryExpr,
    /// Optional `SORT <field> [ASC|DESC]` clause.
    pub sort_by: Option<(SortField, SortOrder)>,
    /// Optional `LIMIT <n>` clause.
    pub limit: Option<usize>,
    /// Output view mode (`Table` by default).
    pub view: QueryView,
}

/// Single matched note row returned by [`evaluate_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResultRow {
    /// Indexed note ID.
    pub note_id: NoteId,
    /// Vault-relative path.
    pub rel_path: String,
    /// Parent folder path (empty string for root-level notes).
    pub folder: String,
    /// Display title.
    pub title: String,
    /// Tags on the note (without leading `#`).
    pub tags: Vec<String>,
    /// Number of incoming backlinks.
    pub backlink_count: usize,
    /// Last modification timestamp in nanoseconds.
    pub modified_ns: u64,
}

/// Evaluated query output returned by [`evaluate_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResult {
    /// Requested presentation view (`Table` or `List`).
    pub view: QueryView,
    /// Matched rows (sorted and truncated to `LIMIT`).
    pub rows: Vec<QueryResultRow>,
    /// Total matched note count prior to `LIMIT` truncation.
    pub total_matched: usize,
    /// Query evaluation duration in microseconds.
    pub elapsed_us: u64,
}

/// Byte span and extracted source of a fenced ```` ```notef-query ```` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryBlockSpan {
    /// Zero-based index of this block in document order.
    pub block_index: usize,
    /// Full byte range of the fenced code block (opening fence through closing fence).
    pub fence_range: Range<usize>,
    /// Byte range of the interior query text inside the fences.
    pub query_range: Range<usize>,
    /// Trimmed query source extracted from `query_range`.
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    LParen,
    RParen,
    Word { text: String, quoted: bool },
}

impl Token {
    fn is_unquoted_keyword(&self, kw: &str) -> bool {
        matches!(self, Token::Word { text, quoted: false } if text.eq_ignore_ascii_case(kw))
    }

    fn is_clause_start(&self) -> bool {
        self.is_unquoted_keyword("SORT")
            || self.is_unquoted_keyword("LIMIT")
            || self.is_unquoted_keyword("VIEW")
    }

    fn display_text(&self) -> &str {
        match self {
            Token::LParen => "(",
            Token::RParen => ")",
            Token::Word { text, .. } => text.as_str(),
        }
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, QueryError> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let ch = match input[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if ch == '(' {
            tokens.push(Token::LParen);
            i += 1;
            continue;
        }
        if ch == ')' {
            tokens.push(Token::RParen);
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            let (text, next_i) = read_quoted_literal(input, i, ch)?;
            tokens.push(Token::Word { text, quoted: true });
            i = next_i;
            continue;
        }

        let (text, next_i) = read_unquoted_word(input, i)?;
        tokens.push(Token::Word {
            text,
            quoted: false,
        });
        i = next_i;
    }

    Ok(tokens)
}

fn read_quoted_literal(
    input: &str,
    start: usize,
    quote: char,
) -> Result<(String, usize), QueryError> {
    let mut out = String::new();
    let mut i = start + quote.len_utf8();
    let bytes = input.as_bytes();

    while i < bytes.len() {
        let ch = match input[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        if ch == quote {
            return Ok((out, i + ch.len_utf8()));
        }
        if ch == '\\' {
            let next_pos = i + 1;
            if let Some(escaped) = input[next_pos..].chars().next() {
                if escaped == quote || escaped == '\\' || escaped == '"' || escaped == '\'' {
                    out.push(escaped);
                    i = next_pos + escaped.len_utf8();
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    Err(QueryError::UnclosedQuote)
}

fn read_unquoted_word(input: &str, start: usize) -> Result<(String, usize), QueryError> {
    let mut out = String::new();
    let mut i = start;
    let mut in_wikilink = false;

    while i < input.len() {
        let rest = &input[i..];
        if in_wikilink {
            if rest.starts_with("]]") {
                out.push_str("]]");
                i += 2;
                in_wikilink = false;
                continue;
            }
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            break;
        }

        if rest.starts_with("[[") {
            out.push_str("[[");
            i += 2;
            in_wikilink = true;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch.is_whitespace() || ch == '(' || ch == ')' {
            break;
        }
        if ch == '"' || ch == '\'' {
            let (literal, next_i) = read_quoted_literal(input, i, ch)?;
            out.push_str(&literal);
            i = next_i;
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    Ok((out, i))
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_query(&mut self) -> Result<ParsedQuery, QueryError> {
        if self.tokens.is_empty() {
            return Err(QueryError::EmptyQuery);
        }

        let expr = self.parse_or(0)?;
        let mut sort_by: Option<(SortField, SortOrder)> = None;
        let mut limit: Option<usize> = None;
        let mut view: Option<QueryView> = None;

        while let Some(tok) = self.peek() {
            if tok.is_unquoted_keyword("SORT") {
                if sort_by.is_some() {
                    return Err(QueryError::InvalidClause("duplicate SORT clause".into()));
                }
                self.advance();
                sort_by = Some(self.parse_sort_clause()?);
            } else if tok.is_unquoted_keyword("LIMIT") {
                if limit.is_some() {
                    return Err(QueryError::InvalidClause("duplicate LIMIT clause".into()));
                }
                self.advance();
                limit = Some(self.parse_limit_clause()?);
            } else if tok.is_unquoted_keyword("VIEW") {
                if view.is_some() {
                    return Err(QueryError::InvalidClause("duplicate VIEW clause".into()));
                }
                self.advance();
                view = Some(self.parse_view_clause()?);
            } else if matches!(tok, Token::RParen) {
                return Err(QueryError::UnexpectedClosingParen);
            } else {
                let rest: Vec<&str> = self.tokens[self.pos..]
                    .iter()
                    .map(Token::display_text)
                    .collect();
                return Err(QueryError::TrailingTokens(rest.join(" ")));
            }
        }

        Ok(ParsedQuery {
            expr,
            sort_by,
            limit,
            view: view.unwrap_or_default(),
        })
    }

    fn parse_or(&mut self, depth: usize) -> Result<QueryExpr, QueryError> {
        if depth > MAX_AST_DEPTH {
            return Err(QueryError::NestingTooDeep);
        }
        let mut lhs = self.parse_and(depth)?;
        while let Some(tok) = self.peek() {
            if tok.is_unquoted_keyword("OR") {
                self.advance();
                let rhs = self.parse_and(depth)?;
                lhs = QueryExpr::Or(Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: usize) -> Result<QueryExpr, QueryError> {
        let mut lhs = self.parse_not(depth)?;
        while let Some(tok) = self.peek() {
            if tok.is_unquoted_keyword("AND") {
                self.advance();
                let rhs = self.parse_not(depth)?;
                lhs = QueryExpr::And(Box::new(lhs), Box::new(rhs));
            } else if self.can_start_primary(tok) {
                let rhs = self.parse_not(depth)?;
                lhs = QueryExpr::And(Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn can_start_primary(&self, tok: &Token) -> bool {
        match tok {
            Token::LParen => true,
            Token::RParen => false,
            Token::Word { quoted: true, .. } => true,
            Token::Word { quoted: false, .. } => {
                !tok.is_unquoted_keyword("OR")
                    && !tok.is_unquoted_keyword("AND")
                    && !tok.is_clause_start()
            }
        }
    }

    fn parse_not(&mut self, depth: usize) -> Result<QueryExpr, QueryError> {
        if depth > MAX_AST_DEPTH {
            return Err(QueryError::NestingTooDeep);
        }
        if let Some(tok) = self.peek() {
            if tok.is_unquoted_keyword("NOT") {
                self.advance();
                let inner = self.parse_not(depth + 1)?;
                return Ok(QueryExpr::Not(Box::new(inner)));
            }
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<QueryExpr, QueryError> {
        let Some(tok) = self.peek() else {
            return Err(QueryError::UnexpectedToken("end of query".into()));
        };
        match tok {
            Token::LParen => {
                if depth + 1 > MAX_AST_DEPTH {
                    return Err(QueryError::NestingTooDeep);
                }
                self.advance();
                let inner = self.parse_or(depth + 1)?;
                match self.peek() {
                    Some(Token::RParen) => {
                        self.advance();
                        Ok(inner)
                    }
                    _ => Err(QueryError::UnclosedParen),
                }
            }
            Token::RParen => Err(QueryError::UnexpectedClosingParen),
            Token::Word { text, quoted } => {
                if !quoted
                    && (tok.is_unquoted_keyword("AND")
                        || tok.is_unquoted_keyword("OR")
                        || tok.is_clause_start())
                {
                    return Err(QueryError::UnexpectedToken(text.clone()));
                }
                let pred = parse_predicate(text, *quoted)?;
                self.advance();
                Ok(QueryExpr::Predicate(pred))
            }
        }
    }

    fn parse_sort_clause(&mut self) -> Result<(SortField, SortOrder), QueryError> {
        let Some(Token::Word {
            text,
            quoted: false,
        }) = self.advance()
        else {
            return Err(QueryError::InvalidClause(
                "SORT requires a field (title, backlinks, modified, path)".into(),
            ));
        };
        let (field, default_order) = match text.to_lowercase().as_str() {
            "title" => (SortField::Title, SortOrder::Asc),
            "backlinks" => (SortField::Backlinks, SortOrder::Desc),
            "modified" => (SortField::Modified, SortOrder::Desc),
            "path" => (SortField::Path, SortOrder::Asc),
            other => {
                return Err(QueryError::InvalidClause(format!(
                    "unknown SORT field `{other}`"
                )));
            }
        };

        let order = if let Some(Token::Word {
            text: dir,
            quoted: false,
        }) = self.peek()
        {
            if dir.eq_ignore_ascii_case("ASC") {
                self.advance();
                SortOrder::Asc
            } else if dir.eq_ignore_ascii_case("DESC") {
                self.advance();
                SortOrder::Desc
            } else {
                default_order
            }
        } else {
            default_order
        };

        Ok((field, order))
    }

    fn parse_limit_clause(&mut self) -> Result<usize, QueryError> {
        let Some(tok) = self.advance() else {
            return Err(QueryError::InvalidLimit("missing".into()));
        };
        let Token::Word {
            text,
            quoted: false,
        } = tok
        else {
            return Err(QueryError::InvalidLimit(tok.display_text().to_string()));
        };
        let parsed = text
            .parse::<usize>()
            .map_err(|_| QueryError::InvalidLimit(text.clone()))?;
        if parsed == 0 || parsed > MAX_QUERY_LIMIT {
            return Err(QueryError::InvalidLimit(text.clone()));
        }
        Ok(parsed)
    }

    fn parse_view_clause(&mut self) -> Result<QueryView, QueryError> {
        let Some(Token::Word {
            text,
            quoted: false,
        }) = self.advance()
        else {
            return Err(QueryError::InvalidClause(
                "VIEW requires `table` or `list`".into(),
            ));
        };
        match text.to_lowercase().as_str() {
            "table" => Ok(QueryView::Table),
            "list" => Ok(QueryView::List),
            other => Err(QueryError::InvalidClause(format!(
                "unknown VIEW mode `{other}` (expected `table` or `list`)"
            ))),
        }
    }
}

fn parse_predicate(raw: &str, quoted: bool) -> Result<QueryPredicate, QueryError> {
    if quoted {
        let needle = raw.trim().to_lowercase();
        if needle.is_empty() {
            return Err(QueryError::InvalidPredicate(
                "quoted search text cannot be empty".into(),
            ));
        }
        return Ok(QueryPredicate::Text(needle));
    }

    if let Some((prefix, rest)) = raw.split_once(':') {
        let prefix_lower = prefix.to_lowercase();
        match prefix_lower.as_str() {
            "tag" => {
                let tag = rest.trim().trim_start_matches('#').to_lowercase();
                if tag.is_empty() {
                    return Err(QueryError::InvalidPredicate("empty tag: predicate".into()));
                }
                return Ok(QueryPredicate::Tag(tag));
            }
            "folder" => {
                let norm = rest
                    .trim()
                    .replace('\\', "/")
                    .trim_start_matches("./")
                    .trim_matches('/')
                    .to_lowercase();
                if norm.is_empty() {
                    return Err(QueryError::InvalidPredicate(
                        "empty folder: predicate".into(),
                    ));
                }
                return Ok(QueryPredicate::Folder(format!("{norm}/")));
            }
            "prop" => {
                return parse_property_predicate(rest);
            }
            "links-to" => {
                let target = strip_wikilink_delims(rest);
                if target.is_empty() {
                    return Err(QueryError::InvalidPredicate(
                        "empty links-to: target".into(),
                    ));
                }
                return Ok(QueryPredicate::LinksTo(target));
            }
            "linked-from" => {
                let source = strip_wikilink_delims(rest);
                if source.is_empty() {
                    return Err(QueryError::InvalidPredicate(
                        "empty linked-from: target".into(),
                    ));
                }
                return Ok(QueryPredicate::LinkedFrom(source));
            }
            "title" => {
                let sub = rest.trim().to_lowercase();
                if sub.is_empty() {
                    return Err(QueryError::InvalidPredicate(
                        "empty title: predicate".into(),
                    ));
                }
                return Ok(QueryPredicate::Title(sub));
            }
            _ => {}
        }
    }

    let text = raw.trim().to_lowercase();
    if text.is_empty() {
        return Err(QueryError::InvalidPredicate("empty text token".into()));
    }
    Ok(QueryPredicate::Text(text))
}

fn parse_property_predicate(rest: &str) -> Result<QueryPredicate, QueryError> {
    if let Some((k, v)) = rest.split_once("!=") {
        let key = k.trim().to_lowercase();
        if key.is_empty() {
            return Err(QueryError::InvalidPredicate(
                "empty property key in prop:".into(),
            ));
        }
        return Ok(QueryPredicate::PropertyNe(key, v.trim().to_lowercase()));
    }
    if let Some((k, v)) = rest.split_once('=') {
        let key = k.trim().to_lowercase();
        if key.is_empty() {
            return Err(QueryError::InvalidPredicate(
                "empty property key in prop:".into(),
            ));
        }
        return Ok(QueryPredicate::PropertyEq(key, v.trim().to_lowercase()));
    }
    if let Some((k, v)) = rest.split_once('~') {
        let key = k.trim().to_lowercase();
        if key.is_empty() {
            return Err(QueryError::InvalidPredicate(
                "empty property key in prop:".into(),
            ));
        }
        return Ok(QueryPredicate::PropertyContains(
            key,
            v.trim().to_lowercase(),
        ));
    }
    Err(QueryError::InvalidPredicate(format!(
        "prop:`{rest}` must use `=`, `!=`, or `~`"
    )))
}

fn strip_wikilink_delims(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .unwrap_or(trimmed);
    inner.trim().to_string()
}

/// Parses a `notef-query` string into a validated [`ParsedQuery`] AST without panicking.
pub fn parse_query(input: &str) -> Result<ParsedQuery, QueryError> {
    let tokens = tokenize(input)?;
    let mut parser = Parser::new(&tokens);
    parser.parse_query()
}

enum CompiledExpr<'a> {
    Tag(Option<&'a HashSet<NoteId>>),
    Folder(String),
    PropertyEq(String, String),
    PropertyNe(String, String),
    PropertyContains(String, String),
    LinksTo {
        resolved: Option<NoteId>,
        unresolved_key: String,
    },
    LinkedFrom(Option<NoteId>),
    Title(String),
    Text(String),
    Not(Box<CompiledExpr<'a>>),
    And(Box<CompiledExpr<'a>>, Box<CompiledExpr<'a>>),
    Or(Box<CompiledExpr<'a>>, Box<CompiledExpr<'a>>),
}

fn compile_expr<'a>(index: &'a NoteIndex, expr: &QueryExpr) -> CompiledExpr<'a> {
    match expr {
        QueryExpr::Predicate(pred) => match pred {
            QueryPredicate::Tag(tag) => CompiledExpr::Tag(index.notes_with_tag(tag)),
            QueryPredicate::Folder(prefix) => CompiledExpr::Folder(prefix.clone()),
            QueryPredicate::PropertyEq(k, v) => CompiledExpr::PropertyEq(k.clone(), v.clone()),
            QueryPredicate::PropertyNe(k, v) => CompiledExpr::PropertyNe(k.clone(), v.clone()),
            QueryPredicate::PropertyContains(k, v) => {
                CompiledExpr::PropertyContains(k.clone(), v.clone())
            }
            QueryPredicate::LinksTo(target) => CompiledExpr::LinksTo {
                resolved: index.resolve_target(target),
                unresolved_key: normalize_target_key_for_query(target),
            },
            QueryPredicate::LinkedFrom(source) => {
                CompiledExpr::LinkedFrom(index.resolve_target(source))
            }
            QueryPredicate::Title(sub) => CompiledExpr::Title(sub.clone()),
            QueryPredicate::Text(sub) => CompiledExpr::Text(sub.clone()),
        },
        QueryExpr::Not(inner) => CompiledExpr::Not(Box::new(compile_expr(index, inner))),
        QueryExpr::And(lhs, rhs) => CompiledExpr::And(
            Box::new(compile_expr(index, lhs)),
            Box::new(compile_expr(index, rhs)),
        ),
        QueryExpr::Or(lhs, rhs) => CompiledExpr::Or(
            Box::new(compile_expr(index, lhs)),
            Box::new(compile_expr(index, rhs)),
        ),
    }
}

fn eval_compiled(index: &NoteIndex, expr: &CompiledExpr<'_>, rec: &NoteRecord) -> bool {
    match expr {
        CompiledExpr::Tag(set) => set.is_some_and(|notes| notes.contains(&rec.id)),
        CompiledExpr::Folder(prefix) => starts_with_ignore_ascii_or_unicode(&rec.rel_path, prefix),
        CompiledExpr::PropertyEq(key, val) => rec
            .properties
            .iter()
            .find(|(k, _)| k == key)
            .is_some_and(|(_, vals)| vals.iter().any(|v| v.to_lowercase() == *val)),
        CompiledExpr::PropertyNe(key, val) => rec
            .properties
            .iter()
            .find(|(k, _)| k == key)
            .is_some_and(|(_, vals)| !vals.iter().any(|v| v.to_lowercase() == *val)),
        CompiledExpr::PropertyContains(key, sub) => rec
            .properties
            .iter()
            .find(|(k, _)| k == key)
            .is_some_and(|(_, vals)| vals.iter().any(|v| v.to_lowercase().contains(sub))),
        CompiledExpr::LinksTo {
            resolved,
            unresolved_key,
        } => {
            if let Some(target_id) = resolved {
                index.resolved_targets_for(rec.id).contains(target_id)
            } else {
                !unresolved_key.is_empty()
                    && index
                        .unresolved_targets_for(rec.id)
                        .iter()
                        .any(|k| k == unresolved_key)
            }
        }
        CompiledExpr::LinkedFrom(source_id) => {
            source_id.is_some_and(|src| index.backlinks_for(rec.id).iter().any(|b| b.source == src))
        }
        CompiledExpr::Title(sub) => rec.title.to_lowercase().contains(sub),
        CompiledExpr::Text(sub) => {
            rec.title.to_lowercase().contains(sub) || rec.rel_path.to_lowercase().contains(sub)
        }
        CompiledExpr::Not(inner) => !eval_compiled(index, inner, rec),
        CompiledExpr::And(lhs, rhs) => {
            eval_compiled(index, lhs, rec) && eval_compiled(index, rhs, rec)
        }
        CompiledExpr::Or(lhs, rhs) => {
            eval_compiled(index, lhs, rec) || eval_compiled(index, rhs, rec)
        }
    }
}

fn starts_with_ignore_ascii_or_unicode(rel_path: &str, prefix_lower: &str) -> bool {
    if rel_path.is_ascii() && prefix_lower.is_ascii() {
        return rel_path
            .get(..prefix_lower.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix_lower));
    }
    rel_path.to_lowercase().starts_with(prefix_lower)
}

fn ends_with_md_ignore_case(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md")
}

fn normalize_target_key_for_query(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let cleaned = replaced.trim_start_matches("./");
    let no_ext = if ends_with_md_ignore_case(cleaned) {
        &cleaned[..cleaned.len() - 3]
    } else {
        cleaned
    };
    no_ext.to_lowercase()
}

/// Evaluates `query` in memory over `index` with zero disk I/O and zero panics.
pub fn evaluate_query(index: &NoteIndex, query: &str) -> Result<QueryResult, QueryError> {
    let started = Instant::now();
    let parsed = parse_query(query)?;
    let compiled = compile_expr(index, &parsed.expr);

    let mut rows = Vec::new();
    for rec in index.iter_notes() {
        if eval_compiled(index, &compiled, rec) {
            let folder = rec
                .rel_path
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .unwrap_or_default();
            rows.push(QueryResultRow {
                note_id: rec.id,
                rel_path: rec.rel_path.clone(),
                folder,
                title: rec.title.clone(),
                tags: rec.tags.clone(),
                backlink_count: index.backlinks_for(rec.id).len(),
                modified_ns: rec.modified_ns,
            });
        }
    }

    rows.sort_by(|a, b| {
        let primary = match parsed.sort_by {
            None => a.rel_path.cmp(&b.rel_path),
            Some((field, order)) => {
                let cmp = match field {
                    SortField::Title => a
                        .title
                        .to_lowercase()
                        .cmp(&b.title.to_lowercase())
                        .then_with(|| a.title.cmp(&b.title)),
                    SortField::Backlinks => a.backlink_count.cmp(&b.backlink_count),
                    SortField::Modified => a.modified_ns.cmp(&b.modified_ns),
                    SortField::Path => a.rel_path.cmp(&b.rel_path),
                };
                match order {
                    SortOrder::Asc => cmp,
                    SortOrder::Desc => cmp.reverse(),
                }
            }
        };
        primary.then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    let total_matched = rows.len();
    if let Some(limit) = parsed.limit {
        rows.truncate(limit);
    }

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    Ok(QueryResult {
        view: parsed.view,
        rows,
        total_matched,
        elapsed_us,
    })
}

/// Extracts all closed ```` ```notef-query ```` fenced code blocks in `markdown`.
///
/// Skips YAML frontmatter at byte 0, handles both `\r\n` and `\n`, and respects
/// CommonMark fence character/length rules so nested blocks inside outer fences
/// (such as ```` ````markdown ```` or `~~~~`) are ignored.
#[must_use]
pub fn extract_notef_query_blocks(markdown: &str) -> Vec<QueryBlockSpan> {
    let parsed = parse_markdown(markdown);
    let body_start = parsed.frontmatter.as_ref().map_or_else(
        || {
            if markdown.starts_with('\u{feff}') {
                '\u{feff}'.len_utf8()
            } else {
                0
            }
        },
        |fm| fm.span.end,
    );

    let mut blocks = Vec::new();
    let mut pos = body_start;
    let mut fence: Option<ActiveFence> = None;

    while pos < markdown.len() {
        let rest = &markdown[pos..];
        let (raw_len, next_pos) = match rest.find('\n') {
            Some(nl) => (nl, pos + nl + 1),
            None => (rest.len(), markdown.len()),
        };
        let clean_len = if raw_len > 0 && markdown.as_bytes()[pos + raw_len - 1] == b'\r' {
            raw_len - 1
        } else {
            raw_len
        };
        let line = &markdown[pos..pos + clean_len];

        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = if leading_spaces <= 3 {
            &line[leading_spaces..]
        } else {
            ""
        };

        if let Some(active) = fence {
            if leading_spaces <= 3 && is_closing_fence(trimmed, active.ch, active.len) {
                if active.is_notef_query {
                    let query_range = active.query_start..pos;
                    let query = markdown
                        .get(query_range.clone())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    blocks.push(QueryBlockSpan {
                        block_index: blocks.len(),
                        fence_range: active.fence_start..next_pos,
                        query_range,
                        query,
                    });
                }
                fence = None;
            }
            pos = next_pos;
            continue;
        }

        if leading_spaces <= 3 {
            if let Some((ch, len, info)) = parse_fence_opener(trimmed) {
                fence = Some(ActiveFence {
                    ch,
                    len,
                    fence_start: pos,
                    query_start: next_pos,
                    is_notef_query: info == "notef-query",
                });
            }
        }

        pos = next_pos;
    }

    blocks
}

#[derive(Clone, Copy)]
struct ActiveFence {
    ch: u8,
    len: usize,
    fence_start: usize,
    query_start: usize,
    is_notef_query: bool,
}

fn parse_fence_opener(trimmed: &str) -> Option<(u8, usize, &str)> {
    let ch = *trimmed.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    if ch == b'`' && info.contains('`') {
        return None;
    }
    Some((ch, len, info))
}

fn is_closing_fence(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sample_index() -> NoteIndex {
        let mut idx = NoteIndex::new();
        idx.upsert_note(
            "Rust-Core/engine.md",
            "---\nstatus: active\npriority: 1\nowners: [alice, bob]\ntags: [rust, perf]\n---\n# Rust Engine\nLinks [[parser]] and [[roadmap-2026]].\n",
            300,
        );
        idx.upsert_note(
            "Rust-Core/parser.md",
            "---\nstatus: done\npriority: 2\nowners: [alice]\ntags: [rust]\n---\n# Zero-Copy Parser\nBack to [[engine]].\n",
            200,
        );
        idx.upsert_note(
            "Architecture/graph.md",
            "---\nstatus: active\nnotes: \"Force directed layout\"\ntags: [perf]\n---\n# Graph Layout\nReferences [[Rust-Core/engine|Engine]].\n",
            500,
        );
        idx.upsert_note(
            "Daily/2026-01-01.md",
            "---\ntags: [daily, rust]\n---\n# Daily Log\nReviewed [[engine]].\n",
            100,
        );
        idx.upsert_note(
            "Notes/My Target Note.md",
            "---\nstatus: review\n---\n# My Target Note\nLinks to [[engine]].\n",
            400,
        );
        idx.upsert_note(
            "Notes/Caller.md",
            "# Caller\nLinks to [[My Target Note]] and [[Architecture/graph]].\n",
            350,
        );
        idx
    }

    #[test]
    fn parses_boolean_precedence_implicit_and_clauses() {
        let parsed = parse_query(
            "tag:#rust AND NOT folder:Daily/ OR prop:status=\"in progress\" SORT backlinks DESC LIMIT 10 VIEW list",
        )
        .expect("should parse");

        assert_eq!(
            parsed.expr,
            QueryExpr::Or(
                Box::new(QueryExpr::And(
                    Box::new(QueryExpr::Predicate(QueryPredicate::Tag(
                        "rust".to_string()
                    ))),
                    Box::new(QueryExpr::Not(Box::new(QueryExpr::Predicate(
                        QueryPredicate::Folder("daily/".to_string())
                    )))),
                )),
                Box::new(QueryExpr::Predicate(QueryPredicate::PropertyEq(
                    "status".to_string(),
                    "in progress".to_string()
                ))),
            )
        );
        assert_eq!(
            parsed.sort_by,
            Some((SortField::Backlinks, SortOrder::Desc))
        );
        assert_eq!(parsed.limit, Some(10));
        assert_eq!(parsed.view, QueryView::List);

        // Implicit AND between adjacent terms
        let implicit = parse_query("tag:rust folder:Rust-Core engine").expect("implicit AND");
        assert!(matches!(implicit.expr, QueryExpr::And(_, _)));
    }

    #[test]
    fn evaluates_tags_folders_properties_and_negation_semantics() {
        let idx = build_sample_index();

        let rust_non_daily =
            evaluate_query(&idx, "tag:#rust AND NOT folder:Daily/ SORT path ASC").expect("eval");
        let paths: Vec<&str> = rust_non_daily
            .rows
            .iter()
            .map(|r| r.rel_path.as_str())
            .collect();
        assert_eq!(paths, vec!["Rust-Core/engine.md", "Rust-Core/parser.md"]);

        // prop:status!=done requires key presence without matching value
        let ne_res = evaluate_query(&idx, "prop:status!=done SORT path ASC").expect("prop !=");
        let ne_paths: Vec<&str> = ne_res.rows.iter().map(|r| r.rel_path.as_str()).collect();
        assert_eq!(
            ne_paths,
            vec![
                "Architecture/graph.md",
                "Notes/My Target Note.md",
                "Rust-Core/engine.md"
            ]
        );

        // NOT prop:status=done includes notes lacking `status` key
        let not_eq_res =
            evaluate_query(&idx, "NOT prop:status=done SORT path ASC").expect("NOT prop =");
        assert!(not_eq_res
            .rows
            .iter()
            .any(|r| r.rel_path == "Daily/2026-01-01.md"));
        assert!(not_eq_res
            .rows
            .iter()
            .any(|r| r.rel_path == "Notes/Caller.md"));

        // prop:key~substring
        let contains_res = evaluate_query(&idx, "prop:notes~directed").expect("prop ~");
        assert_eq!(contains_res.rows.len(), 1);
        assert_eq!(contains_res.rows[0].rel_path, "Architecture/graph.md");
    }

    #[test]
    fn evaluates_wikilink_graph_predicates_with_spaces_and_unresolved_targets() {
        let idx = build_sample_index();

        // Resolved wikilink with spaces inside [[...]]
        let links_to_spaced =
            evaluate_query(&idx, "links-to:[[My Target Note]]").expect("links-to");
        assert_eq!(links_to_spaced.rows.len(), 1);
        assert_eq!(links_to_spaced.rows[0].rel_path, "Notes/Caller.md");

        // Unresolved wikilink target fallback
        let unresolved = evaluate_query(&idx, "links-to:[[roadmap-2026]]").expect("unresolved");
        assert_eq!(unresolved.rows.len(), 1);
        assert_eq!(unresolved.rows[0].rel_path, "Rust-Core/engine.md");

        // linked-from:[[Rust-Core/engine]] checks backlinks_for
        let from_engine =
            evaluate_query(&idx, "linked-from:[[Rust-Core/engine]]").expect("linked-from");
        assert_eq!(from_engine.rows.len(), 1);
        assert_eq!(from_engine.rows[0].rel_path, "Rust-Core/parser.md");
    }

    #[test]
    fn evaluates_sort_limit_total_matched_and_title_text_predicates() {
        let idx = build_sample_index();
        let res = evaluate_query(&idx, "links-to:[[engine]] SORT modified DESC LIMIT 2")
            .expect("sorted limited");
        assert_eq!(res.total_matched, 4);
        assert_eq!(res.rows.len(), 2);
        assert_eq!(res.rows[0].rel_path, "Architecture/graph.md");
        assert_eq!(res.rows[1].rel_path, "Notes/My Target Note.md");

        let title_res = evaluate_query(&idx, "title:\"Zero-Copy\"").expect("title");
        assert_eq!(title_res.rows.len(), 1);
        assert_eq!(title_res.rows[0].rel_path, "Rust-Core/parser.md");
    }

    #[test]
    fn rejects_malformed_and_pathological_queries_without_panic() {
        assert_eq!(parse_query("   "), Err(QueryError::EmptyQuery));
        assert_eq!(
            parse_query("title:\"unclosed"),
            Err(QueryError::UnclosedQuote)
        );
        assert_eq!(parse_query("(tag:rust"), Err(QueryError::UnclosedParen));
        assert_eq!(
            parse_query("tag:rust)"),
            Err(QueryError::UnexpectedClosingParen)
        );
        assert!(matches!(
            parse_query("tag:"),
            Err(QueryError::InvalidPredicate(_))
        ));
        assert!(matches!(
            parse_query("prop:status"),
            Err(QueryError::InvalidPredicate(_))
        ));
        assert!(matches!(
            parse_query("tag:rust LIMIT 0"),
            Err(QueryError::InvalidLimit(_))
        ));
        assert!(matches!(
            parse_query("tag:rust LIMIT 999999"),
            Err(QueryError::InvalidLimit(_))
        ));
        assert!(matches!(
            parse_query("tag:rust LIMIT abc"),
            Err(QueryError::InvalidLimit(_))
        ));
        assert!(matches!(
            parse_query("tag:rust SORT unknown"),
            Err(QueryError::InvalidClause(_))
        ));
        assert!(matches!(
            parse_query("tag:rust VIEW grid"),
            Err(QueryError::InvalidClause(_))
        ));
        assert!(matches!(
            parse_query("tag:rust LIMIT 5 extra"),
            Err(QueryError::TrailingTokens(_))
        ));

        let deep = format!("{}tag:rust{}", "(".repeat(70), ")".repeat(70));
        assert_eq!(parse_query(&deep), Err(QueryError::NestingTooDeep));

        let deep_not = format!("{}tag:rust", "NOT ".repeat(70));
        assert_eq!(parse_query(&deep_not), Err(QueryError::NestingTooDeep));
    }

    #[test]
    fn extracts_notef_query_blocks_with_frontmatter_crlf_and_nested_fences() {
        let md = concat!(
            "---\r\n",
            "title: Query Demo\r\n",
            "tags: [rust]\r\n",
            "---\r\n",
            "# Heading\r\n",
            "\r\n",
            "````markdown\r\n",
            "```notef-query\r\n",
            "tag:#ignored-nested\r\n",
            "```\r\n",
            "````\r\n",
            "\r\n",
            "~~~notef-query\r\n",
            "tag:#rust LIMIT 3\r\n",
            "~~~\r\n",
            "\r\n",
            "  ```notef-query\r\n",
            "  folder:Architecture/\r\n",
            "  ```\r\n",
            "\r\n",
            "```notef-query\r\n",
            "tag:#unclosed\r\n",
        );

        let spans = extract_notef_query_blocks(md);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].block_index, 0);
        assert_eq!(spans[0].query, "tag:#rust LIMIT 3");
        assert_eq!(spans[1].block_index, 1);
        assert_eq!(spans[1].query, "folder:Architecture/");
        assert!(md[spans[0].fence_range.clone()].starts_with("~~~notef-query"));
        assert!(md[spans[1].fence_range.clone()].starts_with("  ```notef-query"));
    }

    #[test]
    fn multibyte_utf8_wikilink_targets_do_not_panic_in_links_to_or_linked_from() {
        let mut idx = NoteIndex::new();
        idx.upsert_note(
            "source.md",
            "# Source\nSee [[a日本語]], [[αβ]], and [[🔥]].\n",
            10,
        );
        idx.upsert_note("notes/αβ.md", "# Alpha Beta\nBody\n", 20);

        // Unresolved multibyte targets where len - 3 lands inside a UTF-8 codepoint
        let res_jp = evaluate_query(&idx, "links-to:[[a日本語]]").expect("jp target");
        assert_eq!(res_jp.rows.len(), 1);
        assert_eq!(res_jp.rows[0].rel_path, "source.md");

        let res_emoji = evaluate_query(&idx, "links-to:[[🔥]]").expect("emoji target");
        assert_eq!(res_emoji.rows.len(), 1);
        assert_eq!(res_emoji.rows[0].rel_path, "source.md");

        let res_emoji_md =
            evaluate_query(&idx, "links-to:[[🔥.MD]]").expect("emoji target with .MD");
        assert_eq!(res_emoji_md.rows.len(), 1);
        assert_eq!(res_emoji_md.rows[0].rel_path, "source.md");

        // Resolved multibyte target
        let res_greek = evaluate_query(&idx, "links-to:[[αβ]]").expect("greek target");
        assert_eq!(res_greek.rows.len(), 1);
        assert_eq!(res_greek.rows[0].rel_path, "source.md");

        let back_greek = evaluate_query(&idx, "linked-from:[[source]]").expect("linked-from");
        assert_eq!(back_greek.rows.len(), 1);
        assert_eq!(back_greek.rows[0].rel_path, "notes/αβ.md");
    }
}
