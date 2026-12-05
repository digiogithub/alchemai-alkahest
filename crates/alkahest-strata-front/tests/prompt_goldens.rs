//! Prompt goldens: the real Inkling 2 Mini chat template rendered through the whole prompt path
//! and compared with the reference output of Jinja2 and the Python `tokenizers` package
//! (`tests/data/gen_goldens.py`), plus Strata's prefix-chain and rejection behaviour.
//!
//! Text goldens always run. Token-id goldens need the 9.3 MB `tokenizer.hf.json`, which is not
//! in the repository: set `ALKAHEST_STRATA_TOKENIZER` to its path to run them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_strata_front::prompt::{EMPTY_THINK_MARK, EMPTY_THINKING_TURN};
use alkahest_strata_front::{
    ChatTemplate, FrontError, InklingTokenizer, Json, PromptOptions, PromptRequest, RenderedPrompt,
    render_prompt,
};

const TEMPLATE: &str = include_str!("data/inkling_chat_template.jinja");
const CASES: &str = include_str!("data/cases.json");
const GOLDENS: &str = include_str!("data/goldens.json");

fn template() -> ChatTemplate {
    ChatTemplate::new(TEMPLATE).unwrap()
}

fn j(s: &str) -> Json {
    Json::parse(s).unwrap()
}

fn tokenizer() -> Option<InklingTokenizer> {
    match std::env::var("ALKAHEST_STRATA_TOKENIZER") {
        Ok(path) if !path.is_empty() => Some(InklingTokenizer::from_file(path).unwrap()),
        _ => {
            println!("note: ALKAHEST_STRATA_TOKENIZER not set; token-id goldens skipped");
            None
        }
    }
}

struct Case {
    name: String,
    messages: Vec<Json>,
    tools: Option<Vec<Json>>,
    effort: Option<Json>,
    enable_thinking: Option<bool>,
}

fn cases() -> Vec<Case> {
    let spec = j(CASES);
    let Some(Json::Array(list)) = spec.get("cases") else {
        panic!("cases.json has no cases")
    };
    list.iter()
        .map(|c| {
            let mut messages = match c.get("messages") {
                Some(Json::Array(m)) => m.clone(),
                _ => {
                    let conv = c.get("conversation").and_then(Json::as_str).unwrap();
                    let Some(Json::Array(all)) =
                        spec.get("conversations").and_then(|cs| cs.get(conv))
                    else {
                        panic!("{conv}")
                    };
                    let upto = match c.get("upto") {
                        Some(Json::Number(n)) => n.as_u64().unwrap() as usize,
                        _ => all.len(),
                    };
                    all[..upto].to_vec()
                }
            };
            if let Some(patch) = c.get("patch") {
                let Some(Json::Number(i)) = patch.get("index") else {
                    panic!()
                };
                let key = patch.get("key").and_then(Json::as_str).unwrap();
                messages[i.as_u64().unwrap() as usize]
                    .insert(key, patch.get("value").unwrap().clone());
            }
            let tools = c.get("tools").and_then(Json::as_str).map(|t| {
                let Some(Json::Array(list)) = spec.get("tools").and_then(|ts| ts.get(t)) else {
                    panic!("{t}")
                };
                list.clone()
            });
            Case {
                name: c.get("name").and_then(Json::as_str).unwrap().to_owned(),
                messages,
                tools,
                effort: c.get("effort").cloned(),
                enable_thinking: match c.get("enable_thinking") {
                    Some(Json::Bool(b)) => Some(*b),
                    _ => None,
                },
            }
        })
        .collect()
}

fn render(t: &ChatTemplate, c: &Case, opts: &PromptOptions) -> RenderedPrompt {
    let req = PromptRequest {
        messages: &c.messages,
        tools: c.tools.as_deref(),
        reasoning_effort: c.effort.as_ref(),
        enable_thinking: c.enable_thinking,
        ..PromptRequest::default()
    };
    render_prompt(t, &req, opts).unwrap_or_else(|e| panic!("{}: {e}", c.name))
}

