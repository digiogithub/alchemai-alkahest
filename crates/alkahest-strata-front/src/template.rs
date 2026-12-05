//! The model's Jinja chat template, rendered like Hugging Face transformers.
//!
//! Behaviour ported from Strata's `serve/frontend.py` `ChatTemplate` (MIT, copyright 2026
//! Niko1221 and the Strata contributors, <https://github.com/Niko1221/Strata>): `trim_blocks`,
//! `lstrip_blocks`, loop controls, a no-op `{% generation %}` block, `raise_exception(message)`
//! as a typed client error, and `tojson` as Python's `json.dumps(ensure_ascii=False)` with its
//! own options (default separators, insertion order, `sort_keys`) instead of Jinja's HTML-safe
//! filter.

use std::path::Path;
use std::sync::Arc;

use minijinja::value::{Kwargs, Value, ValueKind};
use minijinja::{AutoEscape, Environment, ErrorKind, State};

use crate::error::{FrontError, Result};
use crate::json::{DumpOptions, Json, py_dumps, py_float_repr};

/// The name the template is stored under in its environment.
const NAME: &str = "chat_template";

/// A compiled chat template.
#[derive(Debug, Clone)]
pub struct ChatTemplate {
    env: Arc<Environment<'static>>,
    source: String,
}

/// The message `raise_exception` was called with, carried as the source of the render error.
#[derive(Debug)]
struct Raised(String);

impl std::fmt::Display for Raised {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Raised {}

impl ChatTemplate {
    /// Compile a template from its source.
    pub fn new(source: &str) -> Result<Self> {
        let mut env = Environment::new();
        env.set_syntax(
            minijinja::syntax::SyntaxConfig::builder()
                .trim_blocks(true)
                .lstrip_blocks(true)
                // Jinja2's default: one trailing newline of the source is dropped.
                .keep_trailing_newline(false)
                .build()?,
        );
        // transformers renders chat templates without HTML escaping.
        env.set_auto_escape_callback(|_| AutoEscape::None);
        env.set_formatter(python_formatter);
        env.add_function("raise_exception", raise_exception);
        env.add_filter("tojson", tojson);
        env.add_template_owned(NAME, strip_generation_tags(source))?;
        Ok(ChatTemplate {
            env: Arc::new(env),
            source: source.to_owned(),
        })
    }

    /// Read and compile a template file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let source = std::fs::read_to_string(path).map_err(|source| FrontError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::new(&source)
    }

    /// The template's source as given (before the `{% generation %}` rewrite).
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether this is Inkling 2's template (Strata's detection: its tool-call or tool
    /// declaration markers appear in the source).
    pub fn is_inkling(&self) -> bool {
        self.source.contains("<|content_invoke_tool_json|>")
            || self.source.contains("tool_declare<|content_xml|>")
    }

    /// Render with `messages`, `tools` (`None` renders as Python's `None`),
    /// `add_generation_prompt = true` and the extra variables in `vars` (for example
    /// `reasoning_effort`). This is the template call only; Inkling's message preparation and
    /// prompt finishing are in [`crate::prompt`].
    pub fn render(
        &self,
        messages: &[Json],
        tools: Option<&[Json]>,
        vars: &[(String, Json)],
    ) -> Result<String> {
        let mut ctx: Vec<(String, Value)> = Vec::with_capacity(vars.len() + 3);
        ctx.push((
            "messages".into(),
            Value::from(
                messages
                    .iter()
                    .map(Json::to_template_value)
                    .collect::<Vec<_>>(),
            ),
        ));
        ctx.push((
            "tools".into(),
            match tools {
                Some(t) => Value::from(t.iter().map(Json::to_template_value).collect::<Vec<_>>()),
                None => Value::from(()),
            },
        ));
        ctx.push(("add_generation_prompt".into(), Value::from(true)));
        for (k, v) in vars {
            if let Some(slot) = ctx.iter_mut().find(|(name, _)| name == k) {
                slot.1 = v.to_template_value();
            } else {
                ctx.push((k.clone(), v.to_template_value()));
            }
        }
        self.render_context(Value::from_pairs(ctx))
    }

    /// Render with an arbitrary context value (a map of template variables).
    pub fn render_context(&self, ctx: Value) -> Result<String> {
        let tmpl = self.env.get_template(NAME)?;
        tmpl.render(ctx).map_err(classify)
    }
}

