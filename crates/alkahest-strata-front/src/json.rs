//! An order-preserving JSON value and Python `json.dumps` formatting.
//!
//! Strata's Python front works on `json.loads` output, whose objects keep the client's key order,
//! and the Inkling template writes nested tool-call arguments with `tojson`, which keeps that
//! order. The workspace's `serde_json` is built without `preserve_order` (turning it on would
//! change key order for every crate in the workspace), so [`Json`] is this crate's own value: an
//! object is a list of pairs in input order. Parse request JSON straight into it
//! ([`Json::parse`] or any serde deserializer) to keep the order; converting from a
//! `serde_json::Value` works too but carries that value's (sorted) order.

use std::fmt::{self, Write as _};

use minijinja::value::{Value, ValueKind};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

/// A JSON value whose objects keep their key order.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Json {
    /// `null`.
    #[default]
    Null,
    /// `true` / `false`.
    Bool(bool),
    /// A number.
    Number(serde_json::Number),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Json>),
    /// An object, pairs in input order, keys unique.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Parse JSON text, keeping object key order. A repeated key keeps its first position and
    /// its last value, as Python's `json.loads` does.
    pub fn parse(text: &str) -> Result<Json, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// An object from pairs (a later repeated key replaces the earlier value in place).
    pub fn object<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Json)>) -> Json {
        let mut out = Json::Object(Vec::new());
        for (k, v) in pairs {
            out.insert(k, v);
        }
        out
    }

    /// The value under `key` when this is an object.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Whether this is an object that has `key`.
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Set `key` on an object, replacing an existing value in place or appending. No effect on
    /// other kinds.
    pub fn insert<K: Into<String>>(&mut self, key: K, value: Json) {
        if let Json::Object(pairs) = self {
            let key = key.into();
            if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = value;
            } else {
                pairs.push((key, value));
            }
        }
    }

    /// The string, when this is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    /// Whether this is an object.
    pub fn is_object(&self) -> bool {
        matches!(self, Json::Object(_))
    }

    /// Python truthiness: `null`, `false`, `0`, `0.0`, `""`, `[]` and `{}` are false.
    pub fn is_truthy(&self) -> bool {
        match self {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            Json::String(s) => !s.is_empty(),
            Json::Array(a) => !a.is_empty(),
            Json::Object(o) => !o.is_empty(),
        }
    }

    /// Whether `needle` occurs in any string of the value, keys included.
    pub fn contains_text(&self, needle: &str) -> bool {
        match self {
            Json::String(s) => s.contains(needle),
            Json::Array(a) => a.iter().any(|v| v.contains_text(needle)),
            Json::Object(o) => o
                .iter()
                .any(|(k, v)| k.contains(needle) || v.contains_text(needle)),
            _ => false,
        }
    }

    /// The value with `f` applied to every string value (object keys are left alone).
    pub fn map_strings(&self, f: &dyn Fn(&str) -> String) -> Json {
        match self {
            Json::String(s) => Json::String(f(s)),
            Json::Array(a) => Json::Array(a.iter().map(|v| v.map_strings(f)).collect()),
            Json::Object(o) => Json::Object(
                o.iter()
                    .map(|(k, v)| (k.clone(), v.map_strings(f)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// The value as a template value (key order kept).
    pub fn to_template_value(&self) -> Value {
        match self {
            Json::Null => Value::from(()),
            Json::Bool(b) => Value::from(*b),
            Json::Number(n) => {
                if let Some(u) = n.as_u64() {
                    Value::from(u)
                } else if let Some(i) = n.as_i64() {
                    Value::from(i)
                } else {
                    Value::from(n.as_f64().unwrap_or(f64::NAN))
                }
            }
            Json::String(s) => Value::from(s.as_str()),
            Json::Array(a) => {
                Value::from(a.iter().map(Json::to_template_value).collect::<Vec<_>>())
            }
            // MiniJinja's maps keep insertion order with its `preserve_order` feature.
            Json::Object(o) => Value::from_pairs(
                o.iter()
                    .map(|(k, v)| (Value::from(k.as_str()), v.to_template_value())),
            ),
        }
    }
}

impl fmt::Display for Json {
    /// Compact JSON text (`serde_json` formatting).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match serde_json::to_string(self) {
            Ok(s) => f.write_str(&s),
            Err(_) => Err(fmt::Error),
        }
    }
}

impl From<serde_json::Value> for Json {
    fn from(v: serde_json::Value) -> Self {
        match v {
            serde_json::Value::Null => Json::Null,
            serde_json::Value::Bool(b) => Json::Bool(b),
            serde_json::Value::Number(n) => Json::Number(n),
            serde_json::Value::String(s) => Json::String(s),
            serde_json::Value::Array(a) => Json::Array(a.into_iter().map(Json::from).collect()),
            serde_json::Value::Object(o) => {
                Json::Object(o.into_iter().map(|(k, v)| (k, Json::from(v))).collect())
            }
        }
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Self {
        Json::String(s.to_owned())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Self {
        Json::String(s)
    }
}

impl From<bool> for Json {
    fn from(b: bool) -> Self {
        Json::Bool(b)
    }
}

impl From<f64> for Json {
    /// A finite float; NaN and infinities become `null` (JSON has no spelling for them).
    fn from(f: f64) -> Self {
        serde_json::Number::from_f64(f).map_or(Json::Null, Json::Number)
    }
}

impl From<i64> for Json {
    fn from(i: i64) -> Self {
        Json::Number(i.into())
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => s.serialize_unit(),
            Json::Bool(b) => s.serialize_bool(*b),
            Json::Number(n) => n.serialize(s),
            Json::String(v) => s.serialize_str(v),
            Json::Array(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(v)?;
                }
                seq.end()
            }
            Json::Object(o) => {
                let mut map = s.serialize_map(Some(o.len()))?;
                for (k, v) in o {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Json, E> {
        Ok(Json::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Json, E> {
        Ok(Json::Number(v.into()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Json, E> {
        Ok(Json::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Json, E> {
        Ok(Json::from(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Json, E> {
        Ok(Json::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Json, E> {
        Ok(Json::String(v))
    }

    fn visit_none<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Json, D::Error> {
        Json::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element()? {
            out.push(v);
        }
        Ok(Json::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut out = Json::Object(Vec::new());
        while let Some((k, v)) = map.next_entry::<String, Json>()? {
            out.insert(k, v);
        }
        Ok(out)
    }
}

/// Options of Python's `json.dumps` that the template's `tojson` filter accepts.
#[derive(Debug, Clone, Default)]
pub(crate) struct DumpOptions {
    /// Escape every non-ASCII character as `\uXXXX`.
    pub ensure_ascii: bool,
    /// The indent string; `None` for single-line output.
    pub indent: Option<String>,
    /// `(item separator, key separator)`; `None` for Python's defaults.
    pub separators: Option<(String, String)>,
    /// Sort object keys.
    pub sort_keys: bool,
}

/// Format a template value the way Python's `json.dumps` does with the same options: default
/// separators `", "` / `": "` (`","` / `": "` with an indent), floats as Python's `repr`, keys
/// in their order unless `sort_keys`.
pub(crate) fn py_dumps(value: &Value, opts: &DumpOptions) -> Result<String, String> {
    let (item_sep, key_sep) = match &opts.separators {
        Some((i, k)) => (i.clone(), k.clone()),
        None if opts.indent.is_some() => (",".to_owned(), ": ".to_owned()),
        None => (", ".to_owned(), ": ".to_owned()),
    };
    let mut out = String::new();
    let mut w = Dumper {
        opts,
        item_sep: &item_sep,
        key_sep: &key_sep,
        out: &mut out,
    };
    w.value(value, 0)?;
    Ok(out)
}

struct Dumper<'a> {
    opts: &'a DumpOptions,
    item_sep: &'a str,
    key_sep: &'a str,
    out: &'a mut String,
}

impl Dumper<'_> {
    fn newline(&mut self, level: usize) {
        if let Some(indent) = &self.opts.indent {
            self.out.push('\n');
            for _ in 0..level {
                self.out.push_str(indent);
            }
        }
    }

    fn value(&mut self, v: &Value, level: usize) -> Result<(), String> {
        match v.kind() {
            ValueKind::None => self.out.push_str("null"),
            ValueKind::Bool => self
                .out
                .push_str(if v.is_true() { "true" } else { "false" }),
            ValueKind::Number => self.number(v)?,
            ValueKind::String => {
                let s = v.as_str().unwrap_or_default();
                write_py_str(self.out, s, self.opts.ensure_ascii);
            }
            ValueKind::Seq | ValueKind::Iterable => {
                let items: Vec<Value> = v.try_iter().map_err(|e| e.to_string())?.collect();
                if items.is_empty() {
                    self.out.push_str("[]");
                    return Ok(());
                }
                self.out.push('[');
                self.newline(level + 1);
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(self.item_sep);
                        self.newline(level + 1);
                    }
                    self.value(item, level + 1)?;
                }
                self.newline(level);
                self.out.push(']');
            }
            ValueKind::Map => {
                let mut pairs = Vec::new();
                for key in v.try_iter().map_err(|e| e.to_string())? {
                    let item = v.get_item(&key).map_err(|e| e.to_string())?;
                    pairs.push((key_text(&key)?, item));
                }
                if pairs.is_empty() {
                    self.out.push_str("{}");
                    return Ok(());
                }
                if self.opts.sort_keys {
                    pairs.sort_by(|a, b| a.0.cmp(&b.0));
                }
                self.out.push('{');
                self.newline(level + 1);
                for (i, (k, item)) in pairs.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(self.item_sep);
                        self.newline(level + 1);
                    }
                    write_py_str(self.out, k, self.opts.ensure_ascii);
                    self.out.push_str(self.key_sep);
                    self.value(item, level + 1)?;
                }
                self.newline(level);
                self.out.push('}');
            }
            ValueKind::Undefined => {
                return Err("Object of type Undefined is not JSON serializable".into());
            }
            other => return Err(format!("a value of kind {other} is not JSON serializable")),
        }
        Ok(())
    }

    fn number(&mut self, v: &Value) -> Result<(), String> {
        if v.is_integer() {
            let i = i128::try_from(v.clone()).map_err(|e| e.to_string())?;
            let _ = write!(self.out, "{i}");
        } else {
            let f = f64::try_from(v.clone()).map_err(|e| e.to_string())?;
            self.out.push_str(&py_float_json(f));
        }
        Ok(())
    }
}

/// An object key as Python's `json.dumps` converts it: strings as they are, numbers, booleans
/// and `None` to their JSON text; anything else is an error.
fn key_text(key: &Value) -> Result<String, String> {
    match key.kind() {
        ValueKind::String => Ok(key.as_str().unwrap_or_default().to_owned()),
        ValueKind::Bool => Ok(if key.is_true() { "true" } else { "false" }.to_owned()),
        ValueKind::None => Ok("null".to_owned()),
        ValueKind::Number if key.is_integer() => Ok(key.to_string()),
        ValueKind::Number => f64::try_from(key.clone())
            .map(py_float_json)
            .map_err(|e| e.to_string()),
        other => Err(format!(
            "keys must be str, int, float, bool or None, not {other}"
        )),
    }
}

/// A float as `json.dumps` writes it: `NaN`, `Infinity`, `-Infinity`, else Python's `repr`.
fn py_float_json(f: f64) -> String {
    if f.is_nan() {
        "NaN".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        py_float_repr(f)
    }
}

/// Python's `repr(float)` for a finite float: the shortest round-trip digits, fixed notation
/// when the decimal exponent is in `-4..16` (always with a fractional part, `1.0`), otherwise
/// scientific with a signed two-digit-minimum exponent (`1e+16`, `1.5e-05`).
pub(crate) fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_owned();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    // `{:e}` gives the shortest round-trip digits: "1.5e20", "-2e-1", "0e0".
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if (-4..16).contains(&exp) {
        let n = digits.len() as i32;
        let mut s = String::from(sign);
        if exp < 0 {
            s.push_str("0.");
            for _ in 0..(-exp - 1) {
                s.push('0');
            }
            s.push_str(&digits);
        } else if exp + 1 >= n {
            s.push_str(&digits);
            for _ in 0..(exp + 1 - n) {
                s.push('0');
            }
            s.push_str(".0");
        } else {
            let split = (exp + 1) as usize;
            s.push_str(&digits[..split]);
            s.push('.');
            s.push_str(&digits[split..]);
        }
        s
    } else {
        let mut s = String::from(sign);
        s.push_str(&digits[..1]);
        if digits.len() > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        let _ = write!(s, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
        s
    }
}

/// Write a JSON string literal the way Python's `json.dumps` does.
fn write_py_str(out: &mut String, s: &str, ensure_ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ensure_ascii && !(' '..='~').contains(&c) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_key_order_and_python_duplicate_rule() {
        let j = Json::parse(r#"{"b":1,"a":{"z":1,"y":2},"b":3}"#).unwrap();
        assert_eq!(j.to_string(), r#"{"b":3,"a":{"z":1,"y":2}}"#);
    }

    #[test]
    fn python_float_repr() {
        for (f, want) in [
            (0.2, "0.2"),
            (0.99, "0.99"),
            (0.7, "0.7"),
            (0.0, "0.0"),
            (1.0, "1.0"),
            (-2.5, "-2.5"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123456789012345.6, "123456789012345.6"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1.25e-7, "1.25e-07"),
            (100.0, "100.0"),
        ] {
            assert_eq!(py_float_repr(f), want, "{f}");
        }
    }

    #[test]
    fn dumps_matches_python_defaults_and_options() {
        let v = Json::parse(r#"{"b":[1,2.0,"xé\n"],"a":null,"c":true}"#)
            .unwrap()
            .to_template_value();
        let d = |o: DumpOptions| py_dumps(&v, &o).unwrap();
        assert_eq!(
            d(DumpOptions::default()),
            r#"{"b": [1, 2.0, "xé\n"], "a": null, "c": true}"#
        );
        assert_eq!(
            d(DumpOptions {
                sort_keys: true,
                separators: Some((",".into(), ":".into())),
                ..Default::default()
            }),
            r#"{"a":null,"b":[1,2.0,"xé\n"],"c":true}"#
        );
        assert_eq!(
            d(DumpOptions {
                ensure_ascii: true,
                ..Default::default()
            }),
            "{\"b\": [1, 2.0, \"x\\u00e9\\n\"], \"a\": null, \"c\": true}"
        );
        assert_eq!(
            d(DumpOptions {
                indent: Some("  ".into()),
                ..Default::default()
            }),
            "{\n  \"b\": [\n    1,\n    2.0,\n    \"xé\\n\"\n  ],\n  \"a\": null,\n  \"c\": true\n}"
        );
        let emoji = Value::from("😀<&>'\u{1}");
        assert_eq!(
            py_dumps(
                &emoji,
                &DumpOptions {
                    ensure_ascii: true,
                    ..Default::default()
                }
            )
            .unwrap(),
            // A surrogate pair for the emoji, written in pieces so no tool folds the escapes.
            ["\"", "\\", "ud83d", "\\", "ude00<&>'", "\\", "u0001\""].concat()
        );
    }
}