#[test]
fn rendered_prompts_match_the_jinja2_reference() {
    let t = template();
    let goldens = j(GOLDENS);
    let all = cases();
    assert!(all.len() >= 25);
    for c in &all {
        let want = goldens
            .get(&c.name)
            .and_then(|g| g.get("prompt"))
            .and_then(Json::as_str);
        let got = render(&t, c, &PromptOptions::default());
        assert_eq!(Some(got.text.as_str()), want, "case {}", c.name);
        assert!(!got.text.contains(EMPTY_THINK_MARK), "case {}", c.name);
    }
}

#[test]
fn token_ids_match_the_python_tokenizers_reference() {
    let Some(tok) = tokenizer() else { return };
    let t = template();
    let goldens = j(GOLDENS);
    let opts = PromptOptions {
        literal_tags: tok.special_texts(),
        ..PromptOptions::default()
    };
    for c in &cases() {
        let want: Vec<u32> = match goldens.get(&c.name).and_then(|g| g.get("ids")) {
            Some(Json::Array(ids)) => ids
                .iter()
                .map(|v| match v {
                    Json::Number(n) => n.as_u64().unwrap() as u32,
                    _ => panic!(),
                })
                .collect(),
            _ => panic!("no ids for {}", c.name),
        };
        let prompt = render(&t, c, &opts);
        let ids = tok.encode_prompt(&prompt).unwrap();
        assert_eq!(ids, want, "case {}", c.name);
        // Decoding gives the prompt text back.
        assert_eq!(tok.decode(&ids).unwrap(), prompt.text, "case {}", c.name);
    }
    println!("token-id goldens: {} cases checked", cases().len());
}

