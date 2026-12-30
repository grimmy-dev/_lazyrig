//! The `chat-completions` dialect: `POST {base_url}/chat/completions`, streamed as SSE chunks of JSON.

use std::borrow::Cow;

use bytes::Bytes;
use lazyrig_core::{
    event::CredError,
    prompt::{Frame, Msg, Part, StopReason, ToolCall, ToolDef, UsageDelta},
    provider::{Effort, ProviderName, ProviderRecord},
};
use lazyrig_ports::{ModelCall, ModelError};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{error::http_error, send::Request};

/// Endpoint path under `base_url`.
const PATH: &str = "/chat/completions";
/// Model list path under `base_url`.
const MODELS_PATH: &str = "/models";
/// Most calls in one step.
const CALLS_MAX: usize = 64;
/// Most bytes of all names and arguments in one step.
const ARGS_MAX: usize = 1 << 20;
/// The payload that ends the stream.
const DONE: &[u8] = b"[DONE]";

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    stream: bool,
    stream_options: StreamOptions,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    /// Left out when the model only called tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<CallOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

#[derive(Serialize)]
struct CallOut<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: FunctionOut<'a>,
    /// Gemini's signature. It refuses the next step when this does not come back.
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_content: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct FunctionOut<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct Tool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: FunctionDef<'a>,
}

#[derive(Serialize)]
struct FunctionDef<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a RawValue,
}

/// Builds the POST for `call`: URL and JSON body. The key header comes later, from `authorize`.
pub(super) fn encode(call: &ModelCall<'_>) -> Result<Request, ModelError> {
    let body = Body {
        model: call.model,
        messages: messages(call.system, call.messages)?,
        tools: tools(call.tools)?,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: call.generation.max_output,
        temperature: call.generation.temperature,
        reasoning_effort: effort(call.generation.effort),
    };
    let body = serde_json::to_vec(&body)
        .map_err(|_| ModelError::Decode("request body did not encode".into()))?;

    let mut headers = HeaderMap::with_capacity(3);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));

    Ok(Request {
        provider: call.provider.name.clone(),
        url: endpoint(call.provider, PATH),
        headers,
        body: Bytes::from(body),
    })
}

pub(super) fn models_url(record: &ProviderRecord) -> String {
    endpoint(record, MODELS_PATH)
}

/// `path` under the provider's `base_url`.
fn endpoint(record: &ProviderRecord, path: &str) -> String {
    format!("{}{path}", record.base_url.trim_end_matches('/'))
}

/// Adds `Authorization: Bearer <key>`, marked sensitive so no debug print shows it.
pub(super) fn authorize(
    provider: &ProviderName,
    headers: &mut HeaderMap,
    key: &str,
) -> Result<(), ModelError> {
    let mut auth =
        HeaderValue::try_from(format!("Bearer {key}")).map_err(|_| ModelError::Credential {
            provider: provider.clone(),
            kind: CredError::Unreadable,
        })?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);
    Ok(())
}

/// The messages of the call. On this wire the system prompt is the first one, and each tool result is one of
/// its own.
fn messages<'a>(system: &'a str, msgs: &'a [Msg]) -> Result<Vec<Message<'a>>, ModelError> {
    let mut out = Vec::with_capacity(msgs.len() + 1);
    if !system.is_empty() {
        out.push(Message {
            role: "system",
            content: Some(Cow::Borrowed(system)),
            tool_calls: Vec::new(),
            tool_call_id: None,
        });
    }
    for msg in msgs {
        match msg {
            Msg::User(parts) => out.push(message("user", parts)?),
            Msg::Assistant(parts) => out.push(message("assistant", parts)?),
            Msg::Tool(results) => out.extend(results.iter().map(|result| Message {
                role: "tool",
                content: Some(Cow::Borrowed(&result.text)),
                tool_calls: Vec::new(),
                tool_call_id: Some(&result.call_id),
            })),
        }
    }
    Ok(out)
}