/// A template error raised by `raise_exception` becomes [`FrontError::TemplateRejected`].
fn classify(err: minijinja::Error) -> FrontError {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(e) = cur {
        if let Some(raised) = e.downcast_ref::<Raised>() {
            return FrontError::TemplateRejected(raised.0.clone());
        }
        cur = e.source();
    }
    FrontError::Template(err)
}

/// `raise_exception(message)`: abort the render with the template's own message.
fn raise_exception(message: Value) -> std::result::Result<Value, minijinja::Error> {
    let text = match message.as_str() {
        Some(s) => s.to_owned(),
        None => message.to_string(),
    };
    Err(
        minijinja::Error::new(ErrorKind::InvalidOperation, "raise_exception called")
            .with_source(Raised(text)),
    )
}

/// `tojson(x, ensure_ascii=False, indent=None, separators=None, sort_keys=False)` with Python's
/// `json.dumps` semantics (Strata's override of Jinja's filter).
fn tojson(
    value: &Value,
    ensure_ascii: Option<Value>,
    indent: Option<Value>,
    separators: Option<Value>,
    kwargs: Kwargs,
) -> std::result::Result<Value, minijinja::Error> {
    // MiniJinja functions take at most five arguments: `sort_keys` is keyword-only here (nobody
    // passes it as Python's fifth positional argument).
    let sort_keys = None;
    let pick =
        |pos: Option<Value>, name: &str| -> std::result::Result<Option<Value>, minijinja::Error> {
            match pos {
                Some(v) => Ok(Some(v)),
                None => kwargs.get::<Option<Value>>(name),
            }
        };
    let ensure_ascii = pick(ensure_ascii, "ensure_ascii")?.is_some_and(|v| v.is_true());
    let sort_keys = pick(sort_keys, "sort_keys")?.is_some_and(|v| v.is_true());
    let indent = match pick(indent, "indent")? {
        None => None,
        Some(v) if v.is_none() || v.is_undefined() => None,
        Some(v) if v.kind() == ValueKind::String => Some(v.as_str().unwrap_or_default().to_owned()),
        Some(v) => {
            let n = v.as_i64().ok_or_else(|| {
                minijinja::Error::new(
                    ErrorKind::InvalidOperation,
                    "tojson: indent must be an int or a string",
                )
            })?;
            Some(" ".repeat(usize::try_from(n).unwrap_or(0)))
        }
    };
    let separators = match pick(separators, "separators")? {
        None => None,
        Some(v) if v.is_none() || v.is_undefined() => None,
        Some(v) => {
            let parts: Vec<Value> = v.try_iter()?.collect();
            match parts.as_slice() {
                [a, b] if a.as_str().is_some() && b.as_str().is_some() => Some((
                    a.as_str().unwrap_or_default().to_owned(),
                    b.as_str().unwrap_or_default().to_owned(),
                )),
                _ => {
                    return Err(minijinja::Error::new(
                        ErrorKind::InvalidOperation,
                        "tojson: separators must be a pair of strings",
                    ));
                }
            }
        }
    };
    kwargs.assert_all_used()?;
    let opts = DumpOptions {
        ensure_ascii,
        indent,
        separators,
        sort_keys,
    };
    py_dumps(value, &opts)
        .map(Value::from)
        .map_err(|msg| minijinja::Error::new(ErrorKind::InvalidOperation, format!("tojson: {msg}")))
}

/// Output formatting as Jinja2 under Python: floats print as Python's `str(float)` (`0.2`,
/// `1e-05`, `1e+16`), `None`, `True` and `False` as Python spells them; everything else as
/// MiniJinja's default.
fn python_formatter(
    out: &mut minijinja::Output<'_>,
    state: &mut State<'_, '_>,
    value: &Value,
) -> std::result::Result<(), minijinja::Error> {
    if value.kind() == ValueKind::Number
        && !value.is_integer()
        && let Ok(f) = f64::try_from(value.clone())
    {
        return out
            .write_str(&py_float_repr(f))
            .map_err(|_| minijinja::Error::new(ErrorKind::WriteFailure, "formatter"));
    }
    let python = match value.kind() {
        // Jinja2 prints Python's `None`, `True` and `False`.
        ValueKind::None => Some("None"),
        ValueKind::Bool if value.is_true() => Some("True"),
        ValueKind::Bool => Some("False"),
        _ => None,
    };
    if let Some(text) = python {
        return out
            .write_str(text)
            .map_err(|_| minijinja::Error::new(ErrorKind::WriteFailure, "formatter"));
    }
    minijinja::escape_formatter(out, state, value)
}

