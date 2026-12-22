//! List filters: a documented subset of CEL, as AEP-160 asks, turned into a
//! parameterized SQL condition.
//!
//! Supported: field paths (`total.amount`), string, number, `true`, `false`
//! and `null` literals, `timestamp("...")`, the comparisons `==` `!=` `<`
//! `<=` `>` `>=`, `&&`, `||`, `!` and parentheses. Each comparison needs a
//! field on at least one side.
//!
//! Example: `merchant == "Costco" && total.amount > 100 &&
//! purchase_time >= timestamp("2026-01-01T00:00:00Z")`

use rusqlite::types::Value as SqlValue;

use crate::{timefmt, Error, Result};

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    Op(&'static str),
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            out.push(Token::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Token::RParen);
            i += 1;
        } else if c == '"' {
            let mut s = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(Error::invalid("filter has an unterminated string")),
                    Some('"') => break,
                    Some('\\') => {
                        match chars.get(i + 1) {
                            Some(e @ ('"' | '\\')) => s.push(*e),
                            _ => return Err(Error::invalid("filter has an unsupported escape")),
                        }
                        i += 2;
                        continue;
                    }
                    Some(ch) => s.push(*ch),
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

/// A literal value in a CEL comparison.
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

/// One side of a comparison.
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
    Cmp { left: Term, op: CmpOp, right: Term },
}

/// The SQL condition and its parameters, in order.
#[derive(Debug, Default)]
pub struct Condition {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

/// Maps a field path to the SQL expression that reads it.
pub trait FieldMap {
    fn column(&self, path: &str) -> Result<String>;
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
        self.comparison()
    }

    fn term(&mut self) -> Result<Term> {
        match self.next() {
            Some(Token::Str(s)) => Ok(Term::Literal(Literal::Str(s))),
            Some(Token::Num(n)) => Ok(Term::Literal(Literal::Num(n))),
            Some(Token::Ident(id)) => match id.as_str() {
                "true" => Ok(Term::Literal(Literal::Bool(true))),
                "false" => Ok(Term::Literal(Literal::Bool(false))),
                "null" => Ok(Term::Null),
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

    fn comparison(&mut self) -> Result<Expr> {
        let left = self.term()?;
        let op = match self.next() {
            Some(Token::Op("==")) => CmpOp::Eq,
            Some(Token::Op("!=")) => CmpOp::Ne,
            Some(Token::Op("<")) => CmpOp::Lt,
            Some(Token::Op("<=")) => CmpOp::Le,
            Some(Token::Op(">")) => CmpOp::Gt,
            Some(Token::Op(">=")) => CmpOp::Ge,
            _ => {
                return Err(Error::invalid(
                    "filter expected a comparison like ==, < or >=",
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
            if let Term::Field(path) = left {
                let mapped = map_field(path)?;
                check_path(&mapped)?;
                *path = mapped;
            }
            if let Term::Field(path) = right {
                let mapped = map_field(path)?;
                check_path(&mapped)?;
                *path = mapped;
            }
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
        ] {
            assert!(compile(bad, &Plain).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn rewrite_preserves_literals_and_escapes() {
        let out = rewrite(
            r#"label == "completed && points \"quoted\" \\ ok" && completed == false && points >= -5.5 && due_time >= timestamp("2026-05-01T00:00:00-07:00")"#,
            |p| match p {
                "label" => Ok("title".into()),
                "completed" => Ok("done".into()),
                "points" => Ok("ext.app_b.points".into()),
                other => Ok(other.into()),
            },
        )
        .unwrap();
        assert!(out.contains(r#"title == "completed && points \"quoted\" \\ ok""#));
        assert!(out.contains("done == false"));
        assert!(out.contains("ext.app_b.points >= -5.5"));
        assert!(out.contains(r#"due_time >= timestamp("2026-05-01T07:00:00Z")"#));
        // Must re-parse and compile cleanly.
        assert!(compile(&out, &Plain).is_ok());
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
