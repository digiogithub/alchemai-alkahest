//! Output dialect tests, ported from Strata's `serve/test_inkling_dialect.py` to the token
//! level (a channel marker is a special token; text is the decoded text of ordinary tokens).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_strata_front::special::ChannelTag as T;
use alkahest_strata_front::{
    DialectEvent, InklingDialect, InklingStream, InklingTokenizer, Json, MessageKind, ToolCall,
    ToolChannel,
};

enum Tok<'a> {
    Tag(T),
    Text(&'a str),
}
use Tok::{Tag, Text};

#[derive(Debug, Default)]
struct Out {
    reasoning: String,
    text: String,
    calls: Vec<ToolCall>,
    events: Vec<DialectEvent>,
}

fn collect(events: Vec<DialectEvent>) -> Out {
    let mut out = Out::default();
    for ev in &events {
        match ev {
            DialectEvent::Reasoning(s) => out.reasoning.push_str(s),
            DialectEvent::Text(s) => out.text.push_str(s),
            DialectEvent::ToolCall(c) => out.calls.push(c.clone()),
            _ => {}
        }
    }
    out.events = events;
    out
}

fn run(toks: &[Tok<'_>]) -> Out {
    let mut d = InklingDialect::new();
    let mut events = Vec::new();
    for t in toks {
        events.extend(match t {
            Tag(tag) => d.feed_tag(*tag),
            Text(s) => d.feed_text(s),
        });
    }
    events.extend(d.finish());
    collect(events)
}

/// Text split into small pieces, as BPE tokens arrive.
fn pieces(s: &str, step: usize) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let idx: Vec<usize> = s.char_indices().map(|(i, _)| i).chain([s.len()]).collect();
    let mut k = 0;
    while start < s.len() {
        k = (k + step).min(idx.len() - 1);
        out.push(Text(&s[start..idx[k]]));
        start = idx[k];
    }
    out
}

#[test]
fn thinking_is_reasoning_and_text_is_text() {
    let mut toks = vec![Tag(T::MessageModel), Tag(T::ContentThinking)];
    toks.extend(pieces("Let me check 2 + 2 = 4.", 1));
    toks.extend([
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Tag(T::ContentText),
    ]);
    toks.extend(pieces("The answer is 4.", 3));
    toks.extend([Tag(T::EndMessage), Tag(T::EndSampling)]);
    let out = run(&toks);
    assert_eq!(out.reasoning, "Let me check 2 + 2 = 4.");
    assert_eq!(out.text, "The answer is 4.");
    assert!(out.calls.is_empty());
    let structural: Vec<&DialectEvent> = out
        .events
        .iter()
        .filter(|e| matches!(e, DialectEvent::MessageEnd(_) | DialectEvent::EndOfSampling))
        .collect();
    assert_eq!(
        structural,
        [
            &DialectEvent::MessageEnd(MessageKind::Thinking),
            &DialectEvent::MessageEnd(MessageKind::Text),
            &DialectEvent::EndOfSampling
        ]
    );
}

#[test]
fn tool_call_keeps_xml_characters_quotes_and_closing_tags() {
    let code = "def check(a, b):\n    xml = \"<tag attr=\\\"x\\\">a < b && c > d </parameter> </tool_call>\"\n    return xml + 'single'\n";
    let payload = serde_json::json!({
        "name": "write_file",
        "args": {"path": "src/a&b.py", "content": code, "overwrite": true, "lines": [1, 2, 3]}
    })
    .to_string();
    let mut toks = vec![Tag(T::MessageModel), Tag(T::ContentThinking)];
    toks.extend(pieces("Writing patch with < and > and </tool_call>.", 2));
    toks.extend([
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Text("write"),
        Text("_file"),
        Tag(T::ContentInvokeToolJson),
    ]);
    toks.extend(pieces(&payload, 3));
    toks.extend([Tag(T::EndMessage), Tag(T::EndSampling)]);
    let out = run(&toks);
    assert_eq!(
        out.reasoning,
        "Writing patch with < and > and </tool_call>."
    );
    assert_eq!(out.text, "");
    assert_eq!(out.calls.len(), 1);
    let call = &out.calls[0];
    assert_eq!(call.name, "write_file");
    assert_eq!(call.channel, ToolChannel::Json);
    assert!(!call.truncated);
    assert_eq!(
        call.arguments.get("path").and_then(Json::as_str),
        Some("src/a&b.py")
    );
    assert_eq!(
        call.arguments.get("content").and_then(Json::as_str),
        Some(code)
    );
    assert_eq!(call.arguments.get("overwrite"), Some(&Json::Bool(true)));
    assert_eq!(
        call.arguments.get("lines").map(Json::to_string).as_deref(),
        Some("[1,2,3]")
    );
    assert!(
        out.events
            .contains(&DialectEvent::MessageEnd(MessageKind::Tool))
    );
}

