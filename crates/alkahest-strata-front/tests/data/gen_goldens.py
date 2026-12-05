"""Regenerate goldens.json: the Inkling prompt path rendered by Jinja2 and encoded by the Python
`tokenizers` package, as an independent reference for the Rust port.

The Jinja environment is set up the way Strata's serve/frontend.py ChatTemplate sets it up
(sandboxed, trim_blocks, lstrip_blocks, loop controls, no-op {% generation %}, tojson as
json.dumps(ensure_ascii=False), raise_exception); the message preparation and prompt finishing
follow Strata's serve/inkling_dialect.py and serve/server.py render_prompt / encode_prompt. This
script is written for Alkahest; it does not import Strata.

    uv venv /tmp/v && uv pip install --python /tmp/v/bin/python jinja2==3.1.6 tokenizers==0.23.3
    /tmp/v/bin/python -I gen_goldens.py TEMPLATE TOKENIZER_JSON cases.json goldens.json
"""
import json
import sys

import jinja2
import jinja2.ext
from jinja2.sandbox import ImmutableSandboxedEnvironment
from tokenizers import Tokenizer

EFFORT_LEVEL = {"none": 0.0, "minimal": 0.1, "low": 0.2, "medium": 0.7, "high": 0.9, "xhigh": 0.99, "max": 0.99}
ALIASES = {
    "none": "none", "off": "none", "no_think": "none", "disabled": "none", "false": "none", "0": "none", "0.0": "none",
    "minimal": "minimal", "min": "minimal", "low": "low", "medium": "medium", "med": "medium", "high": "high",
    "auto": "high", "default": "high", "xhigh": "xhigh", "max": "max", "maximum": "max",
}
MARK = "\ue000strata-inkling-empty-thinking\ue001"
EMPTY_THINK = "<|message_model|><|content_thinking|><|end_message|>"


class Generation(jinja2.ext.Extension):
    tags = {"generation"}

    def parse(self, parser):
        next(parser.stream)
        return parser.parse_statements(("name:endgeneration",), drop_needle=True)


class Rejected(Exception):
    pass


def env_for(source):
    def raise_exception(message):
        raise Rejected(message)

    def tojson(x, ensure_ascii=False, indent=None, separators=None, sort_keys=False):
        return json.dumps(x, ensure_ascii=ensure_ascii, indent=indent, separators=separators, sort_keys=sort_keys)

    env = ImmutableSandboxedEnvironment(trim_blocks=True, lstrip_blocks=True,
                                        extensions=["jinja2.ext.loopcontrols", Generation])
    env.filters["tojson"] = tojson
    env.globals["raise_exception"] = raise_exception
    return env.from_string(source)


def effort(value):
    if value is None or (isinstance(value, str) and not value.strip()) or value is True:
        return "low"
    if value is False:
        return "none"
    if isinstance(value, (int, float)):
        return "none" if value <= 0 else ("max" if value > 0.99 else float(value))
    key = str(value).strip().lower()
    return ALIASES[key] if key in ALIASES else effort(float(key))


def canonical(messages):
    out = []
    for m in messages:
        if not isinstance(m, dict) or not m.get("tool_calls"):
            out.append(m)
            continue
        calls, changed = [], False
        for tc in m["tool_calls"]:
            fn = dict(tc["function"])
            a = fn.get("arguments")
            if isinstance(a, str):
                changed = True
                try:
                    p = json.loads(a) if a.strip() else {}
                    fn["arguments"] = p if isinstance(p, dict) else {"value": p}
                except ValueError:
                    fn["arguments"] = {"raw": a}
            elif a is None:
                changed = True
                fn["arguments"] = {}
            calls.append({**tc, "function": fn})
        out.append({**m, "tool_calls": calls} if changed else m)
    return out


def mark_forced(messages):
    if not messages or MARK in json.dumps(messages, ensure_ascii=False):
        return messages
    last = len(messages) - 1
    return [{**m, "reasoning_content": MARK}
            if i != last and m.get("role") == "assistant" and not m.get("reasoning_content") and not m.get("name")
            and (m.get("tool_calls") or m.get("content")) else m
            for i, m in enumerate(messages)]


def text_of(content):
    if content is None:
        return ""
    if isinstance(content, str):
        return content
    return "".join(p.get("text", "") for p in content if isinstance(p, dict) and p.get("type") in ("text", "input_text", None))