/// One message; text parts join into one string, borrowed when there is one part.
fn message<'a>(role: &'static str, parts: &'a [Part]) -> Result<Message<'a>, ModelError> {
    let mut content: Option<Cow<'a, str>> = None;
    let mut tool_calls = Vec::new();
    for part in parts {
        match part {
            Part::Text { text } => match &mut content {
                None => content = Some(Cow::Borrowed(text)),
                Some(joined) => joined.to_mut().push_str(text),
            },
            Part::Call(call) => tool_calls.push(CallOut {
                id: &call.id,
                kind: "function",
                function: FunctionOut {
                    name: &call.name,
                    arguments: &call.args,
                },
                extra_content: call.extra.as_deref().map(raw).transpose()?,
            }),
        }
    }
    Ok(Message {
        role,
        content,
        tool_calls,
        tool_call_id: None,
    })
}

/// The tools offered with the call.
fn tools(defs: &[ToolDef]) -> Result<Vec<Tool<'_>>, ModelError> {
    defs.iter()
        .map(|def| {
            Ok(Tool {
                kind: "function",
                function: FunctionDef {
                    name: def.name,
                    description: def.description,
                    parameters: raw(def.params)?,
                },
            })
        })
        .collect()
}

/// JSON text that goes into the body as it is.
fn raw(json: &str) -> Result<&RawValue, ModelError> {
    serde_json::from_str(json).map_err(|_| ModelError::Decode("request part is not JSON".into()))
}

/// `Medium` is the provider default, so it is not sent.
fn effort(effort: Effort) -> Option<&'static str> {
    match effort {
        Effort::Low => Some("low"),
        Effort::Medium => None,
        Effort::High | Effort::XHigh | Effort::Max => Some("high"),
    }
}

#[derive(Deserialize)]
struct Chunk<'a> {
    #[serde(default, borrow)]
    choices: Vec<Choice<'a>>,
    usage: Option<WireUsage>,
    #[serde(borrow)]
    error: Option<WireError<'a>>,
}

#[derive(Deserialize)]
struct Choice<'a> {
    #[serde(borrow)]
    delta: Option<Delta<'a>>,
    #[serde(borrow)]
    finish_reason: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Delta<'a> {
    #[serde(borrow)]
    content: Option<Cow<'a, str>>,
    #[serde(borrow)]
    tool_calls: Option<Vec<CallDelta<'a>>>,
}

/// A piece of a tool call. The first piece has the id and the name, later ones add to the arguments.
#[derive(Deserialize)]
struct CallDelta<'a> {
    index: Option<u32>,
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    function: Option<FunctionDelta<'a>>,
    #[serde(borrow)]
    extra_content: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct FunctionDelta<'a> {
    #[serde(borrow)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow)]
    arguments: Option<Cow<'a, str>>,
}

/// A call being put together.
struct Draft {
    index: Option<u32>,
    id: String,
    name: String,
    args: String,
    extra: Option<Box<str>>,
}

#[derive(Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
    prompt_tokens_details: Option<Details>,
}

#[derive(Deserialize)]
struct Details {
    cached_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct WireError<'a> {
    #[serde(borrow)]
    message: Option<Cow<'a, str>>,
    code: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Envelope {
    error: OwnedError,
}

#[derive(Deserialize)]
struct OwnedError {
    message: Option<String>,
}

/// Stream state of one attempt. The calls, the stop reason and the usage are held until the stream ends.
pub(crate) struct Decoder {
    provider: ProviderName,
    stop: Option<StopReason>,
    usage: Option<UsageDelta>,
    calls: Vec<Draft>,
    done: bool,
}

impl Decoder {
    pub(super) fn new(provider: ProviderName) -> Self {
        Self {
            provider,
            stop: None,
            usage: None,
            calls: Vec::new(),
            done: false,
        }
    }

