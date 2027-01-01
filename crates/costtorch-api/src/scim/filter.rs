//! Bounded SCIM filter expressions evaluated without constructing SQL from input.
use super::error::ScimError;
use axum::http::StatusCode;
use bigdecimal::BigDecimal;
use chrono::DateTime;
use serde_json::Value;
use std::{cmp::Ordering, str::FromStr};

#[derive(Debug)]
pub(super) struct Filter {
    expression: Expr,
    context: String,
}
#[derive(Debug)]
enum Expr {
    Compare(String, Operator, Value),
    Present(String),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Values(String, Box<Self>),
}
#[derive(Debug, Clone, Copy)]
enum Operator {
    Eq,
    Ne,
    Co,
    Sw,
    Ew,
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Debug, Clone)]
enum Token {
    Word(String),
    Literal(Value),
    Left,
    Right,
    Open,
    Close,
}
impl Filter {
    pub(super) fn parse(text: &str) -> Result<Self, ScimError> {
        Self::parse_value_filter(text, "")
    }
    /// Parse a valuePath predicate while retaining its schema comparison context.
    pub(super) fn parse_value_filter(text: &str, context: &str) -> Result<Self, ScimError> {
        if text.is_empty() || text.len() > 4096 {
            return Err(invalid());
        }
        let tokens = tokenize(text)?;
        if tokens.len() > 256 {
            return Err(invalid());
        }
        let mut parser = Parser {
            tokens,
            index: 0,
            context: context.to_owned(),
        };
        let expression = parser.or(0)?;
        if parser.index != parser.tokens.len() {
            return Err(invalid());
        }
        Ok(Self {
            expression,
            context: context.to_owned(),
        })
    }
    pub(super) fn matches(&self, resource: &Value) -> bool {
        self.expression.matches(resource, &self.context)
    }
    /// Expose only a single root string equality for static, indexed lookups.
    pub(super) fn equality_lookup(&self) -> Option<(&str, &str)> {
        if !self.context.is_empty() {
            return None;
        }
        match &self.expression {
            Expr::Compare(path, Operator::Eq, Value::String(value)) => Some((path, value)),
            _ => None,
        }
    }
}
const fn invalid() -> ScimError {
    ScimError::new(
        StatusCode::BAD_REQUEST,
        Some("invalidFilter"),
        "Malformed or unsupported SCIM filter",
    )
}
fn tokenize(input: &str) -> Result<Vec<Token>, ScimError> {
    let bytes = input.as_bytes();
    let mut cursor = 0;
    let mut tokens = Vec::new();
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte.is_ascii_whitespace() {
            cursor += 1;
            continue;
        }
        let token = match byte {
            b'(' => {
                cursor += 1;
                Token::Left
            }
            b')' => {
                cursor += 1;
                Token::Right
            }
            b'[' => {
                cursor += 1;
                Token::Open
            }
            b']' => {
                cursor += 1;
                Token::Close
            }
            b'"' => {
                let start = cursor;
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != b'"' {
                    if bytes[cursor] == b'\\' {
                        cursor += 1;
                    }
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return Err(invalid());
                }
                cursor += 1;
                Token::Literal(serde_json::from_str(&input[start..cursor]).map_err(|_| invalid())?)
            }
            b'-' | b'0'..=b'9' => {
                let start = cursor;
                while cursor < bytes.len()
                    && matches!(
                        bytes[cursor],
                        b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                    )
                {
                    cursor += 1;
                }
                let value: Value =
                    serde_json::from_str(&input[start..cursor]).map_err(|_| invalid())?;
                if !value.is_number() {
                    return Err(invalid());
                }
                Token::Literal(value)
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = cursor;
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || matches!(bytes[cursor], b':' | b'.' | b'-' | b'_' | b'$'))
                {
                    cursor += 1;
                }
                let word = &input[start..cursor];
                match word.to_ascii_lowercase().as_str() {
                    "true" => Token::Literal(Value::Bool(true)),
                    "false" => Token::Literal(Value::Bool(false)),
                    "null" => Token::Literal(Value::Null),
                    _ => Token::Word(word.to_ascii_lowercase()),
                }
            }
            _ => return Err(invalid()),
        };
        tokens.push(token);
        if tokens.len() > 256 {
            return Err(invalid());
        }
    }
    Ok(tokens)
}
struct Parser {
    tokens: Vec<Token>,
    index: usize,
    context: String,
}
impl Parser {
    fn keyword(&mut self, keyword: &str) -> bool {
        if matches!(self.tokens.get(self.index),Some(Token::Word(word)) if word==keyword) {
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn take(&mut self) -> Result<Token, ScimError> {
        let token = self.tokens.get(self.index).cloned().ok_or_else(invalid)?;
        self.index += 1;
        Ok(token)
    }
    fn or(&mut self, depth: usize) -> Result<Expr, ScimError> {
        let mut value = self.and(depth)?;
        while self.keyword("or") {
            value = Expr::Or(Box::new(value), Box::new(self.and(depth)?));
        }
        Ok(value)
    }
    fn and(&mut self, depth: usize) -> Result<Expr, ScimError> {
        let mut value = self.expression(depth)?;
        while self.keyword("and") {
            value = Expr::And(Box::new(value), Box::new(self.expression(depth)?));
        }
        Ok(value)
    }
    fn expression(&mut self, depth: usize) -> Result<Expr, ScimError> {
        if depth > 16 {
            return Err(invalid());
        }
        if self.keyword("not") {
            return Ok(Expr::Not(Box::new(self.expression(depth + 1)?)));
        }
        let token = self.take()?;
        if matches!(token, Token::Left) {
            let inner = self.or(depth + 1)?;
            if !matches!(self.take()?, Token::Right) {
                return Err(invalid());
            }
            return Ok(inner);
        }
        let Token::Word(mut attribute) = token else {
            return Err(invalid());
        };
        for schema in [
            "urn:ietf:params:scim:schemas:core:2.0:user:",
            "urn:ietf:params:scim:schemas:core:2.0:group:",
        ] {
            if attribute.starts_with(schema) {
                attribute.replace_range(..schema.len(), "");
                break;
            }
        }
        if attribute.contains(':') || attribute.split('.').any(str::is_empty) {
            return Err(invalid());
        }
        if matches!(self.tokens.get(self.index), Some(Token::Open)) {
            self.index += 1;
            let inner = self.or(depth + 1)?;
            if !matches!(self.take()?, Token::Close) {
                return Err(invalid());
            }
            return Ok(Expr::Values(attribute, Box::new(inner)));
        }
        if self.keyword("pr") {
            return Ok(Expr::Present(attribute));
        }
        let Token::Word(operator) = self.take()? else {
            return Err(invalid());
        };
        let operator = match operator.as_str() {
            "eq" => Operator::Eq,
            "ne" => Operator::Ne,
            "co" => Operator::Co,
            "sw" => Operator::Sw,
            "ew" => Operator::Ew,
            "gt" => Operator::Gt,
            "ge" => Operator::Ge,
            "lt" => Operator::Lt,
            "le" => Operator::Le,
            _ => return Err(invalid()),
        };
        let Token::Literal(value) = self.take()? else {
            return Err(invalid());
        };
        if (value.is_boolean() || value.is_null())
            && !matches!(operator, Operator::Eq | Operator::Ne)
        {
            return Err(invalid());
        }
        if value.is_number() && matches!(operator, Operator::Co | Operator::Sw | Operator::Ew) {
            return Err(invalid());
        }
        if attribute == "active" && !value.is_boolean() && !value.is_null() {
            return Err(invalid());
        }
        let path = qualified_path(&self.context, &attribute);
        if is_datetime(&path)
            && !value.is_null()
            && (matches!(operator, Operator::Co | Operator::Sw | Operator::Ew)
                || value
                    .as_str()
                    .is_none_or(|text| DateTime::parse_from_rfc3339(text).is_err()))
        {
            return Err(invalid());
        }
        if path == "username" && !value.is_null() {
            let text = value.as_str().ok_or_else(invalid)?;
            let _ = super::protocol::username_key(text).map_err(|_| invalid())?;
        }
        Ok(Expr::Compare(attribute, operator, value))
    }
}
impl Expr {
    fn matches(&self, value: &Value, context: &str) -> bool {
        match self {
            Self::And(left, right) => left.matches(value, context) && right.matches(value, context),
            Self::Or(left, right) => left.matches(value, context) || right.matches(value, context),
            Self::Not(inner) => !inner.matches(value, context),
            Self::Present(path) => values(value, path).iter().any(|value| assigned(value)),
            Self::Compare(path, operator, literal) => values(value, path)
                .iter()
                .any(|value| compare(value, literal, *operator, &qualified_path(context, path))),
            Self::Values(path, expression) => values(value, path)
                .iter()
                .any(|value| expression.matches(value, &qualified_path(context, path))),
        }
    }
}
fn assigned(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(value) => !value.is_empty(),
        Value::Array(values) => values.iter().any(assigned),
        Value::Object(values) => values.values().any(assigned),
        Value::Bool(_) | Value::Number(_) => true,
    }
}
fn qualified_path(context: &str, path: &str) -> String {
    if context.is_empty() {
        path.to_owned()
    } else {
        format!("{context}.{path}")
    }
}
fn is_datetime(path: &str) -> bool {
    matches!(path, "meta.created" | "meta.lastmodified")
}
fn values<'a>(value: &'a Value, path: &str) -> Vec<&'a Value> {
    fn descend<'a>(value: &'a Value, parts: &[&str], output: &mut Vec<&'a Value>) {
        if let Value::Array(values) = value {
            for value in values {
                descend(value, parts, output);
            }
            return;
        }
        if let Some((head, tail)) = parts.split_first() {
            if let Some(object) = value.as_object()
                && let Some((_, value)) = object
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(head))
            {
                descend(value, tail, output);
            }
        } else {
            output.push(value);
        }
    }
    let mut output = Vec::new();
    descend(value, &path.split('.').collect::<Vec<_>>(), &mut output);
    output
}
fn compare(value: &Value, literal: &Value, operator: Operator, path: &str) -> bool {
    if literal.is_null() {
        return match operator {
            Operator::Eq => value.is_null(),
            Operator::Ne => !value.is_null(),
            _ => false,
        };
    }
    let ordering = match (value, literal) {
        (Value::String(value), Value::String(literal)) => {
            if is_datetime(path) {
                let (Ok(value), Ok(literal)) = (
                    DateTime::parse_from_rfc3339(value),
                    DateTime::parse_from_rfc3339(literal),
                ) else {
                    return false;
                };
                return ordered(value.cmp(&literal), operator);
            }
            let exact = matches!(
                path,
                "id" | "externalid"
                    | "meta.version"
                    | "members.value"
                    | "groups.value"
                    | "members.$ref"
                    | "groups.$ref"
            );
            let (value, literal) = if path == "username" {
                let (Ok(value), Ok(literal)) = (
                    super::protocol::username_key(value),
                    super::protocol::username_key(literal),
                ) else {
                    return false;
                };
                (value, literal)
            } else if exact {
                (value.clone(), literal.clone())
            } else {
                let (Ok(value), Ok(literal)) = (
                    super::protocol::case_insensitive_key(value),
                    super::protocol::case_insensitive_key(literal),
                ) else {
                    return false;
                };
                (value, literal)
            };
            match operator {
                Operator::Co => return value.contains(&literal),
                Operator::Sw => return value.starts_with(&literal),
                Operator::Ew => return value.ends_with(&literal),
                _ => value.cmp(&literal),
            }
        }
        (Value::Bool(value), Value::Bool(literal)) => value.cmp(literal),
        (Value::Number(value), Value::Number(literal)) => {
            let Ok(value) = BigDecimal::from_str(&value.to_string()) else {
                return false;
            };
            let Ok(literal) = BigDecimal::from_str(&literal.to_string()) else {
                return false;
            };
            value.cmp(&literal)
        }
        (Value::Null, Value::Null) => Ordering::Equal,
        _ => return false,
    };
    ordered(ordering, operator)
}
fn ordered(ordering: Ordering, operator: Operator) -> bool {
    match operator {
        Operator::Eq => ordering == Ordering::Equal,
        Operator::Ne => ordering != Ordering::Equal,
        Operator::Gt => ordering == Ordering::Greater,
        Operator::Ge => ordering != Ordering::Less,
        Operator::Lt => ordering == Ordering::Less,
        Operator::Le => ordering != Ordering::Greater,
        Operator::Co | Operator::Sw | Operator::Ew => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn equality_lookup_only_exposes_one_normalized_root_string_equality() {
        let exact =
            Filter::parse("URN:IETF:PARAMS:SCIM:SCHEMAS:CORE:2.0:USER:USERname Eq \"Person\"")
                .unwrap();
        assert_eq!(exact.equality_lookup(), Some(("username", "Person")));
        for text in [
            "userName ne \"Person\"",
            "userName eq \"Person\" and active eq true",
            "userName eq \"Person\" or active eq false",
            "emails[value eq \"Person\"]",
            "active eq true",
            "active eq null",
            "not (userName eq \"Person\")",
            "userName pr",
        ] {
            assert!(
                Filter::parse(text).unwrap().equality_lookup().is_none(),
                "{text}"
            );
        }
        assert!(
            Filter::parse_value_filter("value eq \"Person\"", "members")
                .unwrap()
                .equality_lookup()
                .is_none()
        );
    }

    #[test]
    fn assigned_values_compare_to_null_without_changing_absent_attributes() {
        let value = json!({"userName":"Person","externalId":"Subject","active":false,"meta":{"created":"2026-01-01T12:00:00Z"},"displayName":null});
        for path in ["userName", "externalId", "active", "meta.created"] {
            assert!(
                Filter::parse(&format!("{path} ne null"))
                    .unwrap()
                    .matches(&value),
                "{path}"
            );
            assert!(
                !Filter::parse(&format!("{path} eq null"))
                    .unwrap()
                    .matches(&value),
                "{path}"
            );
        }
        assert!(
            Filter::parse("displayName eq null")
                .unwrap()
                .matches(&value)
        );
        assert!(
            !Filter::parse("displayName ne null")
                .unwrap()
                .matches(&value)
        );
        assert!(!Filter::parse("missing eq null").unwrap().matches(&value));
        assert!(!Filter::parse("missing ne null").unwrap().matches(&value));
        assert!(
            !Filter::parse("externalId eq \"subject\"")
                .unwrap()
                .matches(&value)
        );
    }

    #[test]
    fn complex_presence_requires_a_nonempty_node() {
        for resource in [
            json!({"name":{}}),
            json!({"name":null}),
            json!({"emails":[{}]}),
        ] {
            assert!(
                !Filter::parse("name pr or emails pr")
                    .unwrap()
                    .matches(&resource)
            );
        }
        assert!(
            Filter::parse("emails pr")
                .unwrap()
                .matches(&json!({"emails":[{"primary":false}]}))
        );
    }

    #[test]
    fn datetime_filters_compare_instants_instead_of_iso_text() {
        let value = json!({"meta":{"created":"2026-01-01T12:00:00Z","lastModified":"2026-01-01T12:00:00.000000Z"}});
        assert!(
            Filter::parse("meta.created eq \"2026-01-01T13:00:00+01:00\"")
                .unwrap()
                .matches(&value)
        );
        assert!(
            !Filter::parse("meta.created lt \"2026-01-01T12:30:00+01:00\"")
                .unwrap()
                .matches(&value)
        );
        assert!(
            Filter::parse("meta.lastModified ge \"2026-01-01T13:00:00+01:00\"")
                .unwrap()
                .matches(&value)
        );
        assert!(Filter::parse("meta.created gt \"not-a-date\"").is_err());
    }

    #[test]
    fn username_comparison_prepares_unicode_but_external_id_remains_opaque() {
        let value = json!({"userName":"Ａ\u{030a}ngström","externalId":"Ａ\u{030a}ngström"});
        assert!(
            Filter::parse("userName eq \"ångström\"")
                .unwrap()
                .matches(&value)
        );
        assert!(
            !Filter::parse("externalId eq \"ångström\"")
                .unwrap()
                .matches(&value)
        );
    }
    #[test]
    fn case_insensitive_profile_strings_compare_canonical_unicode() {
        let value = json!({"displayName":"A\u{030a}ngström Team"});
        assert!(
            Filter::parse("displayName eq \"ångström team\"")
                .unwrap()
                .matches(&value)
        );
        assert!(
            !Filter::parse("displayName eq \" ångström team \"")
                .unwrap()
                .matches(&value)
        );
    }
    #[test]
    fn generated_group_and_member_ids_and_references_are_case_exact() {
        let value = json!({"groups":[{"value":"group-a","$ref":"https://example.test/Groups/group-a"}],"members":[{"value":"member-a","$ref":"https://example.test/Users/member-a"}]});
        for text in [
            "groups[value eq \"GROUP-A\"]",
            "groups.$ref eq \"https://example.test/Groups/GROUP-A\"",
            "members.$ref eq \"https://example.test/Users/MEMBER-A\"",
        ] {
            assert!(!Filter::parse(text).unwrap().matches(&value), "{text}");
        }
    }
    #[test]
    fn username_filters_are_case_insensitive_unicode_but_subjects_are_exact() {
        let user = json!({"userName":"Ångström","externalId":"SUBJECT"});
        assert!(
            Filter::parse("USERname Eq \"ångström\"")
                .unwrap()
                .matches(&user)
        );
        assert!(
            !Filter::parse("externalId eq \"subject\"")
                .unwrap()
                .matches(&user)
        );
    }
    #[test]
    fn logical_filters_follow_precedence_and_correlate_multi_values() {
        let user = json!({"active":true,"emails":[{"type":"work","value":"a@example.test"},{"type":"home","value":"b@example.test"}]});
        assert!(
            Filter::parse("not (active eq false) and emails[type eq \"work\" and value sw \"a@\"]")
                .unwrap()
                .matches(&user)
        );
        assert!(
            !Filter::parse("emails[type eq \"work\" and value sw \"b@\"]")
                .unwrap()
                .matches(&user)
        );
        assert!(
            Filter::parse("active eq false or active eq true and emails pr")
                .unwrap()
                .matches(&user)
        );
    }
    #[test]
    fn malformed_unknown_operators_and_deep_expressions_are_protocol_errors() {
        for text in [
            "",
            "userName matches \"one\"",
            "userName eq",
            "userName eq \"one\" trailing",
            "(active eq true",
            "active gt false",
        ] {
            assert!(Filter::parse(text).is_err(), "{text}");
        }
        let deep = format!("{}active eq true{}", "(".repeat(32), ")".repeat(32));
        assert!(Filter::parse(&deep).is_err());
    }
    #[test]
    fn literal_escaping_presence_numbers_and_ranges_are_supported() {
        let value = json!({"displayName":"quoted \"Person\"","active":false,"meta":{"created":"2026-01-02T00:00:00Z"}});
        assert!(
            Filter::parse(
                r#"displayName co "\"person\"" and meta.created ge "2026-01-01T00:00:00Z""#
            )
            .unwrap()
            .matches(&value)
        );
        assert!(!Filter::parse("missing pr").unwrap().matches(&value));
    }
}
