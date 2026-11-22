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

/// A field path or a literal on one side of a comparison.
enum Operand {
    Field(String),
    Literal(SqlValue),
    Null,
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

struct Parser<'a, M: FieldMap> {
    tokens: Vec<Token>,
    pos: usize,
    map: &'a M,
    params: Vec<SqlValue>,
}

pub fn compile<M: FieldMap>(filter: &str, map: &M) -> Result<Condition> {
    let tokens = tokenize(filter)?;
    if tokens.is_empty() {
        return Ok(Condition::default());
    }
    let mut p = Parser {
        tokens,
        pos: 0,
        map,
        params: Vec::new(),
    };
    let sql = p.or()?;
    if p.pos != p.tokens.len() {
        return Err(Error::invalid("filter has extra text at the end"));
    }
    Ok(Condition {
        sql,
        params: p.params,
    })
}

impl<M: FieldMap> Parser<'_, M> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn or(&mut self) -> Result<String> {
        let mut left = self.and()?;
        while self.peek() == Some(&Token::Op("||")) {
            self.pos += 1;
            left = format!("({left} OR {})", self.and()?);
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<String> {
        let mut left = self.unary()?;
        while self.peek() == Some(&Token::Op("&&")) {
            self.pos += 1;
            left = format!("({left} AND {})", self.unary()?);
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<String> {
        if self.peek() == Some(&Token::Op("!")) {
            self.pos += 1;
            return Ok(format!("(NOT {})", self.unary()?));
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

    fn operand(&mut self) -> Result<Operand> {
        match self.next() {
            Some(Token::Str(s)) => Ok(Operand::Literal(SqlValue::Text(s))),
            Some(Token::Num(n)) => Ok(Operand::Literal(SqlValue::Real(n))),
            Some(Token::Ident(id)) => match id.as_str() {
                "true" => Ok(Operand::Literal(SqlValue::Integer(1))),
                "false" => Ok(Operand::Literal(SqlValue::Integer(0))),
                "null" => Ok(Operand::Null),
                "timestamp" => {
                    let arg = match (self.next(), self.next(), self.next()) {
                        (Some(Token::LParen), Some(Token::Str(s)), Some(Token::RParen)) => s,
                        _ => return Err(Error::invalid("timestamp() takes one string argument")),
                    };
                    Ok(Operand::Literal(SqlValue::Text(timefmt::normalize(&arg)?)))
                }
                _ => Ok(Operand::Field(self.map.column(&id)?)),
            },
            _ => Err(Error::invalid("filter expected a field or a value")),
        }
    }

    fn comparison(&mut self) -> Result<String> {
        let left = self.operand()?;
        let op = match self.next() {
            Some(Token::Op(op @ ("==" | "!=" | "<" | "<=" | ">" | ">="))) => op,
            _ => {
                return Err(Error::invalid(
                    "filter expected a comparison like ==, < or >=",
                ))
            }
        };
        let right = self.operand()?;
        let (field, other, op) = match (left, right) {
            (Operand::Field(f), other) => (f, other, op),
            (other, Operand::Field(f)) => (f, other, flip(op)),
            _ => return Err(Error::invalid("each comparison needs a field on one side")),
        };
        match other {
            Operand::Null => match op {
                "==" => Ok(format!("{field} IS NULL")),
                "!=" => Ok(format!("{field} IS NOT NULL")),
                _ => Err(Error::invalid("null can only be compared with == or !=")),
            },
            Operand::Field(other) => Ok(format!("{field} {} {other}", sql_op(op))),
            Operand::Literal(v) => {
                self.params.push(v);
                Ok(format!("{field} {} ?", sql_op(op)))
            }
        }
    }
}

fn flip(op: &'static str) -> &'static str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        other => other,
    }
}

fn sql_op(op: &str) -> &str {
    match op {
        "==" => "=",
        "!=" => "<>",
        other => other,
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
}
