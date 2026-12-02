# lazyrig-providers

The model providers. Today it holds only the shared HTTP transport.

The transport takes a ready request, sends it and turns the server-sent events into frames. A wire
format plugs in through `ProviderApi`: it encodes the call once, decodes each event, and maps an error
reply to a `ModelError`.

## Retry rule

An attempt is retried only before the first text frame. Once text is on screen, a retry would show it
twice, so a later failure ends the step as `Truncated`.

| Failure | Result |
| --- | --- |
| no connection | retry |
| 429, 5xx, or a status the provider marks retryable | retry, after `retry-after` when the server sends it |
| any other status | fail at once |
| stall or read error before text | retry |
| stall or read error after text | `Truncated` |
| no reply head within the request budget | fail at once |

Each retry first sends a `Retrying` frame, then waits a random time under a ceiling that doubles per
attempt. A wait that does not fit in the request budget fails the call instead.

## Bounds

| Bound | Value |
| --- | --- |
| attempts | 4 |
| request budget, first send to reply head | 120 s |
| gap between two body chunks | 120 s |
| one SSE event | 16 MiB |
| error body read | 64 KiB |
| error text kept | 512 bytes |

## Test

```sh
cargo test -p lazyrig-providers
```

The tests run against a local mock server, with no real network.
