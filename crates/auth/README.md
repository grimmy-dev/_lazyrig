# lazyrig-auth

It also keeps the secrets of MCP servers, each under the name of its server and its environment value.

Provider keys in the OS keyring. It implements the `Credentials` port, so `providers` gets a key and never
learns where it rests.

A key rests in the keyring only: no file, no environment variable. On macOS that is the login keychain. On
Linux it is the Secret Service daemon, such as gnome-keyring or KWallet.

| Call | Does |
| --- | --- |
| `parse_key` | trims a typed key and refuses an empty one, a space, or anything but visible ASCII |
| `Auth::new` | makes no OS call; the keyring opens on the first read or write |
| `Auth::set` | saves a provider's key over any old one |
| `Credentials::source` | the key of one provider, read once and then kept in memory |

## Rules

- The item is service `lazyrig`, account `provider/<name>/api_key`. The name follows from the provider, so no
  config line can point one provider at another's key.
- The item is JSON with a version: `{"v":1,"kind":"api_key","value":"..."}`. A version this build does not
  know is `Unreadable`, and a read never changes it.
- No error or log line carries a key or the raw item.
- Keyring calls block, so they run off the async threads.

## Test

```sh
cargo test -p lazyrig-auth
```

The tests use an in-memory store and never touch your keyring.