    pub(super) fn event(&mut self, data: &[u8], out: &mut Vec<Frame>) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        if data == DONE {
            self.finish(out);
            return Ok(());
        }
        // The serde message can quote the payload, so only its kind and column are kept.
        let chunk: Chunk<'_> = serde_json::from_slice(data).map_err(|e| {
            ModelError::Decode(
                format!("bad chunk: {:?} at column {}", e.classify(), e.column()).into(),
            )
        })?;
        if let Some(err) = chunk.error {
            let status = err
                .code
                .and_then(|code| code.as_u64())
                .and_then(|code| u16::try_from(code).ok())
                .filter(|code| (100..=599).contains(code));
            let message = err.message.as_deref().unwrap_or("error in stream");
            return Err(http_error(&self.provider, status, message, false, None));
        }
        if let Some(usage) = chunk.usage {
            self.usage = Some(usage_delta(&usage));
        }
        if let Some(choice) = chunk.choices.into_iter().next() {
            if let Some(delta) = choice.delta {
                if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                    out.push(Frame::Text(text.into()));
                }
                for piece in delta.tool_calls.into_iter().flatten() {
                    self.add_call(piece)?;
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.stop = Some(stop_reason(&reason));
            }
        }
        Ok(())
    }

    pub(super) fn end(&mut self, out: &mut Vec<Frame>) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        // Some servers close after the finish chunk and send no `[DONE]`.
        if self.stop.is_some() {
            self.finish(out);
            return Ok(());
        }
        Err(ModelError::Truncated { bytes: 0 })
    }

    /// Adds a piece to its call, or starts a call. Some servers give every call the index 0 or none, so a
    /// new id starts a call too.
    fn add_call(&mut self, piece: CallDelta<'_>) -> Result<(), ModelError> {
        let id = piece.id.unwrap_or_default();
        let open = match piece.index {
            Some(_) => self.calls.iter().rposition(|c| c.index == piece.index),
            None => self.calls.len().checked_sub(1),
        };
        let known = open.filter(|at| id.is_empty() || self.calls[*at].id == *id);
        let at = known.unwrap_or_else(|| {
            self.calls.push(Draft {
                index: piece.index,
                id: id.into_owned(),
                name: String::new(),
                args: String::new(),
                extra: None,
            });
            self.calls.len() - 1
        });
        let call = &mut self.calls[at];
        if let Some(function) = piece.function {
            call.name.push_str(&function.name.unwrap_or_default());
            call.args.push_str(&function.arguments.unwrap_or_default());
        }
        if let Some(extra) = piece.extra_content {
            call.extra = Some(extra.get().into());
        }
        let bytes: usize = self.calls.iter().map(|c| c.name.len() + c.args.len()).sum();
        if self.calls.len() > CALLS_MAX || bytes > ARGS_MAX {
            return Err(ModelError::Decode("too many tool calls in one step".into()));
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<Frame>) {
        let mut stop = self.stop.unwrap_or(StopReason::End);
        // A step cut at its token limit can hold half a call, so its calls are dropped.
        if matches!(stop, StopReason::End | StopReason::ToolUse) {
            // Some servers say `stop` for a step with calls.
            stop = if self.calls.is_empty() {
                StopReason::End
            } else {
                StopReason::ToolUse
            };
            for (n, call) in self.calls.drain(..).enumerate() {
                out.push(Frame::Call(Box::new(whole_call(n, call))));
            }
        }
        if let Some(usage) = self.usage.take() {
            out.push(Frame::Usage(usage));
        }
        out.push(Frame::Done(stop));
        self.done = true;
    }
}

/// The finished call. An id or arguments the server left out are filled in, so the call can be sent back.
fn whole_call(n: usize, call: Draft) -> ToolCall {
    let (mut id, mut args) = (call.id, call.args);
    if id.is_empty() {
        // Not a form any provider uses, so it cannot meet an id the server gave.
        id = format!("lazyrig_{n}");
    }
    if args.is_empty() {
        args.push_str("{}");
    }
    ToolCall {
        id: id.into(),
        name: call.name.into(),
        args: args.into(),
        extra: call.extra,
    }
}