def has_image(content):
    return isinstance(content, list) and any(isinstance(p, dict) and p.get("type") in ("image_url", "input_image", "image") for p in content)


def finish(prompt, has_tools, thinking):
    prompt = prompt.replace(MARK, "")
    if not prompt or thinking:
        return prompt
    if prompt.endswith(("<|content_text|>", "<|content_invoke_tool_json|>", "<|content_invoke_tool_text|>", EMPTY_THINK)):
        return prompt
    if prompt.endswith("<|message_model|>"):
        return prompt + ("<|content_thinking|><|end_message|>" if has_tools else "<|content_text|>")
    return prompt + (EMPTY_THINK if has_tools else "<|message_model|><|content_text|>")


def marks_for(literals):
    ordered = sorted(set(literals), key=lambda t: (-len(t), t))
    return {t: chr(0xF0E10 + k) for k, t in enumerate(ordered)}


def mark_deep(v, marks):
    if isinstance(v, str):
        for t, m in marks.items():
            v = v.replace(t, m)
        return v
    if isinstance(v, dict):
        return {k: mark_deep(x, marks) for k, x in v.items()}
    if isinstance(v, list):
        return [mark_deep(x, marks) for x in v]
    return v


def render(template, messages, tools, req, marks):
    word = "none" if req.get("enable_thinking") is False else effort(req.get("effort"))
    level = EFFORT_LEVEL[word] if isinstance(word, str) else word
    thinking = level > 0.0
    has_tools = bool(tools)
    messages = [{k: (v if k == "role" else mark_deep(v, marks)) for k, v in m.items()} for m in messages]
    tools = mark_deep(tools, marks) if tools else tools
    prepared = canonical(messages)
    if has_tools and not thinking:
        prepared = mark_forced(prepared)
    last = len(prepared) - 1
    prepared = [m for i, m in enumerate(prepared)
                if i == last or not (m.get("role") == "assistant" and not text_of(m.get("content")).strip()
                                     and not has_image(m.get("content")) and not m.get("tool_calls"))]
    prepared = canonical(prepared)
    rendered = template.render(messages=prepared, tools=tools, add_generation_prompt=True,
                               reasoning_effort=word, enable_thinking=thinking)
    text = finish(rendered, has_tools, thinking)
    back = {m: t for t, m in marks.items()}
    out, spans = [], []
    n = 0
    for ch in text:
        if ch in back:
            spans.append((n, n + len(back[ch])))
            out.append(back[ch])
            n += len(back[ch])
        else:
            out.append(ch)
            n += 1
    return "".join(out), spans


def encode(tok, specials, text, spans):
    """Specials are tokens unless they start inside a literal span; the runs between are BPE."""
    ids, run, pos = [], 0, 0
    order = sorted(specials, key=lambda t: -len(t))
    while pos < len(text):
        hit = next((t for t in order if text.startswith(t, pos)), None) if text[pos] == "<" else None
        if hit is None:
            pos += 1
            continue
        if not any(a <= pos < b for a, b in spans):
            if pos > run:
                ids += tok.encode(text[run:pos], add_special_tokens=False).ids
            ids.append(specials[hit])
            run = pos + len(hit)
        pos += len(hit)
    if run < len(text):
        ids += tok.encode(text[run:], add_special_tokens=False).ids
    return ids


def main(template_path, tokenizer_path, cases_path, out_path):
    template = env_for(open(template_path, encoding="utf-8").read())
    tok = Tokenizer.from_file(tokenizer_path)
    tok.encode_special_tokens = True
    specials = {t.content: i for i, t in tok.get_added_tokens_decoder().items()}
    marks = marks_for(specials)
    spec = json.load(open(cases_path, encoding="utf-8"))
    out = {}
    for case in spec["cases"]:
        if "messages" in case:
            messages = case["messages"]
        else:
            messages = json.loads(json.dumps(spec["conversations"][case["conversation"]]))[: case.get("upto")]
        if "patch" in case:
            p = case["patch"]
            messages[p["index"]][p["key"]] = p["value"]
        tools = spec["tools"][case["tools"]] if "tools" in case else None
        text, spans = render(template, messages, tools, case, marks)
        out[case["name"]] = {"prompt": text, "ids": encode(tok, specials, text, spans)}
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=1)
        f.write("\n")


if __name__ == "__main__":
    main(*sys.argv[1:5])
