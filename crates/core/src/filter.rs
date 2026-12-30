//! List filters: a documented subset of CEL, as AEP-160 asks, turned into a
//! parameterized SQL condition.
//!
//! Supported:
//! - Field paths (`total.amount`), string (`"..."` / `'...'`), number, `true`,
//!   `false` and `null` literals, and `timestamp("...")`.
//! - Comparisons: `==`, `!=`, `<`, `<=`, `>`, `>=` (at least one side must be a field).
//! - String/array methods: `field.contains(x)`, `field.startsWith("...")`,
//!   `field.endsWith("...")`.
//! - Membership (`in`): `field in ["a", "b"]`, `"tag" in tags`, `"key" in meta`.
//! - Field presence: `has(field)` / `has(nested.field)`.
//! - Boolean combinators: `&&`, `||`, `!`, and parentheses.
//!
//! Example: `merchant.startsWith("Cost") && status in ["open", "pending"] &&
//! has(total.amount) && "groceries" in tags &&
//! purchase_time >= timestamp("2026-01-01T00:00:00Z")`

use crate::db::SqlValue;

use crate::{timefmt, Error, Result};

const MAX_FILTER_TOKENS: usize = 2048;
const MAX_IN_LIST_ITEMS: usize = 512;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    Op(&'static str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if out.len() >= MAX_FILTER_TOKENS {
            return Err(Error::invalid("filter expression is too long"));
        }
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            out.push(Token::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Token::RParen);
            i += 1;
        } else if c == '[' {
            out.push(Token::LBracket);
            i += 1;
        } else if c == ']' {
            out.push(Token::RBracket);
            i += 1;
        } else if c == ',' {
            out.push(Token::Comma);
            i += 1;
        } else if c == '"' || c == '\'' {
            let quote = c;
            let mut s = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(Error::invalid("filter has an unterminated string")),
                    Some(&ch) if ch == quote => break,
                    Some('\\') => {
                        match chars.get(i + 1) {
                            Some(e @ ('"' | '\'' | '\\')) => s.push(*e),
                            _ => return Err(Error::invalid("filter has an unsupported escape")),
                        }
                        i += 2;
                        continue;
                    }
                    Some(&ch) => s.push(ch),
                }
                i += 1;
            }
            out.push(Token::Str(s));
            i += 1;
        } else if c.is_ascii_digit()
            || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit()))
        {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            let n = text
                .parse()
                .map_err(|_| Error::invalid(format!("filter has a bad number \"{text}\"")))?;
            out.push(Token::Num(n));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                i += 1;
            }
            out.push(Token::Ident(chars[start..i].iter().collect()));
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let op = ["==", "!=", "<=", ">=", "&&", "||"]
                .into_iter()
                .find(|o| *o == two);
            if let Some(op) = op {
                out.push(Token::Op(op));
                i += 2;
            } else if let Some(op) = ["<", ">", "!"].into_iter().find(|o| o.starts_with(c)) {
                out.push(Token::Op(op));
                i += 1;
            } else {
                return Err(Error::invalid(format!(
                    "filter has an unexpected character '{c}'"
                )));
            }
        }
    }
    Ok(out)
}

/// A literal value in a CEL filter expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Str(String),
    Num(f64),
    Bool(bool),
    /// Normalized canonical UTC RFC 3339 timestamp from `timestamp("...")`.
    Timestamp(String),
}

/// Supported comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    pub fn as_str(self) -> &'static str {
        match self {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        }
    }

    fn flip(self) -> Self {
        match self {
            CmpOp::Lt => CmpOp::Gt,
            CmpOp::Le => CmpOp::Ge,
            CmpOp::Gt => CmpOp::Lt,
            CmpOp::Ge => CmpOp::Le,
            other => other,
        }
    }

    fn sql_op(self) -> &'static str {
        match self {
            CmpOp::Eq => "=",
            CmpOp::Ne => "<>",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        }
    }
}

/// Supported method calls on fields (`field.contains(...)`, `field.startsWith(...)`, `field.endsWith(...)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodOp {
    Contains,
    StartsWith,
    EndsWith,
}

impl MethodOp {
    pub fn as_str(self) -> &'static str {
        match self {
            MethodOp::Contains => "contains",
            MethodOp::StartsWith => "startsWith",
            MethodOp::EndsWith => "endsWith",
        }
    }
}

/// One side of a comparison or argument to a method/`in` expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Field(String),
    Literal(Literal),
    Null,
}

/// Parsed CEL filter AST.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Cmp {
        left: Term,
        op: CmpOp,
        right: Term,
    },
    /// `has(field.path)` — true iff the field is present and non-null.
    Has(String),
    /// `field.contains(arg)`, `field.startsWith(arg)`, `field.endsWith(arg)`.
    Method {
        field: String,
        method: MethodOp,
        arg: Term,
    },
    /// `needle in [item1, item2, ...]`.
    InList {
        needle: Term,
        list: Vec<Term>,
    },
    /// `needle in array_or_map_field`.
    InField {
        needle: Term,
        field: String,
    },
}

/// Returns every field path referenced anywhere in `expr`.
pub fn referenced_fields(expr: &Expr) -> Vec<&str> {
    let mut out = Vec::new();
    collect_fields(expr, &mut out);
    out
}

fn collect_fields<'a>(expr: &'a Expr, out: &mut Vec<&'a str>) {
    match expr {
        Expr::Or(l, r) | Expr::And(l, r) => {
            collect_fields(l, out);
            collect_fields(r, out);
        }
        Expr::Not(inner) => collect_fields(inner, out),
        Expr::Cmp { left, right, .. } => {
            if let Term::Field(p) = left {
                out.push(p.as_str());
            }
            if let Term::Field(p) = right {
                out.push(p.as_str());
            }
        }
        Expr::Has(path) => out.push(path.as_str()),
        Expr::Method { field, arg, .. } => {
            out.push(field.as_str());
            if let Term::Field(p) = arg {
                out.push(p.as_str());
            }
        }
        Expr::InList { needle, list } => {
            if let Term::Field(p) = needle {
                out.push(p.as_str());
            }
            for item in list {
                if let Term::Field(p) = item {
                    out.push(p.as_str());
                }
            }
        }
        Expr::InField { needle, field } => {
            if let Term::Field(p) = needle {
                out.push(p.as_str());
            }
            out.push(field.as_str());
        }
    }
}

/// The SQL condition and its parameters, in order.
#[derive(Debug, Default)]
pub struct Condition {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

/// SQLite representation of a field path for richer operators (`has`, `contains`, `in`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldSql {
    /// A plain SQLite scalar column expression (e.g. `owner`, `path`, `id`, `NULLIF(parent, '')`).
    Column(String),
    /// A JSON document column + validated JSON path (e.g. `col = "data"`, `json_path = "$.total.amount"`).
    Json { col: String, json_path: String },
}

impl FieldSql {
    fn extract_expr(&self) -> String {
        match self {
            FieldSql::Column(c) => c.clone(),
            FieldSql::Json { col, json_path } => format!("json_extract({col}, '{json_path}')"),
        }
    }

    fn is_text_expr(&self) -> String {
        match self {
            FieldSql::Column(_) => "1".to_string(),
            FieldSql::Json { col, json_path } => format!("json_type({col}, '{json_path}') = 'text'"),
        }
    }
}