#[test]
fn parallel_tool_calls_in_one_turn() {
    let out = run(&[
        Tag(T::MessageModel),
        Text("read_file"),
        Tag(T::ContentInvokeToolJson),
        Text(r#"{"name":"read_file","args":{"path":"a.py"}}"#),
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Text("read_file"),
        Tag(T::ContentInvokeToolJson),
        Text(r#"{"name":"read_file","args":{"path":"b.py"}}"#),
        Tag(T::EndMessage),
        Tag(T::EndSampling),
    ]);
    let paths: Vec<&str> = out
        .calls
        .iter()
        .map(|c| c.arguments.get("path").and_then(Json::as_str).unwrap())
        .collect();
    assert_eq!(paths, ["a.py", "b.py"]);
}

#[test]
fn missing_content_tags_never_give_an_empty_reply() {
    // #6620 1: <|message_model|> then prose (no <|content_text|>): flushed at the newline.
    let mut toks = vec![Tag(T::MessageModel)];
    toks.extend(pieces(
        "Her er problemerne i din docker-compose-fil:\n```yaml\nservices:\n  db:\n    image: postgres:16\n```\n",
        4,
    ));
    toks.extend([Tag(T::EndMessage), Tag(T::EndSampling)]);
    let out = run(&toks);
    assert!(out.text.contains("postgres:16"));
    assert!(out.text.contains("Her er problemerne"));
    // 2: a short single-line reply without <|content_text|>.
    let out = run(&[
        Tag(T::MessageModel),
        Text("Hello world!"),
        Tag(T::EndMessage),
    ]);
    assert_eq!(out.text, "Hello world!");
    // 3: <|content_text|> straight out of thinking.
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentThinking),
        Text("internal plan"),
        Tag(T::ContentText),
        Text("Visible YAML answer."),
        Tag(T::EndMessage),
    ]);
    assert_eq!(
        (out.reasoning.as_str(), out.text.as_str()),
        ("internal plan", "Visible YAML answer.")
    );
    // 4: truncated prose in a JSON tool channel is released as text, not a bogus call.
    let out = run(&[
        Tag(T::MessageModel),
        Text("search_web"),
        Tag(T::ContentInvokeToolJson),
        Text("services:\n  db:\n    image: postgres:16"),
    ]);
    assert!(out.text.contains("postgres:16"));
    assert!(out.calls.is_empty());
    // 5: continuing straight from the prompt's <|message_model|><|content_text|> prefill.
    let out = run(&[Text("Red"), Tag(T::EndMessage), Tag(T::EndSampling)]);
    assert_eq!(out.text, "Red");
}

