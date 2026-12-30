# lazyrig-providers

The model providers. From outside it is one block: messages go in, frames come out.

No provider is compiled in. A provider is a lua record: a name, a dialect and a base URL. A dialect is the
code for one wire format that many providers speak, so a new provider on a known dialect needs no code.

| Dialect | lua | Endpoint | Spoken by |
| --- | --- | --- | --- |
| `ChatCompletions` | `"chat-completions"` | `POST {base_url}/chat/completions` | OpenRouter, Groq, DeepSeek, Ollama, Gemini compat |

A dialect builds the request, decodes each SSE event into frames and reads the provider's error text. The
transport sends the request and owns the retry rule and the bounds. Dispatch is a `match` on `Dialect`, so a
new dialect does not compile until every arm handles it.

`Client` implements the `Models` port over these parts. It builds the request from the record in the
call, reads the key through the `Credentials` port and runs the transport. It never reads the settings, so a
config reload does not change a running turn. No usable key means no request is sent.

`Client::check_key` asks for `{base_url}/models` with a new key. 400 and 401 mean the key is refused; 403
does not, because a restricted key can work for chat and still not list models. A provider with a public
model list, such as OpenRouter, accepts any key here.

A reply ends with a digest, `¤asked → done¤`. The transport takes it off the text and gives it as its own frame, so no
frontend shows it.

## Log

Each request writes one `model request` line when it ends, also when it is stopped halfway: time to the key,
to the first text and to the end, retries, and one word for the outcome.

## Registry

`registry::fetch` gets one provider record, `GET {registry}/v1/providers/{name}`, from static JSON files:

```json
{
  "schema": 1,
  "name": "gemini",
  "dialect": "chat-completions",
  "base_url": "https://generativelanguage.googleapis.com/v1beta/openai",
  "default_model": "gemini-3.1-flash-lite"
}
```

A record of another schema, name or dialect is refused. The fetch stops at 64 KiB or 15 s.

## Tool calls

A dialect sends the tool list with each request and gives back whole calls, however the server cut them up. A
call can carry provider data that must go back unchanged with it, such as Gemini's signature; the dialect keeps
it as it came. A step that hit its token limit gives no calls, because the last one can be half written.

## Retry rule

An attempt is retried only before the first text frame. Once text is on screen, a retry would show it
twice, so a later failure ends the step as `Truncated`.

| Failure | Result |
| --- | --- |
| no connection | retry |
| 408, 429 or 5xx | retry, after `retry-after` when the server sends it |
| 401 or 403 | `Auth`, no retry |
| any other status | fail at once |
| stall or read error before text | retry |
| stall or read error after text | `Truncated` |
| no byte of a reply for 30 s | drop the request and retry, once per call |
| no reply head within the request budget | fail |

Each retry first sends a `Retrying` frame, then waits a random time under a ceiling that doubles per
attempt. A wait that does not fit in the request budget fails the call instead.

A silent request is dropped only once. The next one can use all the time that is left, so a model that
thinks for more than 30 s still answers.

## Bounds

| Bound | Value |
| --- | --- |
| attempts | 4 |
| request budget, first send to reply head | 120 s |
| silence before the one drop | 30 s |
| gap between two body chunks | 120 s |
| one SSE event | 16 MiB |
| error body read | 64 KiB |
| error text kept | 512 bytes |

No key, header value or full body goes into an error. The key header is marked sensitive.

## Test

```sh
cargo test -p lazyrig-providers
```

The dialect tests run on fixture payloads. The transport and client tests run against a local mock server, with no
real network.