/// Replace `{% generation %}` / `{% endgeneration %}` (any whitespace-control form) with an
/// always-true `if` block that keeps the same `-` / `+` markers, so whitespace handling is
/// exactly that of the transformers no-op extension.
fn strip_generation_tags(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find("{%") {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find("%}") else {
            out.push_str(tail);
            return out;
        };
        let tag = &tail[..end + 2];
        let inner = &tag[2..tag.len() - 2];
        let (open_mark, body) = split_marker_front(inner);
        let (body, close_mark) = split_marker_back(body);
        match body.trim() {
            "generation" => {
                out.push_str(&format!("{{%{open_mark} if true {close_mark}%}}"));
            }
            "endgeneration" => {
                out.push_str(&format!("{{%{open_mark} endif {close_mark}%}}"));
            }
            _ => out.push_str(tag),
        }
        rest = &tail[end + 2..];
    }
    out.push_str(rest);
    out
}

fn split_marker_front(s: &str) -> (&str, &str) {
    match s.as_bytes().first() {
        Some(b'-' | b'+') => (&s[..1], &s[1..]),
        _ => ("", s),
    }
}

fn split_marker_back(s: &str) -> (&str, &str) {
    match s.as_bytes().last() {
        Some(b'-' | b'+') => (&s[..s.len() - 1], &s[s.len() - 1..]),
        _ => (s, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(src: &str, vars: &[(&str, Json)]) -> Result<String> {
        let t = ChatTemplate::new(src)?;
        let vars: Vec<(String, Json)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect();
        t.render(&[], None, &vars)
    }

    #[test]
    fn generation_tags_are_rewritten_with_their_markers() {
        assert_eq!(
            strip_generation_tags("a{%- generation -%}b{% endgeneration %}c{%generation%}"),
            "a{%- if true -%}b{% endif %}c{% if true %}"
        );
        assert_eq!(
            render("x {%- generation -%} y {%- endgeneration -%} z", &[]).unwrap(),
            "xyz"
        );
    }

    #[test]
    fn raise_exception_is_a_typed_rejection_even_inside_a_macro() {
        let src = "{% macro m() %}{{ raise_exception('No user query') }}{% endmacro %}{{ m() }}";
        match render(src, &[]) {
            Err(FrontError::TemplateRejected(msg)) => assert_eq!(msg, "No user query"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn jinja_features_the_inkling_template_uses() {
        let src = concat!(
            "{%- set ns = namespace(items=[]) -%}",
            "{%- for x in [3, 1, 2] -%}{%- if x == 1 -%}{%- continue -%}{%- endif -%}",
            "{%- set ns.items = ns.items + [x] -%}{%- endfor -%}",
            "{{ ns.items | tojson }}|",
            "{%- set block -%}  in {{ 'side' | trim }} {%- endset -%}",
            "[{{ block }}]|{{ d | dictsort(case_sensitive=true) | tojson }}|",
            "{{ d is mapping }}{{ 'a' is string }}{{ '0.5' | float }}|{{ 0.2 }} {{ 0.99 }} {{ 0.7 }}|",
            "{{ none }}|{{ {'b': 1, 'a': [1, 2.0]} | tojson(separators=(',', ':')) }}|",
            "{{ {'b': 1, 'a': 2} | tojson(sort_keys=true) }}|{{ '<&>' | tojson }}",
        );
        let d = Json::parse(r#"{"b":1,"B":2,"a":3}"#).unwrap();
        assert_eq!(
            render(src, &[("d", d)]).unwrap(),
            concat!(
                "[3, 2]|[in side]|[[\"B\", 2], [\"a\", 3], [\"b\", 1]]|",
                "TrueTrue0.5|0.2 0.99 0.7|None|{\"b\":1,\"a\":[1,2.0]}|",
                "{\"a\": 2, \"b\": 1}|\"<&>\""
            )
        );
    }

    #[test]
    fn trim_and_lstrip_blocks_like_transformers() {
        let src =
            "{% if true %}\n    a\n{% endif %}\n{% for i in [1] %}\n  {{ i }}\n{% endfor %}\n";
        assert_eq!(render(src, &[]).unwrap(), "    a\n  1\n");
    }
}