fn usage_delta(usage: &WireUsage) -> UsageDelta {
    let prompt = usage.prompt_tokens.unwrap_or(0);
    let cached = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens)
        .unwrap_or(0);
    UsageDelta {
        input: prompt.saturating_sub(cached),
        output: usage.completion_tokens.unwrap_or(0),
        cache_read: cached,
        cache_write: 0,
    }
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        _ => StopReason::End,
    }
}

/// The provider's message from an error body: `{"error":{"message"}}` or a one-item array of it.
pub(super) fn error_message(body: &[u8]) -> Option<String> {
    // Serde also reads a struct from an array, so the shape is picked by the first byte.
    let first = body.iter().find(|b| !b.is_ascii_whitespace())?;
    let envelope = if *first == b'[' {
        serde_json::from_slice::<Vec<Envelope>>(body)
            .ok()?
            .into_iter()
            .next()?
    } else {
        serde_json::from_slice::<Envelope>(body).ok()?
    };
    envelope.error.message
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        prompt::ToolResult,
        provider::{Dialect, Generation},
    };

    use super::*;

    fn gemini() -> ProviderName {
        "gemini".parse().unwrap()
    }

    fn decode(payloads: &[&str]) -> (Vec<Frame>, Result<(), ModelError>) {
        let mut decoder = Decoder::new(gemini());
        let mut out = Vec::new();
        for payload in payloads {
            if let Err(e) = decoder.event(payload.as_bytes(), &mut out) {
                return (out, Err(e));
            }
        }
        let end = decoder.end(&mut out);
        (out, end)
    }

    #[test]
    fn encode_builds_the_request() {
        let record = ProviderRecord {
            name: gemini(),
            dialect: Dialect::ChatCompletions,
            base_url: "https://x.test/v1/".into(),
        };
        let messages = [
            Msg::User(vec![Part::Text { text: "hi".into() }]),
            Msg::Assistant(vec![
                Part::Text { text: "a".into() },
                Part::Text { text: "b".into() },
            ]),
            Msg::Assistant(vec![Part::Call(ToolCall {
                id: "c1".into(),
                name: "look".into(),
                args: r#"{"at":1}"#.into(),
                extra: Some(r#"{"google":{"thought_signature":"s"}}"#.into()),
            })]),
            Msg::Tool(vec![ToolResult {
                call_id: "c1".into(),
                text: "seen".into(),
            }]),
        ];
        let call = ModelCall {
            provider: &record,
            model: "m1",
            system: "be brief",
            messages: &messages,
            tools: &[ToolDef {
                name: "look",
                description: "d",
                params: r#"{"type":"object"}"#,
            }],
            generation: Generation {
                effort: Effort::High,
                max_output: 100,
                temperature: Some(0.5),
            },
        };

        let mut req = encode(&call).unwrap();
        authorize(&record.name, &mut req.headers, "k").unwrap();

        assert_eq!(req.url, "https://x.test/v1/chat/completions");
        assert!(req.headers[AUTHORIZATION].is_sensitive());
        assert_eq!(req.headers[AUTHORIZATION], "Bearer k");
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "model": "m1",
                "messages": [
                    { "role": "system", "content": "be brief" },
                    { "role": "user", "content": "hi" },
                    { "role": "assistant", "content": "ab" },
                    { "role": "assistant", "tool_calls": [{
                        "id": "c1", "type": "function",
                        "function": { "name": "look", "arguments": "{\"at\":1}" },
                        "extra_content": { "google": { "thought_signature": "s" } }
                    }] },
                    { "role": "tool", "tool_call_id": "c1", "content": "seen" }
                ],
                "tools": [{ "type": "function", "function": {
                    "name": "look", "description": "d", "parameters": { "type": "object" }
                } }],
                "stream": true,
                "stream_options": { "include_usage": true },
                "max_tokens": 100,
                "temperature": 0.5,
                "reasoning_effort": "high"
            })
        );
    }

    #[test]
    fn a_stream_decodes_in_order() {
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"role":"assistant","content":"say \"hi\""}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}}"#,
            "[DONE]",
        ]);

        end.unwrap();
        assert_eq!(
            frames,
            [
                Frame::Text("say \"hi\"".into()),
                Frame::Usage(UsageDelta {
                    input: 8,
                    output: 5,
                    cache_read: 4,
                    cache_write: 0
                }),
                Frame::Done(StopReason::MaxTokens),
            ]
        );
    }

    #[test]
    fn calls_come_whole_whatever_the_pieces() {
        let call = |id: &str, args: &str, extra: Option<&str>| {
            Frame::Call(Box::new(ToolCall {
                id: id.into(),
                name: "look".into(),
                args: args.into(),
                extra: extra.map(Into::into),
            }))
        };
        // In pieces, two at once.
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"look","arguments":""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"look"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"x\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}"#,
        ]);
        end.unwrap();
        let done = Frame::Done(StopReason::ToolUse);
        assert_eq!(
            frames,
            [call("a", r#"{"x":1}"#, None), call("b", "{}", None), done]
        );

        // Whole, all with index 0, signed, and ended by `stop`: what Gemini sends.
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"look","arguments":"{}"},"extra_content":{"g":"s"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"look","arguments":"{}"}}]},"finish_reason":"stop"}]}"#,
        ]);
        end.unwrap();
        let done = Frame::Done(StopReason::ToolUse);
        assert_eq!(
            frames,
            [
                call("a", "{}", Some(r#"{"g":"s"}"#)),
                call("b", "{}", None),
                done
            ]
        );

        // Cut at the token limit: half a call must not run.
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"look","arguments":"{"}}]},"finish_reason":"length"}]}"#,
        ]);
        end.unwrap();
        assert_eq!(frames, [Frame::Done(StopReason::MaxTokens)]);
    }

    #[test]
    fn odd_calls_stay_apart_and_bounded() {
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"look"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"look"}}]},"finish_reason":"tool_calls"}]}"#,
        ]);
        end.unwrap();
        let [Frame::Call(a), Frame::Call(b), Frame::Done(_)] = frames.as_slice() else {
            panic!("{frames:?}");
        };
        assert_ne!(a.id, b.id);

        let name = "x".repeat(ARGS_MAX / 2);
        let piece = format!(
            r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,"function":{{"name":"{name}"}}}}]}}}}]}}"#
        );
        let (_, end) = decode(&[&piece, &piece, &piece]);
        assert!(matches!(end, Err(ModelError::Decode(_))), "{end:?}");
    }

    #[test]
    fn the_end_needs_a_finish() {
        let (frames, end) = decode(&[r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#]);
        end.unwrap();
        assert_eq!(frames, [Frame::Done(StopReason::End)]);

        let (_, end) = decode(&[r#"{"choices":[{"delta":{"content":"par"}}]}"#]);
        assert!(matches!(end, Err(ModelError::Truncated { .. })), "{end:?}");

        let (_, end) = decode(&[r#"{"error":{"message":"upstream down","code":502}}"#]);
        assert!(
            matches!(&end, Err(ModelError::Http { status: Some(502), retryable: false, detail, .. }) if &**detail == "upstream down"),
            "{end:?}"
        );
    }

    #[test]
    fn error_bodies_give_the_message() {
        assert_eq!(
            error_message(br#"{"error":{"message":"bad model","type":"x"}}"#).as_deref(),
            Some("bad model")
        );
        assert_eq!(
            error_message(br#"[{"error":{"code":429,"message":"quota"}}]"#).as_deref(),
            Some("quota")
        );
        assert_eq!(error_message(b"<html>"), None);
    }
}