/// Maps a field path to the SQL expression that reads it.
pub trait FieldMap {
    fn column(&self, path: &str) -> Result<String>;

    /// Richer field mapping distinguishing plain SQLite scalar columns from JSON fields.
    /// Defaults to [`FieldSql::Column`] using [`FieldMap::column`].
    fn field_sql(&self, path: &str) -> Result<FieldSql> {
        Ok(FieldSql::Column(self.column(path)?))
    }
}

/// Reads a field value from an in-memory record or JSON snapshot.
pub trait FieldLookup {
    fn lookup(&self, path: &str) -> Option<std::borrow::Cow<'_, serde_json::Value>>;
}

impl FieldLookup for serde_json::Value {
    fn lookup(&self, path: &str) -> Option<std::borrow::Cow<'_, serde_json::Value>> {
        let mut cur = self;
        for seg in path.split('.') {
            cur = cur.as_object()?.get(seg)?;
        }
        if cur.is_null() {
            None
        } else {
            Some(std::borrow::Cow::Borrowed(cur))
        }
    }
}

impl FieldLookup for crate::Resource {
    fn lookup(&self, path: &str) -> Option<std::borrow::Cow<'_, serde_json::Value>> {
        use serde_json::Value;
        use std::borrow::Cow;
        match path {
            "id" => Some(Cow::Owned(Value::String(self.id.clone()))),
            "owner" => Some(Cow::Owned(Value::String(self.owner.clone()))),
            "created_by" => self
                .created_by
                .as_ref()
                .map(|c| Cow::Owned(Value::String(c.clone()))),
            "create_time" => Some(Cow::Owned(Value::String(self.create_time.clone()))),
            "update_time" => Some(Cow::Owned(Value::String(self.update_time.clone()))),
            "delete_time" => self
                .delete_time
                .as_ref()
                .map(|t| Cow::Owned(Value::String(t.clone()))),
            "path" => Some(Cow::Owned(Value::String(self.path()))),
            "parent" => {
                if self.parent.is_empty() {
                    None
                } else {
                    Some(Cow::Owned(Value::String(self.parent.clone())))
                }
            }
            "etag" => Some(Cow::Owned(Value::String(self.etag()))),
            _ => {
                let mut parts = path.split('.');
                let first = parts.next()?;
                let mut cur = self.data.get(first)?;
                for seg in parts {
                    cur = cur.as_object()?.get(seg)?;
                }
                if cur.is_null() {
                    None
                } else {
                    Some(Cow::Borrowed(cur))
                }
            }
        }
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

/// Parses a CEL filter string into an AST. Returns `Ok(None)` for empty/whitespace input.
pub fn parse(filter: &str) -> Result<Option<Expr>> {
    let tokens = tokenize(filter)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut p = Parser { tokens, pos: 0 };
    let expr = p.or()?;
    if p.pos != p.tokens.len() {
        return Err(Error::invalid("filter has extra text at the end"));
    }
    Ok(Some(expr))
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn or(&mut self) -> Result<Expr> {
        let mut left = self.and()?;
        while self.peek() == Some(&Token::Op("||")) {
            self.pos += 1;
            left = Expr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr> {
        let mut left = self.unary()?;
        while self.peek() == Some(&Token::Op("&&")) {
            self.pos += 1;
            left = Expr::And(Box::new(left), Box::new(self.unary()?));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        if self.peek() == Some(&Token::Op("!")) {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        if self.peek() == Some(&Token::LParen) {
            self.pos += 1;
            let inner = self.or()?;
            if self.next() != Some(Token::RParen) {
                return Err(Error::invalid("filter is missing a closing parenthesis"));
            }
            return Ok(inner);
        }
        self.primary()
    }

    fn term(&mut self) -> Result<Term> {
        match self.next() {
            Some(Token::Str(s)) => Ok(Term::Literal(Literal::Str(s))),
            Some(Token::Num(n)) => Ok(Term::Literal(Literal::Num(n))),
            Some(Token::Ident(id)) => match id.as_str() {
                "true" => Ok(Term::Literal(Literal::Bool(true))),
                "false" => Ok(Term::Literal(Literal::Bool(false))),
                "null" => Ok(Term::Null),
                "in" => Err(Error::invalid("unexpected keyword \"in\" in filter")),
                "timestamp" => {
                    let arg = match (self.next(), self.next(), self.next()) {
                        (Some(Token::LParen), Some(Token::Str(s)), Some(Token::RParen)) => s,
                        _ => return Err(Error::invalid("timestamp() takes one string argument")),
                    };
                    Ok(Term::Literal(Literal::Timestamp(timefmt::normalize(&arg)?)))
                }
                _ => {
                    check_path(&id)?;
                    Ok(Term::Field(id))
                }
            },
            _ => Err(Error::invalid("filter expected a field or a value")),
        }
    }

    fn parse_list(&mut self) -> Result<Vec<Term>> {
        if self.next() != Some(Token::LBracket) {
            return Err(Error::invalid("expected '[' to start list literal"));
        }
        let mut items = Vec::new();
        if self.peek() != Some(&Token::RBracket) {
            loop {
                if items.len() >= MAX_IN_LIST_ITEMS {
                    return Err(Error::invalid(format!(
                        "filter list literal exceeds maximum of {MAX_IN_LIST_ITEMS} items"
                    )));
                }
                items.push(self.term()?);
                match self.peek() {
                    Some(Token::Comma) => {
                        self.pos += 1;
                        if self.peek() == Some(&Token::RBracket) {
                            break;
                        }
                    }
                    Some(Token::RBracket) => break,
                    _ => return Err(Error::invalid("expected ',' or ']' in list literal")),
                }
            }
        }
        if self.next() != Some(Token::RBracket) {
            return Err(Error::invalid("filter is missing closing ']'"));
        }
        Ok(items)
    }

    fn primary(&mut self) -> Result<Expr> {
        // Function macro (`has(field.path)`) or method call (`field.contains(...)`, `field.startsWith(...)`, `field.endsWith(...)`).
        if let Some(Token::Ident(ident)) = self.peek().cloned() {
            if self.tokens.get(self.pos + 1) == Some(&Token::LParen) && ident != "timestamp" {
                if ident == "has" {
                    self.pos += 2; // consume `has` and `(`
                    let path = match self.next() {
                        Some(Token::Ident(p))
                            if !matches!(p.as_str(), "true" | "false" | "null" | "in" | "timestamp") =>
                        {
                            check_path(&p)?;
                            p
                        }
                        _ => return Err(Error::invalid("has() takes one field path argument")),
                    };
                    if self.next() != Some(Token::RParen) {
                        return Err(Error::invalid("has() is missing a closing ')'"));
                    }
                    return Ok(Expr::Has(path));
                }

                let Some((field, method_name)) = ident.rsplit_once('.') else {
                    return Err(Error::invalid(format!(
                        "unsupported filter function \"{ident}\" (supported: has, timestamp)"
                    )));
                };
                let method = match method_name {
                    "contains" => MethodOp::Contains,
                    "startsWith" => MethodOp::StartsWith,
                    "endsWith" => MethodOp::EndsWith,
                    _ => {
                        return Err(Error::invalid(format!(
                            "unsupported filter method \"{method_name}\" (supported: contains, startsWith, endsWith)"
                        )));
                    }
                };
                check_path(field)?;
                self.pos += 2; // consume `field.method` and `(`
                let arg = self.term()?;
                if self.next() != Some(Token::RParen) {
                    return Err(Error::invalid(format!(
                        "{}() is missing a closing ')'",
                        method.as_str()
                    )));
                }
                match method {
                    MethodOp::StartsWith | MethodOp::EndsWith => match &arg {
                        Term::Literal(Literal::Str(_)) | Term::Field(_) => {}
                        _ => {
                            return Err(Error::invalid(format!(
                                "{}() requires a string argument",
                                method.as_str()
                            )));
                        }
                    },
                    MethodOp::Contains => {
                        if matches!(arg, Term::Null) {
                            return Err(Error::invalid("contains() argument cannot be null"));
                        }
                    }
                }
                return Ok(Expr::Method {
                    field: field.to_string(),
                    method,
                    arg,
                });
            }
        }

        let left = self.term()?;

        // Membership operator: `field in [a, b]` or `val in array_or_object_field`.
        if matches!(self.peek(), Some(Token::Ident(s)) if s == "in") {
            self.pos += 1;
            if self.peek() == Some(&Token::LBracket) {
                let list = self.parse_list()?;
                let has_field = matches!(left, Term::Field(_))
                    || list.iter().any(|t| matches!(t, Term::Field(_)));
                if !has_field {
                    return Err(Error::invalid(
                        "each 'in' check needs a field on at least one side",
                    ));
                }
                return Ok(Expr::InList { needle: left, list });
            }
            if matches!(left, Term::Null) {
                return Err(Error::invalid(
                    "left-hand side of 'in <field>' cannot be null",
                ));
            }
            let right = self.term()?;
            let Term::Field(field) = right else {
                return Err(Error::invalid(
                    "right-hand side of 'in' must be a list literal [...] or a field path",
                ));
            };
            return Ok(Expr::InField {
                needle: left,
                field,
            });
        }

        let op = match self.next() {
            Some(Token::Op("==")) => CmpOp::Eq,
            Some(Token::Op("!=")) => CmpOp::Ne,
            Some(Token::Op("<")) => CmpOp::Lt,
            Some(Token::Op("<=")) => CmpOp::Le,
            Some(Token::Op(">")) => CmpOp::Gt,
            Some(Token::Op(">=")) => CmpOp::Ge,
            _ => {
                return Err(Error::invalid(
                    "filter expected a comparison like ==, <, >=, or 'in'",
                ))
            }
        };
        let right = self.term()?;
        let has_field = matches!(left, Term::Field(_)) || matches!(right, Term::Field(_));
        if !has_field {
            return Err(Error::invalid("each comparison needs a field on one side"));
        }
        if (matches!(left, Term::Null) || matches!(right, Term::Null))
            && !matches!(op, CmpOp::Eq | CmpOp::Ne)
        {
            return Err(Error::invalid("null can only be compared with == or !="));
        }
        Ok(Expr::Cmp { left, op, right })
    }
}

pub fn compile<M: FieldMap>(filter: &str, map: &M) -> Result<Condition> {
    let Some(expr) = parse(filter)? else {
        return Ok(Condition::default());
    };
    let mut params = Vec::new();
    let sql = compile_expr(&expr, map, &mut params)?;
    Ok(Condition { sql, params })
}

fn literal_to_sql(lit: &Literal) -> SqlValue {
    match lit {
        Literal::Str(s) | Literal::Timestamp(s) => SqlValue::Text(s.clone()),
        Literal::Num(n) => SqlValue::Real(*n),
        Literal::Bool(b) => SqlValue::Integer(i64::from(*b)),
    }
}

fn json_each_literal_pred(lit: &Literal, params: &mut Vec<SqlValue>) -> String {
    match lit {
        Literal::Str(s) | Literal::Timestamp(s) => {
            params.push(SqlValue::Text(s.clone()));
            "json_each.type = 'text' AND json_each.value = ?".to_string()
        }
        Literal::Num(n) => {
            params.push(SqlValue::Real(*n));
            "json_each.type IN ('integer', 'real') AND json_each.value = ?".to_string()
        }
        Literal::Bool(true) => "json_each.type = 'true'".to_string(),
        Literal::Bool(false) => "json_each.type = 'false'".to_string(),
    }
}

fn json_each_field_pred(other: &FieldSql) -> String {
    match other {
        FieldSql::Column(c) => format!("json_each.type = 'text' AND json_each.value = {c}"),
        FieldSql::Json { col, json_path } => format!(
            "((json_type({col}, '{json_path}') IN ('integer', 'real') AND json_each.type IN ('integer', 'real') AND json_each.value = json_extract({col}, '{json_path}')) OR (json_type({col}, '{json_path}') = json_each.type AND json_each.value = json_extract({col}, '{json_path}')))"
        ),
    }
}

fn compile_expr<M: FieldMap>(expr: &Expr, map: &M, params: &mut Vec<SqlValue>) -> Result<String> {
    match expr {
        Expr::Or(l, r) => Ok(format!(
            "({} OR {})",
            compile_expr(l, map, params)?,
            compile_expr(r, map, params)?
        )),
        Expr::And(l, r) => Ok(format!(
            "({} AND {})",
            compile_expr(l, map, params)?,
            compile_expr(r, map, params)?
        )),
        Expr::Not(inner) => Ok(format!("(NOT {})", compile_expr(inner, map, params)?)),
        Expr::Cmp { left, op, right } => {
            let (field_path, other, op) = match (left, right) {
                (Term::Field(f), other) => (f.as_str(), other, *op),
                (other, Term::Field(f)) => (f.as_str(), other, op.flip()),
                _ => return Err(Error::invalid("each comparison needs a field on one side")),
            };
            let field = map.column(field_path)?;
            match other {
                Term::Null => match op {
                    CmpOp::Eq => Ok(format!("{field} IS NULL")),
                    CmpOp::Ne => Ok(format!("{field} IS NOT NULL")),
                    _ => Err(Error::invalid("null can only be compared with == or !=")),
                },
                Term::Field(other_path) => {
                    let other_col = map.column(other_path)?;
                    Ok(format!("{field} {} {other_col}", op.sql_op()))
                }
                Term::Literal(lit) => {
                    params.push(literal_to_sql(lit));
                    Ok(format!("{field} {} ?", op.sql_op()))
                }
            }
        }
        Expr::Has(path) => {
            let field = map.column(path)?;
            Ok(format!("({field} IS NOT NULL)"))
        }
        Expr::Method { field, method, arg } => {
            let lhs = map.field_sql(field)?;
            match method {
                MethodOp::StartsWith => compile_starts_with(&lhs, arg, map, params),
                MethodOp::EndsWith => compile_ends_with(&lhs, arg, map, params),
                MethodOp::Contains => compile_contains(&lhs, arg, map, params),
            }
        }
        Expr::InList { needle, list } => compile_in_list(needle, list, map, params),
        Expr::InField { needle, field } => {
            let rhs = map.field_sql(field)?;
            compile_in_field(needle, &rhs, map, params)
        }
    }
}

fn compile_starts_with<M: FieldMap>(
    lhs: &FieldSql,
    arg: &Term,
    map: &M,
    params: &mut Vec<SqlValue>,
) -> Result<String> {
    match arg {
        Term::Literal(Literal::Str(s)) => {
            let n = s.chars().count() as i64;
            match lhs {
                FieldSql::Column(col) => {
                    if s.is_empty() {
                        Ok(format!("(CASE WHEN {col} IS NULL THEN NULL ELSE 1 END)"))
                    } else {
                        params.push(SqlValue::Integer(n));
                        params.push(SqlValue::Text(s.clone()));
                        Ok(format!("(substr({col}, 1, ?) = ?)"))
                    }
                }
                FieldSql::Json { col, json_path } => {
                    if s.is_empty() {
                        Ok(format!(
                            "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' THEN 1 ELSE 0 END)"
                        ))
                    } else {
                        params.push(SqlValue::Integer(n));
                        params.push(SqlValue::Text(s.clone()));
                        Ok(format!(
                            "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' THEN substr(json_extract({col}, '{json_path}'), 1, ?) = ? ELSE 0 END)"
                        ))
                    }
                }
            }
        }
        Term::Field(other_path) => {
            let rhs = map.field_sql(other_path)?;
            let lhs_expr = lhs.extract_expr();
            let rhs_expr = rhs.extract_expr();
            let lhs_text = lhs.is_text_expr();
            let rhs_text = rhs.is_text_expr();
            Ok(format!(
                "(CASE WHEN ({lhs_expr}) IS NULL OR ({rhs_expr}) IS NULL THEN NULL WHEN ({lhs_text}) AND ({rhs_text}) THEN substr({lhs_expr}, 1, length({rhs_expr})) = {rhs_expr} ELSE 0 END)"
            ))
        }
        _ => Err(Error::invalid("startsWith() requires a string argument")),
    }
}

fn compile_ends_with<M: FieldMap>(
    lhs: &FieldSql,
    arg: &Term,
    map: &M,
    params: &mut Vec<SqlValue>,
) -> Result<String> {
    match arg {
        Term::Literal(Literal::Str(s)) => {
            let n = s.chars().count() as i64;
            match lhs {
                FieldSql::Column(col) => {
                    if s.is_empty() {
                        Ok(format!("(CASE WHEN {col} IS NULL THEN NULL ELSE 1 END)"))
                    } else {
                        params.push(SqlValue::Integer(-n));
                        params.push(SqlValue::Text(s.clone()));
                        Ok(format!("(substr({col}, ?) = ?)"))
                    }
                }
                FieldSql::Json { col, json_path } => {
                    if s.is_empty() {
                        Ok(format!(
                            "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' THEN 1 ELSE 0 END)"
                        ))
                    } else {
                        params.push(SqlValue::Integer(-n));
                        params.push(SqlValue::Text(s.clone()));
                        Ok(format!(
                            "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' THEN substr(json_extract({col}, '{json_path}'), ?) = ? ELSE 0 END)"
                        ))
                    }
                }
            }
        }
        Term::Field(other_path) => {
            let rhs = map.field_sql(other_path)?;
            let lhs_expr = lhs.extract_expr();
            let rhs_expr = rhs.extract_expr();
            let lhs_text = lhs.is_text_expr();
            let rhs_text = rhs.is_text_expr();
            Ok(format!(
                "(CASE WHEN ({lhs_expr}) IS NULL OR ({rhs_expr}) IS NULL THEN NULL WHEN ({lhs_text}) AND ({rhs_text}) THEN ({rhs_expr} = '' OR substr({lhs_expr}, -length({rhs_expr})) = {rhs_expr}) ELSE 0 END)"
            ))
        }
        _ => Err(Error::invalid("endsWith() requires a string argument")),
    }
}

fn compile_contains<M: FieldMap>(
    lhs: &FieldSql,
    arg: &Term,
    map: &M,
    params: &mut Vec<SqlValue>,
) -> Result<String> {
    match (lhs, arg) {
        (FieldSql::Column(col), Term::Literal(Literal::Str(s) | Literal::Timestamp(s))) => {
            params.push(SqlValue::Text(s.clone()));
            Ok(format!("(instr({col}, ?) > 0)"))
        }
        (FieldSql::Column(col), Term::Literal(Literal::Num(_) | Literal::Bool(_))) => {
            Ok(format!("(CASE WHEN {col} IS NULL THEN NULL ELSE 0 END)"))
        }
        (FieldSql::Column(col), Term::Field(other_path)) => {
            let rhs = map.field_sql(other_path)?;
            let rhs_expr = rhs.extract_expr();
            let rhs_text = rhs.is_text_expr();
            Ok(format!(
                "(CASE WHEN {col} IS NULL OR ({rhs_expr}) IS NULL THEN NULL WHEN ({rhs_text}) THEN instr({col}, {rhs_expr}) > 0 ELSE 0 END)"
            ))
        }
        (
            FieldSql::Json { col, json_path },
            Term::Literal(lit @ (Literal::Str(s) | Literal::Timestamp(s))),
        ) => {
            params.push(SqlValue::Text(s.clone()));
            let elem_pred = json_each_literal_pred(lit, params);
            Ok(format!(
                "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' THEN instr(json_extract({col}, '{json_path}'), ?) > 0 WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) ELSE 0 END)"
            ))
        }
        (FieldSql::Json { col, json_path }, Term::Literal(lit @ (Literal::Num(_) | Literal::Bool(_)))) => {
            let elem_pred = json_each_literal_pred(lit, params);
            Ok(format!(
                "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) ELSE 0 END)"
            ))
        }
        (FieldSql::Json { col, json_path }, Term::Field(other_path)) => {
            let rhs = map.field_sql(other_path)?;
            let rhs_expr = rhs.extract_expr();
            let rhs_text = rhs.is_text_expr();
            let elem_pred = json_each_field_pred(&rhs);
            Ok(format!(
                "(CASE WHEN json_extract({col}, '{json_path}') IS NULL OR ({rhs_expr}) IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'text' AND ({rhs_text}) THEN instr(json_extract({col}, '{json_path}'), {rhs_expr}) > 0 WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) ELSE 0 END)"
            ))
        }
        (_, Term::Null) => Err(Error::invalid("contains() argument cannot be null")),
    }
}

fn compile_in_list<M: FieldMap>(
    needle: &Term,
    list: &[Term],
    map: &M,
    params: &mut Vec<SqlValue>,
) -> Result<String> {
    if list.is_empty() {
        // Still validate field path(s) even when the list is empty.
        if let Term::Field(f) = needle {
            let _ = map.column(f)?;
        }
        return Ok("0".to_string());
    }

    match needle {
        Term::Field(f) => {
            let col = map.column(f)?;
            let mut has_null = false;
            let mut placeholders = Vec::with_capacity(list.len());
            for item in list {
                match item {
                    Term::Null => has_null = true,
                    Term::Literal(lit) => {
                        params.push(literal_to_sql(lit));
                        placeholders.push("?".to_string());
                    }
                    Term::Field(other) => {
                        placeholders.push(map.column(other)?);
                    }
                }
            }
            if has_null && placeholders.is_empty() {
                Ok(format!("({col} IS NULL)"))
            } else if has_null {
                Ok(format!(
                    "({col} IS NULL OR {col} IN ({}))",
                    placeholders.join(", ")
                ))
            } else {
                Ok(format!("({col} IN ({}))", placeholders.join(", ")))
            }
        }
        Term::Literal(lit) => {
            let mut exprs = Vec::with_capacity(list.len());
            params.push(literal_to_sql(lit));
            for item in list {
                match item {
                    Term::Null => exprs.push("NULL".to_string()),
                    Term::Literal(l) => {
                        params.push(literal_to_sql(l));
                        exprs.push("?".to_string());
                    }
                    Term::Field(other) => {
                        exprs.push(map.column(other)?);
                    }
                }
            }
            Ok(format!("(? IN ({}))", exprs.join(", ")))
        }
        Term::Null => {
            let mut null_checks = Vec::new();
            for item in list {
                match item {
                    Term::Null => return Ok("1".to_string()),
                    Term::Field(other) => {
                        let col = map.column(other)?;
                        null_checks.push(format!("{col} IS NULL"));
                    }
                    Term::Literal(_) => {}
                }
            }
            if null_checks.is_empty() {
                Ok("0".to_string())
            } else {
                Ok(format!("({})", null_checks.join(" OR ")))
            }
        }
    }
}

fn compile_in_field<M: FieldMap>(
    needle: &Term,
    rhs: &FieldSql,
    map: &M,
    params: &mut Vec<SqlValue>,
) -> Result<String> {
    match rhs {
        FieldSql::Column(col) => {
            // Plain scalar columns are strings, never arrays or maps.
            if let Term::Field(other) = needle {
                let other_col = map.column(other)?;
                return Ok(format!(
                    "(CASE WHEN {col} IS NULL OR {other_col} IS NULL THEN NULL ELSE 0 END)"
                ));
            }
            Ok(format!("(CASE WHEN {col} IS NULL THEN NULL ELSE 0 END)"))
        }
        FieldSql::Json { col, json_path } => match needle {
            Term::Literal(lit @ (Literal::Str(s) | Literal::Timestamp(s))) => {
                let elem_pred = json_each_literal_pred(lit, params);
                params.push(SqlValue::Text(s.clone()));
                Ok(format!(
                    "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) WHEN json_type({col}, '{json_path}') = 'object' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE json_each.key = ?) ELSE 0 END)"
                ))
            }
            Term::Literal(lit @ (Literal::Num(_) | Literal::Bool(_))) => {
                let elem_pred = json_each_literal_pred(lit, params);
                Ok(format!(
                    "(CASE WHEN json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) ELSE 0 END)"
                ))
            }
            Term::Field(other_path) => {
                let lhs = map.field_sql(other_path)?;
                let lhs_expr = lhs.extract_expr();
                let lhs_text = lhs.is_text_expr();
                let elem_pred = json_each_field_pred(&lhs);
                Ok(format!(
                    "(CASE WHEN ({lhs_expr}) IS NULL OR json_extract({col}, '{json_path}') IS NULL THEN NULL WHEN json_type({col}, '{json_path}') = 'array' THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE {elem_pred}) WHEN json_type({col}, '{json_path}') = 'object' AND ({lhs_text}) THEN EXISTS (SELECT 1 FROM json_each({col}, '{json_path}') WHERE json_each.key = {lhs_expr}) ELSE 0 END)"
                ))
            }
            Term::Null => Err(Error::invalid(
                "left-hand side of 'in <field>' cannot be null",
            )),
        },
    }
}

/// Rewrites every field identifier in a CEL filter AST using `map_field` and
/// formats the result back into canonical CEL syntax. String literals,
/// operators, numbers, booleans, `null`, and `timestamp(...)` are never altered.
pub fn rewrite<F>(filter: &str, mut map_field: F) -> Result<String>
where
    F: FnMut(&str) -> Result<String>,
{
    let Some(mut expr) = parse(filter)? else {
        return Ok(String::new());
    };
    rewrite_expr(&mut expr, &mut map_field)?;
    Ok(format_expr(&expr))
}

fn rewrite_term<F>(term: &mut Term, map_field: &mut F) -> Result<()>
where
    F: FnMut(&str) -> Result<String>,
{
    if let Term::Field(path) = term {
        let mapped = map_field(path)?;
        check_path(&mapped)?;
        *path = mapped;
    }
    Ok(())
}

fn rewrite_expr<F>(expr: &mut Expr, map_field: &mut F) -> Result<()>
where
    F: FnMut(&str) -> Result<String>,
{
    match expr {
        Expr::Or(l, r) | Expr::And(l, r) => {
            rewrite_expr(l, map_field)?;
            rewrite_expr(r, map_field)?;
        }
        Expr::Not(inner) => rewrite_expr(inner, map_field)?,
        Expr::Cmp { left, right, .. } => {
            rewrite_term(left, map_field)?;
            rewrite_term(right, map_field)?;
        }
        Expr::Has(path) => {
            let mapped = map_field(path)?;
            check_path(&mapped)?;
            *path = mapped;
        }
        Expr::Method { field, arg, .. } => {
            let mapped = map_field(field)?;
            check_path(&mapped)?;
            *field = mapped;
            rewrite_term(arg, map_field)?;
        }
        Expr::InList { needle, list } => {
            rewrite_term(needle, map_field)?;
            for item in list {
                rewrite_term(item, map_field)?;
            }
        }
        Expr::InField { needle, field } => {
            rewrite_term(needle, map_field)?;
            let mapped = map_field(field)?;
            check_path(&mapped)?;
            *field = mapped;
        }
    }
    Ok(())
}

fn escape_cel_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_term(term: &Term) -> String {
    match term {
        Term::Field(p) => p.clone(),
        Term::Null => "null".to_string(),
        Term::Literal(Literal::Bool(true)) => "true".to_string(),
        Term::Literal(Literal::Bool(false)) => "false".to_string(),
        Term::Literal(Literal::Str(s)) => escape_cel_string(s),
        Term::Literal(Literal::Num(n)) => n.to_string(),
        Term::Literal(Literal::Timestamp(ts)) => format!("timestamp({})", escape_cel_string(ts)),
    }
}

/// Formats a parsed CEL expression back into a valid CEL string.
pub fn format_expr(expr: &Expr) -> String {
    match expr {
        Expr::Or(l, r) => format!("({} || {})", format_expr(l), format_expr(r)),
        Expr::And(l, r) => format!("({} && {})", format_expr(l), format_expr(r)),
        Expr::Not(inner) => format!("!({})", format_expr(inner)),
        Expr::Cmp { left, op, right } => {
            format!("{} {} {}", format_term(left), op.as_str(), format_term(right))
        }
        Expr::Has(path) => format!("has({path})"),
        Expr::Method { field, method, arg } => {
            format!("{field}.{}({})", method.as_str(), format_term(arg))
        }
        Expr::InList { needle, list } => {
            let items: Vec<String> = list.iter().map(format_term).collect();
            format!("{} in [{}]", format_term(needle), items.join(", "))
        }
        Expr::InField { needle, field } => format!("{} in {field}", format_term(needle)),
    }
}

/// Evaluates a parsed CEL expression against an in-memory record or JSON
/// snapshot using 3-valued logic matching SQLite `WHERE` semantics.
pub fn eval<L: FieldLookup>(expr: &Expr, doc: &L) -> bool {
    eval_tri(expr, doc) == Some(true)
}

/// Parses and evaluates a CEL filter string against an in-memory record or
/// JSON snapshot. Empty/whitespace filters match everything.
pub fn eval_str<L: FieldLookup>(filter: &str, doc: &L) -> Result<bool> {
    let Some(expr) = parse(filter)? else {
        return Ok(true);
    };
    Ok(eval(&expr, doc))
}

#[derive(Debug, Clone)]
enum EvalVal {
    Str(String),
    Num(f64),
    Bool(bool),
}

fn json_to_eval_val(v: &serde_json::Value) -> Option<EvalVal> {
    match v {
        serde_json::Value::String(s) => Some(EvalVal::Str(s.clone())),
        serde_json::Value::Number(n) => n.as_f64().map(EvalVal::Num),
        serde_json::Value::Bool(b) => Some(EvalVal::Bool(*b)),
        _ => None,
    }
}

fn resolve_term<L: FieldLookup>(term: &Term, doc: &L) -> Option<EvalVal> {
    match term {
        Term::Null => None,
        Term::Literal(Literal::Str(s) | Literal::Timestamp(s)) => Some(EvalVal::Str(s.clone())),
        Term::Literal(Literal::Num(n)) => Some(EvalVal::Num(*n)),
        Term::Literal(Literal::Bool(b)) => Some(EvalVal::Bool(*b)),
        Term::Field(path) => doc.lookup(path).and_then(|v| json_to_eval_val(v.as_ref())),
    }
}

fn resolve_term_json<'a, L: FieldLookup>(
    term: &Term,
    doc: &'a L,
) -> Option<std::borrow::Cow<'a, serde_json::Value>> {
    use serde_json::Value;
    use std::borrow::Cow;
    match term {
        Term::Null => None,
        Term::Literal(Literal::Str(s) | Literal::Timestamp(s)) => {
            Some(Cow::Owned(Value::String(s.clone())))
        }
        Term::Literal(Literal::Num(n)) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .map(Cow::Owned),
        Term::Literal(Literal::Bool(b)) => Some(Cow::Owned(Value::Bool(*b))),
        Term::Field(path) => doc.lookup(path),
    }
}

/// Strict JSON-typed equality matching SQLite `json_each.type` checks (does not conflate bool with number).
fn json_values_match(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => {
            x.as_f64().is_some() && x.as_f64() == y.as_f64()
        }
        (Value::Bool(x), Value::Bool(y)) => x == y,
        _ => false,
    }
}

fn compare_eval_vals(left: &EvalVal, op: CmpOp, right: &EvalVal) -> Option<bool> {
    use std::cmp::Ordering;
    let ord = match (left, right) {
        (EvalVal::Str(a), EvalVal::Str(b)) => Some(a.cmp(b)),
        (EvalVal::Num(a), EvalVal::Num(b)) => a.partial_cmp(b),
        (EvalVal::Bool(a), EvalVal::Bool(b)) => Some(a.cmp(b)),
        // Match SQLite json_extract where booleans compare as 0/1 against numbers.
        (EvalVal::Bool(a), EvalVal::Num(b)) => f64::from(u8::from(*a)).partial_cmp(b),
        (EvalVal::Num(a), EvalVal::Bool(b)) => a.partial_cmp(&f64::from(u8::from(*b))),
        // Different storage classes (number/bool vs string): never equal.
        _ => match op {
            CmpOp::Eq => return Some(false),
            CmpOp::Ne => return Some(true),
            _ => return Some(false),
        },
    }?;
    Some(match op {
        CmpOp::Eq => ord == Ordering::Equal,
        CmpOp::Ne => ord != Ordering::Equal,
        CmpOp::Lt => ord == Ordering::Less,
        CmpOp::Le => ord != Ordering::Greater,
        CmpOp::Gt => ord == Ordering::Greater,
        CmpOp::Ge => ord != Ordering::Less,
    })
}

fn eval_tri<L: FieldLookup>(expr: &Expr, doc: &L) -> Option<bool> {
    match expr {
        Expr::Not(inner) => eval_tri(inner, doc).map(|b| !b),
        Expr::And(l, r) => match (eval_tri(l, doc), eval_tri(r, doc)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        },
        Expr::Or(l, r) => match (eval_tri(l, doc), eval_tri(r, doc)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        },
        Expr::Cmp { left, op, right } => {
            if matches!(left, Term::Null) || matches!(right, Term::Null) {
                let field_present = match (left, right) {
                    (Term::Field(p), Term::Null) | (Term::Null, Term::Field(p)) => {
                        doc.lookup(p).is_some()
                    }
                    _ => return Some(false),
                };
                return Some(match op {
                    CmpOp::Eq => !field_present,
                    CmpOp::Ne => field_present,
                    _ => false,
                });
            }
            let lv = resolve_term(left, doc)?;
            let rv = resolve_term(right, doc)?;
            compare_eval_vals(&lv, *op, &rv)
        }
        Expr::Has(path) => Some(doc.lookup(path).is_some()),
        Expr::Method { field, method, arg } => {
            let lhs = doc.lookup(field)?;
            let rhs = resolve_term_json(arg, doc)?;
            match method {
                MethodOp::StartsWith => match (lhs.as_ref(), rhs.as_ref()) {
                    (serde_json::Value::String(s), serde_json::Value::String(pre)) => {
                        Some(s.starts_with(pre.as_str()))
                    }
                    _ => Some(false),
                },
                MethodOp::EndsWith => match (lhs.as_ref(), rhs.as_ref()) {
                    (serde_json::Value::String(s), serde_json::Value::String(suf)) => {
                        Some(s.ends_with(suf.as_str()))
                    }
                    _ => Some(false),
                },
                MethodOp::Contains => match (lhs.as_ref(), rhs.as_ref()) {
                    (serde_json::Value::String(s), serde_json::Value::String(sub)) => {
                        Some(s.contains(sub.as_str()))
                    }
                    (serde_json::Value::Array(arr), v) => {
                        Some(arr.iter().any(|el| json_values_match(el, v)))
                    }
                    _ => Some(false),
                },
            }
        }
        Expr::InList { needle, list } => {
            if list.is_empty() {
                return Some(false);
            }
            if matches!(needle, Term::Null) {
                let matched = list.iter().any(|item| match item {
                    Term::Null => true,
                    Term::Field(p) => doc.lookup(p).is_none(),
                    Term::Literal(_) => false,
                });
                return Some(matched);
            }
            let Some(lv) = resolve_term(needle, doc) else {
                // Needle is a missing/null field: matches iff `null` is explicitly in the list.
                return if list.iter().any(|item| matches!(item, Term::Null)) {
                    Some(true)
                } else {
                    None
                };
            };
            let mut had_unknown = false;
            for item in list {
                if matches!(item, Term::Null) {
                    continue;
                }
                match resolve_term(item, doc) {
                    Some(rv) => {
                        if compare_eval_vals(&lv, CmpOp::Eq, &rv) == Some(true) {
                            return Some(true);
                        }
                    }
                    None => had_unknown = true,
                }
            }
            if had_unknown {
                None
            } else {
                Some(false)
            }
        }
        Expr::InField { needle, field } => {
            let haystack = doc.lookup(field)?;
            let needle_val = resolve_term_json(needle, doc)?;
            match haystack.as_ref() {
                serde_json::Value::Array(arr) => {
                    Some(arr.iter().any(|el| json_values_match(el, needle_val.as_ref())))
                }
                serde_json::Value::Object(map) => match needle_val.as_ref() {
                    serde_json::Value::String(k) => Some(map.contains_key(k)),
                    _ => Some(false),
                },
                _ => Some(false),
            }
        }
    }
}

/// Validates a dotted field path: lowercase snake_case segments.
pub fn check_path(path: &str) -> Result<Vec<&str>> {
    let segments: Vec<&str> = path.split('.').collect();
    let ok = segments.iter().all(|s| {
        let mut c = s.chars();
        matches!(c.next(), Some(first) if first.is_ascii_lowercase())
            && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
    });
    if ok {
        Ok(segments)
    } else {
        Err(Error::invalid(format!("\"{path}\" is not a field path")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Plain;
    impl FieldMap for Plain {
        fn column(&self, path: &str) -> Result<String> {
            check_path(path)?;
            Ok(format!("f({path})"))
        }
    }

    struct JsonMap;
    impl FieldMap for JsonMap {
        fn column(&self, path: &str) -> Result<String> {
            let segs = check_path(path)?;
            Ok(match path {
                "id" | "owner" | "path" | "delete_time" => path.to_string(),
                "parent" => "NULLIF(parent, '')".to_string(),
                _ => format!("json_extract(data, '$.{}')", segs.join(".")),
            })
        }

        fn field_sql(&self, path: &str) -> Result<FieldSql> {
            let segs = check_path(path)?;
            Ok(match path {
                "id" | "owner" | "path" | "delete_time" => FieldSql::Column(path.to_string()),
                "parent" => FieldSql::Column("NULLIF(parent, '')".to_string()),
                _ => FieldSql::Json {
                    col: "data".to_string(),
                    json_path: format!("$.{}", segs.join(".")),
                },
            })
        }
    }

    fn sql(filter: &str) -> String {
        compile(filter, &Plain).unwrap().sql
    }

    #[test]
    fn compiles_the_explorer_search() {
        let c = compile(
            r#"merchant == "Costco" && total.amount > 100 && purchase_time >= timestamp("2026-01-01T00:00:00Z")"#,
            &Plain,
        )
        .unwrap();
        assert_eq!(
            c.sql,
            "((f(merchant) = ? AND f(total.amount) > ?) AND f(purchase_time) >= ?)"
        );
        assert_eq!(c.params.len(), 3);
        assert_eq!(c.params[2], SqlValue::Text("2026-01-01T00:00:00Z".into()));
    }

    #[test]
    fn handles_or_not_parens_null_and_flipped_sides() {
        assert_eq!(
            sql("!(a == 1 || b != null)"),
            "(NOT (f(a) = ? OR f(b) IS NOT NULL))"
        );
        assert_eq!(sql("100 < total.amount"), "f(total.amount) > ?");
    }

    #[test]
    fn rejects_bad_filters() {
        for bad in [
            "a ==",
            "1 == 2",
            "a = 1",
            "a == \"x",
            "a == 1 extra",
            "A == 1",
            "a < null",
            "has()",
            "has(\"a\")",
            "has(123)",
            "has(A)",
            "a.startsWith(123)",
            "a.endsWith(true)",
            "a.contains(null)",
            "a.unknown(\"x\")",
            "unknown(\"x\")",
            "1 in [1, 2]",
            "a in \"abc\"",
            "null in tags",
            "in == 1",
        ] {
            assert!(compile(bad, &Plain).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn compiles_and_executes_richer_operators_on_sqlite_matching_eval() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE recs (id TEXT PRIMARY KEY, owner TEXT NOT NULL, parent TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, delete_time TEXT, data TEXT NOT NULL)",
            [],
        )
        .unwrap();

        let docs: Vec<(&str, &str, &str, Option<&str>, serde_json::Value)> = vec![
            (
                "r1",
                "users/alice",
                "",
                None,
                json!({
                    "title": "Costco Wholesale Receipt",
                    "status": "open",
                    "priority": 1,
                    "tags": ["groceries", "bulk", "tax-deductible"],
                    "scores": [10, 20, 30],
                    "flags": [true],
                    "meta": {"store_id": "42", "empty_note": null},
                    "note": "",
                    "count": 0,
                    "total": {"amount": 150.5, "currency_code": "USD"},
                    "prefix": "Costco"
                }),
            ),
            (
                "r2",
                "users/bob",
                "users/bob",
                None,
                json!({
                    "title": "Target run",
                    "status": "pending",
                    "priority": 2,
                    "tags": ["home", "urgent"],
                    "scores": [5, 10],
                    "flags": [false],
                    "meta": {"coupon": "SAVE10"},
                    "note": "milk & eggs",
                    "total": {"amount": 42.0}
                }),
            ),
            (
                "r3",
                "users/carol",
                "",
                Some("2026-06-01T00:00:00Z"),
                json!({
                    "title": "costco lowercase",
                    "status": "closed",
                    "priority": 3,
                    "tags": [],
                    "note": null,
                    "other": "100% legit_test [a]*?"
                }),
            ),
            (
                "r4",
                "users/alice",
                "",
                None,
                json!({
                    "title": 12345,
                    "tags": "not-an-array"
                }),
            ),
        ];

        let mut json_docs = Vec::new();
        for (id, owner, parent, delete_time, data) in &docs {
            let path = if parent.is_empty() {
                format!("recs/{id}")
            } else {
                format!("{parent}/recs/{id}")
            };
            conn.execute(
                "INSERT INTO recs (id, owner, parent, path, delete_time, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, owner, parent, path, delete_time, data.to_string()],
            )
            .unwrap();
            let mut full = data.clone();
            let obj = full.as_object_mut().unwrap();
            obj.insert("id".into(), json!(id));
            obj.insert("owner".into(), json!(owner));
            obj.insert("path".into(), json!(path));
            if !parent.is_empty() {
                obj.insert("parent".into(), json!(parent));
            }
            if let Some(dt) = delete_time {
                obj.insert("delete_time".into(), json!(dt));
            }
            json_docs.push((id.to_string(), full));
        }

        let cases: &[(&str, &[&str])] = &[
            // startsWith / endsWith (case-sensitive + special SQL LIKE/GLOB chars + empty string)
            (r#"title.startsWith("Costco")"#, &["r1"]),
            (r#"title.startsWith('costco')"#, &["r3"]),
            (r#"title.endsWith("Receipt")"#, &["r1"]),
            (r#"title.endsWith("run")"#, &["r2"]),
            (r#"title.startsWith("")"#, &["r1", "r2", "r3"]),
            (r#"title.endsWith("")"#, &["r1", "r2", "r3"]),
            (r#"title.startsWith(prefix)"#, &["r1"]),
            (r#"other.startsWith("100% legit_test")"#, &["r3"]),
            (r#"other.endsWith("[a]*?")"#, &["r3"]),
            (r#"owner.startsWith("users/a")"#, &["r1", "r4"]),
            (r#"!title.startsWith("Costco")"#, &["r2", "r3", "r4"]),
            // contains on strings & arrays (no false substring match inside JSON array!)
            (r#"title.contains("Wholesale")"#, &["r1"]),
            (r#"title.contains("wholesale")"#, &[]),
            (r#"other.contains("% legit_")"#, &["r3"]),
            (r#"tags.contains("groceries")"#, &["r1"]),
            (r#"tags.contains("groc")"#, &[]), // must NOT substring-match array element!
            (r#"tags.contains("not-an")"#, &["r4"]), // r4 has string tags
            (r#"scores.contains(20)"#, &["r1"]),
            (r#"scores.contains("20")"#, &[]), // string != number in array
            (r#"flags.contains(true)"#, &["r1"]),
            (r#"flags.contains(false)"#, &["r2"]),
            (r#"flags.contains(1)"#, &[]), // number != bool in array
            // in [...] list literals
            (r#"status in ["open", "pending"]"#, &["r1", "r2"]),
            (r#"!(status in ["open", "pending"])"#, &["r3"]), // r4 has NULL status -> 3-valued!
            (r#"priority in [1, 3]"#, &["r1", "r3"]),
            (r#"status in ["closed", null]"#, &["r3", "r4"]),
            (r#"status in []"#, &[]),
            (r#"!(status in [])"#, &["r1", "r2", "r3", "r4"]),
            (r#"owner in ["users/alice", "users/carol"]"#, &["r1", "r3", "r4"]),
            // val in array_or_map_field
            (r#""urgent" in tags"#, &["r2"]),
            (r#""urg" in tags"#, &[]),
            (r#""not-an" in tags"#, &[]), // `in` does NOT substring-match strings
            (r#"10 in scores"#, &["r1", "r2"]),
            (r#"true in flags"#, &["r1"]),
            (r#""store_id" in meta"#, &["r1"]),
            (r#""empty_note" in meta"#, &["r1"]),
            (r#""missing" in meta"#, &[]),
            // has(...)
            ("has(total.amount)", &["r1", "r2"]),
            ("has(total.currency_code)", &["r1"]),
            ("!has(total.amount)", &["r3", "r4"]),
            ("has(note)", &["r1", "r2"]), // empty string "" is present; explicit null is absent
            ("!has(note)", &["r3", "r4"]),
            ("has(count)", &["r1"]), // 0 is present
            ("has(tags)", &["r1", "r2", "r3", "r4"]), // empty array [] is present
            ("has(delete_time)", &["r3"]),
            ("!has(delete_time)", &["r1", "r2", "r4"]),
            ("has(parent)", &["r2"]),
            ("!has(parent)", &["r1", "r3", "r4"]),
            // Combined expression
            (
                r#"owner == "users/alice" && has(total.amount) && "bulk" in tags && title.startsWith("Costco")"#,
                &["r1"],
            ),
        ];

        for (filter, expected) in cases {
            let cond = compile(filter, &JsonMap).unwrap();
            let query = format!("SELECT id FROM recs WHERE {} ORDER BY id ASC", cond.sql);
            let mut stmt = conn.prepare(&query).unwrap();
            let sql_ids: Vec<String> = stmt
                .query_map(
                    rusqlite::params_from_iter(
                        cond.params.iter().map(rusqlite::types::Value::from),
                    ),
                    |r| r.get(0),
                )
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let eval_ids: Vec<String> = json_docs
                .iter()
                .filter(|(_, d)| eval_str(filter, d).unwrap())
                .map(|(id, _)| id.clone())
                .collect();
            let exp: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
            assert_eq!(sql_ids, exp, "SQL mismatch for filter: {filter}\nSQL: {}", cond.sql);
            assert_eq!(eval_ids, exp, "eval mismatch for filter: {filter}");
        }
    }

    #[test]
    fn rewrite_preserves_literals_and_new_operators() {
        let out = rewrite(
            r#"label.startsWith("Urg") && status in ["open", "pending"] && "home" in labels && has(meta.score) && completed == false && points >= -5.5 && due_time >= timestamp("2026-05-01T00:00:00-07:00")"#,
            |p| match p {
                "label" => Ok("title".into()),
                "labels" => Ok("tags".into()),
                "completed" => Ok("done".into()),
                "points" => Ok("ext.app_b.points".into()),
                "meta.score" => Ok("ext.app_b.score".into()),
                other => Ok(other.into()),
            },
        )
        .unwrap();
        assert!(out.contains(r#"title.startsWith("Urg")"#), "{out}");
        assert!(out.contains(r#"status in ["open", "pending"]"#), "{out}");
        assert!(out.contains(r#""home" in tags"#), "{out}");
        assert!(out.contains("has(ext.app_b.score)"), "{out}");
        assert!(out.contains("done == false"), "{out}");
        assert!(out.contains("ext.app_b.points >= -5.5"), "{out}");
        assert!(
            out.contains(r#"due_time >= timestamp("2026-05-01T07:00:00Z")"#),
            "{out}"
        );
        // Must re-parse and compile cleanly.
        assert!(compile(&out, &JsonMap).is_ok(), "failed to recompile: {out}");
    }

    #[test]
    fn referenced_fields_extracts_all_operator_fields() {
        let expr = parse(
            r#"has(secret.pin) && title.contains(other_field) && status in [a, "open"] && needle in tags"#,
        )
        .unwrap()
        .unwrap();
        let fields = referenced_fields(&expr);
        assert_eq!(
            fields,
            vec!["secret.pin", "title", "other_field", "status", "a", "needle", "tags"]
        );
    }

    #[test]
    fn eval_matches_sqlite_three_valued_logic() {
        let chores = json!({
            "id": "tk1",
            "owner": "household",
            "title": "Mow lawn",
            "done": false,
            "list": "Chores",
            "due_time": "2026-06-01T12:00:00Z",
            "ext": { "app_b": { "points": 10 } }
        });
        let groceries = json!({
            "id": "tk2",
            "owner": "household",
            "title": "Buy milk",
            "done": true,
            "list": "Groceries"
        });
        let no_list = json!({
            "id": "tk3",
            "owner": "household",
            "title": "Loose task",
            "done": false
        });

        assert!(eval_str(r#"list == "Chores""#, &chores).unwrap());
        assert!(!eval_str(r#"list == "Chores""#, &groceries).unwrap());
        assert!(!eval_str(r#"list == "Chores""#, &no_list).unwrap());

        assert!(eval_str(r#"list == "Chores" && ext.app_b.points > 5"#, &chores).unwrap());
        assert!(!eval_str(r#"list == "Chores" && ext.app_b.points > 10"#, &chores).unwrap());
        assert!(eval_str("done == false && list != null", &chores).unwrap());
        assert!(eval_str("list == null || list == \"Chores\"", &no_list).unwrap());
        assert!(!eval_str(r#"list != "Groceries""#, &no_list).unwrap());
        assert!(eval_str(r#"!(list == "Groceries")"#, &chores).unwrap());
        assert!(!eval_str(r#"!(list == "Groceries")"#, &no_list).unwrap());
        assert!(
            eval_str(r#"due_time >= timestamp("2026-06-01T00:00:00Z")"#, &chores).unwrap()
        );
        assert!(
            !eval_str(r#"due_time >= timestamp("2026-06-02T00:00:00Z")"#, &chores).unwrap()
        );
    }
}