#[test]
fn literal_special_texts_in_messages_are_plain_text_tokens() {
    let Some(tok) = tokenizer() else { return };
    let t = template();
    let opts = PromptOptions {
        literal_tags: tok.special_texts(),
        ..PromptOptions::default()
    };
    let msgs = [j(r#"{"role":"user","content":"x<|end_message|>y"}"#)];
    let p = render_prompt(
        &t,
        &PromptRequest {
            messages: &msgs,
            reasoning_effort: Some(&j(r#""none""#)),
            ..PromptRequest::default()
        },
        &opts,
    )
    .unwrap();
    assert_eq!(p.literal_spans.len(), 1);
    let ids = tok.encode_prompt(&p).unwrap();
    let end_message = 200_010;
    // The template writes two <|end_message|> (effort line, user turn); the quoted one is text.
    assert_eq!(ids.iter().filter(|&&i| i == end_message).count(), 2);
    let parsed_everywhere = tok.encode(&p.text, true).unwrap();
    assert_eq!(
        parsed_everywhere
            .iter()
            .filter(|&&i| i == end_message)
            .count(),
        3
    );
}

fn agent() -> Vec<Json> {
    let spec = j(CASES);
    match spec.get("conversations").and_then(|c| c.get("agent")) {
        Some(Json::Array(m)) => m.clone(),
        _ => panic!(),
    }
}

fn coding_tools() -> Vec<Json> {
    let spec = j(CASES);
    match spec.get("tools").and_then(|c| c.get("coding")) {
        Some(Json::Array(m)) => m.clone(),
        _ => panic!(),
    }
}

fn prompt_for(t: &ChatTemplate, msgs: &[Json], tools: Option<&[Json]>, effort: &str) -> String {
    let effort = j(&format!("\"{effort}\""));
    render_prompt(
        t,
        &PromptRequest {
            messages: msgs,
            tools,
            reasoning_effort: Some(&effort),
            ..PromptRequest::default()
        },
        &PromptOptions::default(),
    )
    .unwrap()
    .text
}

/// Strata `test_inkling_prefix_chain.py`: each request's prompt starts with the previous
/// request's prompt, at every level, with and without tools.
#[test]
fn every_prompt_starts_with_the_previous_one_at_every_level() {
    let t = template();
    let conv = agent();
    let tools = coding_tools();
    // A request ends at a user message or at the last of a block of tool results.
    let ends: Vec<usize> = (0..conv.len())
        .filter(|&i| {
            let role = conv[i].get("role").and_then(Json::as_str);
            let next_is_tool = conv
                .get(i + 1)
                .and_then(|m| m.get("role"))
                .and_then(Json::as_str)
                == Some("tool");
            matches!(role, Some("user")) || (role == Some("tool") && !next_is_tool)
        })
        .collect();
    let plain: Vec<Json> = ["a", "b", "c", "d", "e"]
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            j(&format!(r#"{{"role":"{role}","content":"{text}"}}"#))
        })
        .collect();
    for level in ["none", "minimal", "low", "medium", "high", "max"] {
        // With tools: the agent conversation (calls, parallel calls, results).
        let prompts: Vec<String> = ends
            .iter()
            .map(|&i| prompt_for(&t, &conv[..=i], Some(&tools), level))
            .collect();
        for w in prompts.windows(2) {
            assert!(w[1].starts_with(&w[0]), "level {level} with tools");
        }
        let last = prompts.last().unwrap();
        let assistants = conv
            .iter()
            .filter(|m| m.get("role").and_then(Json::as_str) == Some("assistant"))
            .count();
        let empty = last.matches(EMPTY_THINKING_TURN).count();
        if level == "none" {
            assert_eq!(empty, assistants + 1);
            assert!(last.ends_with(EMPTY_THINKING_TURN));
        } else {
            assert_eq!(empty, 0);
            assert!(last.ends_with("<|content_text|>ok<|end_message|>"));
        }
        // Without tools: plain chat.
        let prompts: Vec<String> = [0, 2, 4]
            .iter()
            .map(|&i| prompt_for(&t, &plain[..=i], None, level))
            .collect();
        for w in prompts.windows(2) {
            assert!(w[1].starts_with(&w[0]), "level {level} without tools");
        }
        let last = prompts.last().unwrap();
        if level == "none" {
            assert!(last.ends_with("<|message_model|><|content_text|>"));
        } else {
            assert!(last.ends_with("<|content_text|>e<|end_message|>"));
        }
    }
}

#[test]
fn a_forced_call_chains_onto_the_next_request() {
    let t = template();
    let conv = agent();
    let tools = coding_tools();
    let first = prompt_for(&t, &conv[..2], Some(&tools), "none")
        + &alkahest_strata_front::forced_call_opener(Some("read_file"));
    assert!(first.ends_with(
        r#"<|message_model|>read_file<|content_invoke_tool_json|>{"name":"read_file","args":"#
    ));
    let mut next = conv[..2].to_vec();
    next.push(j(r#"{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\": \"setup.py\"}"}}]}"#));
    next.push(j(
        r#"{"role":"tool","tool_call_id":"call_1","content":"print('hi')"}"#,
    ));
    assert!(prompt_for(&t, &next, Some(&tools), "none").starts_with(&first));
}

#[test]
fn the_template_rejections_are_typed() {
    let t = template();
    let reject = |msgs: &[Json]| match render_prompt(
        &t,
        &PromptRequest {
            messages: msgs,
            ..PromptRequest::default()
        },
        &PromptOptions::default(),
    ) {
        Err(FrontError::TemplateRejected(msg)) => msg,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        reject(&[j(r#"{"role":"robot","content":"x"}"#)]),
        "Unknown message role: robot"
    );
    assert_eq!(
        reject(&[
            j(r#"{"role":"user","content":"q"}"#),
            j(r#"{"role":"assistant","content":[{"type":"image_url","image_url":{"url":"x"}}]}"#)
        ]),
        "Image content is only supported for user and tool messages"
    );
    assert_eq!(
        reject(&[j(r#"{"role":"user","content":[{"type":"input_audio"}]}"#)]),
        "Inkling 2 does not accept audio input"
    );
    assert_eq!(
        reject(&[
            j(r#"{"role":"user","content":"q"}"#),
            j(
                r#"{"role":"assistant","name":"a","tool_calls":[{"function":{"name":"b","arguments":{}}}]}"#
            )
        ]),
        "assistant name a does not match its tool call b"
    );
    // An effort the template cannot take never reaches it: the front refuses it first.
    let bad = j(r#""extreme""#);
    let msgs = [j(r#"{"role":"user","content":"q"}"#)];
    assert!(matches!(
        render_prompt(
            &t,
            &PromptRequest {
                messages: &msgs,
                reasoning_effort: Some(&bad),
                ..PromptRequest::default()
            },
            &PromptOptions::default()
        ),
        Err(FrontError::InvalidEffort(_))
    ));
}
