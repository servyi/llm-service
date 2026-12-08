# servyi-llm-service

An LLM service that needs no key: it holds the keys and passes requests on to the real LLM.

It speaks the OpenAI-compatible protocol, so to a client it is an LLM — one that is asked
without a key. Run it on the host; what runs inside a container connects to it and holds no
key at all.

## Running it

```
cargo build --release
llm-service --listen 0.0.0.0:8787 --config '{
  "provider": "zai",
  "url": "https://api.z.ai/api/coding/paas/v4",
  "keys": ["<the first key>", "<a second key>"]
}'
```

Inside the container, use it as the LLM's base URL, with no key:

```
base URL  http://host.docker.internal:8787
```

`GET /health` answers `ok` without asking the provider, to show that the service is there.

The keys are in the configuration **as text**, on the command line of this program: run it
where they may be seen — on the host — and never inside a container.

## Configuration

JSON, given to `--config` as text. One provider:

```
{ "provider": "zai",
  "url": "https://api.z.ai/api/coding/paas/v4",
  "keys": ["<the first key>", "<a second key>"] }
```

or several, each of that shape, under `"providers"`. A provider needs a name, the
OpenAI-compatible base URL, and at least one key; a name may not be given twice.

| field       | holds                                              |
|-------------|----------------------------------------------------|
| `provider`  | what a request names it by, before `/` in its model |
| `url`       | its base URL, the OpenAI-compatible one            |
| `keys`      | the keys                                           |

## Choosing a provider

The request chooses, in its `model`: `zai/glm-5.3-flash` goes to the provider `zai`, as the
model `glm-5.3-flash` — the name comes off before the request is passed on. When one
provider is configured, the model goes as it is. A request that names nobody, with several
configured, is refused with `404` and a list of the providers.

## Several keys

A request tries its provider's keys in a random order. What a refusal does depends on what it
says about the key — read from the provider's own code in the body, from
[its list of error codes](https://docs.z.ai/api-reference/api-code):

| the refusal | what happens to the key |
|---|---|
| **invalid** — `401`, `403` | set aside for good, with an error logged; never tried again |
| **a concurrency limit** — `1302`, `1305` | counted, one count for the whole service, and nothing else: it stays, and a later request tries it again |
| **a limit over time, or a budget spent** — any other `429`: `1113`, `1308`, `1310`, `1316`–`1321`, … | logged, and blocked: it moves from the provider's main table to a second one, and every 60 seconds a flush brings every blocked key back at once |

A refusal that is about the request, not the key — a malformed parameter, a model that does not
exist — is passed on as it is, and no other key is tried for it.

A request that finds every key blocked waits for one to come back. While it waits it keeps
looking whether the client closed its connection, and when it did, the request gives up too.
When every key was refused at once for concurrency, the refusal goes on to the client.

## What happens to a request

- Passed on as it came: the path after the provider's base URL, the body, the content type.
- Two changes, both about keys: the authorization becomes one of the provider's keys, and the
  model loses the provider's name.
- The reply is passed back **as it arrives**, so a stream stays a stream.
- Any other refusal of the provider is passed on as it is. A provider that cannot be reached
  is a `502`.

## What it says

One line per request on stderr — what came, which key of how many, what went back — and one
line per provider at start. Never a body, never a key.

## Layout

| file            | holds                                                                     |
|-----------------|---------------------------------------------------------------------------|
| `src/lib.rs`    | the configuration, choosing a provider, the order of keys, answering       |
| `src/command.rs` | the command line: what it takes, and what it says when it is told wrong    |
| `src/http.rs`   | HTTP/1.1 over a TCP listener: a request's head read by `httparse`, a reply written as it is made |
| `src/main.rs`   | the command `llm-service`: what it prints, how it exits, where it listens  |
| `src/mock.rs`   | a provider for tests, behind the `test-support` feature                   |

`src/http.rs` is small and written here on purpose. A server library with an output buffer of
its own was measured first and held a reply back — headers included — until its whole body
was there, which turns a stream into a wait.

## Development

It is a crate of the `servex` workspace; the commands run from there.

- Build: `cargo build -p servyi-llm-service`
- Test: `cargo test -p servyi-llm-service`
- Lint: the shared Servyi policy — clippy under its flag list, the `servyi-lint` driver, and
  `cargo doc` with `-D rustdoc::broken_intra_doc_links`, on `nightly-2026-09-21`.