#[test]
fn quoted_tags_never_leak_or_truncate() {
    // #6675 token-level: ordinary tokens that spell tags are text in their channel.
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentThinking),
        Text("Hidden <|end_message|> thinking <|content_text|> still hidden"),
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Tag(T::ContentText),
        Text(
            "Literal tags: <|message_model|>, <|content_thinking|>, <|end_message|>, <|content_model_end_sampling|>",
        ),
        Tag(T::EndMessage),
        Tag(T::EndSampling),
    ]);
    assert_eq!(
        out.text,
        "Literal tags: <|message_model|>, <|content_thinking|>, <|end_message|>, <|content_model_end_sampling|>"
    );
    assert_eq!(
        out.reasoning,
        "Hidden <|end_message|> thinking <|content_text|> still hidden"
    );

    // A real <|end_message|> special inside thinking followed by more thinking text: it was
    // quoted, the thinking goes on and keeps it.
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentThinking),
        Text("a "),
        Tag(T::EndMessage),
        Text(" "),
        Text("b"),
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Tag(T::ContentText),
        Text("answer"),
        Tag(T::EndMessage),
    ]);
    assert_eq!(out.reasoning, "a <|end_message|> b");
    assert_eq!(out.text, "answer");

    // Adjacent quoted and real <|end_message|> at the end of the answer.
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentText),
        Text("The tag is "),
        Tag(T::EndMessage),
        Tag(T::EndMessage),
        Tag(T::EndSampling),
    ]);
    assert_eq!(out.text, "The tag is <|end_message|>");

    // A channel tag the state does not take is text: <|message_model|> inside text.
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentText),
        Text("x "),
        Tag(T::MessageModel),
        Text(" y"),
    ]);
    assert_eq!(out.text, "x <|message_model|> y");

    // A quoted tag inside tool-call JSON does not split the call.
    let out = run(&[
        Tag(T::MessageModel),
        Text("write_file"),
        Tag(T::ContentInvokeToolJson),
        Text(r#"{"name": "write_file", "args": {"content": "MSG = '<|message_model|>'"}}"#),
        Tag(T::EndMessage),
        Tag(T::EndSampling),
    ]);
    assert_eq!(out.calls.len(), 1);
    assert_eq!(
        out.calls[0].arguments.get("content").and_then(Json::as_str),
        Some("MSG = '<|message_model|>'")
    );
}

#[test]
fn thinking_cut_by_length_is_still_reasoning() {
    // #6682
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentThinking),
        Text("Working through the algorithm step by step"),
    ]);
    assert_eq!(out.text, "");
    assert!(out.reasoning.contains("Working through the algorithm"));
    let out = run(&[
        Tag(T::MessageModel),
        Tag(T::ContentThinking),
        Text("Internal."),
        Tag(T::EndMessage),
        Tag(T::MessageModel),
        Tag(T::ContentText),
        Text("42"),
        Tag(T::EndMessage),
    ]);
    assert_eq!(
        (out.reasoning.as_str(), out.text.as_str()),
        ("Internal.", "42")
    );
    // The held end is confirmed at the end of the output.
    assert_eq!(
        out.events.last(),
        Some(&DialectEvent::MessageEnd(MessageKind::Text))
    );
}

#[test]
fn lenient_tool_bodies() {
    use alkahest_strata_front::{ToolBody, parse_tool_body};
    let call = |name: &str, args: &str| ToolBody::Call {
        name: name.to_owned(),
        arguments: Json::parse(args).unwrap(),
    };
    let json = ToolChannel::Json;
    // Trailing garbage after the object.
    assert_eq!(
        parse_tool_body("f", r#"{"name":"f","args":{"a":1}} garbage"#, json, false),
        call("f", r#"{"a":1}"#)
    );
    // ... but a stray closing brace makes the cut invalid too, as in Python.
    assert_eq!(
        parse_tool_body("f", r#"{"name":"f","args":{"a":1}}}x"#, json, false),
        call("f", r#"{"raw":"{\"name\":\"f\",\"args\":{\"a\":1}}}x"}"#)
    );
    // "arguments" as a JSON string; name from the header.
    assert_eq!(
        parse_tool_body("g", r#"{"arguments":"{\"a\":1}"}"#, json, false),
        call("g", r#"{"a":1}"#)
    );
    // No args key: the other keys are the arguments.
    assert_eq!(
        parse_tool_body("", r#"{"name":"h","x":1}"#, json, false),
        call("h", r#"{"x":1}"#)
    );
    // Non-object args.
    assert_eq!(
        parse_tool_body("", r#"{"name":"h","args":[1]}"#, json, false),
        call("h", r#"{"value":[1]}"#)
    );
    // Unparseable body with a header.
    assert_eq!(
        parse_tool_body("k", "oops", json, false),
        call("k", r#"{"raw":"oops"}"#)
    );
    assert_eq!(
        parse_tool_body("", "oops", json, false),
        ToolBody::Text("oops".into())
    );
    // Text channel: XML function form, invoke form, free text.
    let text = ToolChannel::Text;
    assert_eq!(
        parse_tool_body(
            "",
            "<function=run>\n<parameter=cmd>\nls -l\n</parameter>\n</function>",
            text,
            false
        ),
        call("run", r#"{"cmd":"ls -l"}"#)
    );
    assert_eq!(
        parse_tool_body(
            "",
            r#"<invoke name="run"><parameter name="cmd">pwd</parameter></invoke>"#,
            text,
            false
        ),
        call("run", r#"{"cmd":"pwd"}"#)
    );
    assert_eq!(
        parse_tool_body("run", "ls", text, false),
        call("run", r#"{"input":"ls"}"#)
    );
    assert_eq!(
        parse_tool_body(
            "",
            r#"{"name":"r","args":{"q":1}}"#,
            ToolChannel::Xml,
            false
        ),
        call("r", r#"{"q":1}"#)
    );
}

#[test]
fn stream_from_real_token_ids() {
    let Ok(path) = std::env::var("ALKAHEST_STRATA_TOKENIZER") else {
        println!("note: ALKAHEST_STRATA_TOKENIZER not set; skipped");
        return;
    };
    let tok = InklingTokenizer::from_file(path).unwrap();
    let raw = concat!(
        "<|message_model|><|content_thinking|>Plan: café ☕ 😀 then call.<|end_message|>",
        "<|message_model|><|content_text|>Voilà 😀 — sure.<|end_message|>",
        "<|message_model|>get_weather<|content_invoke_tool_json|>{\"name\":\"get_weather\",\"args\":{\"city\":\"Zürich\"}}<|end_message|>",
        "<|content_model_end_sampling|>"
    );
    let ids = tok.encode(raw, true).unwrap();
    assert_eq!(ids.last(), Some(&alkahest_strata_front::EOS_ID));
    let mut stream = InklingStream::new(&tok);
    let mut events = Vec::new();
    let mut texts = Vec::new();
    for id in &ids {
        let evs = stream.push(*id).unwrap();
        for e in &evs {
            if let DialectEvent::Text(s) | DialectEvent::Reasoning(s) = e {
                texts.push(s.clone());
            }
        }
        events.extend(evs);
    }
    events.extend(stream.finish());
    let out = collect(events);
    assert_eq!(out.reasoning, "Plan: café ☕ 😀 then call.");
    assert_eq!(out.text, "Voilà 😀 — sure.");
    assert_eq!(out.calls.len(), 1);
    assert_eq!(
        out.calls[0].arguments.get("city").and_then(Json::as_str),
        Some("Zürich")
    );
    // Every piece is whole UTF-8 (no replacement characters from split emoji bytes).
    assert!(texts.iter().all(|t| !t.contains('\u{fffd}')));
    assert_eq!(out.events.last(), Some(&DialectEvent::EndOfSampling));
    // A character cut by a channel token becomes U+FFFD text, and the tag still works.
    let emoji = ["🜲", "𓀀", "ꙮ", "𝔘", "🝖"]
        .iter()
        .map(|c| tok.encode(c, false).unwrap())
        .find(|ids| ids.len() > 1)
        .expect("a character that spans byte tokens");
    let mut stream = InklingStream::new(&tok);
    let mut events = Vec::new();
    for id in [
        T::MessageModel.id(),
        T::ContentText.id(),
        emoji[0],
        T::EndMessage.id(),
        T::EndSampling.id(),
    ] {
        events.extend(stream.push(id).unwrap());
    }
    let out = collect(events);
    assert_eq!(out.text, "\u{fffd}");
    assert_eq!(out.events.last(), Some(&DialectEvent::EndOfSampling));
}
