# servex

A workspace of crates that stand on their own. It starts with one.

| crate          | what it is                                                                                   |
|----------------|----------------------------------------------------------------------------------------------|
| `llm-service`  | an LLM service that needs no key: it holds the keys and passes requests on to the real LLM — [its README](llm-service/README.md) |

Each crate is a directory with its own `Cargo.toml` and its own `README.md`, listed under `members` in the root `Cargo.toml`.

## Development

- Build: `cargo build --workspace`
- Test: `cargo test --workspace`
- Lint: the shared Servyi policy — clippy under its flag list, the `servyi-lint` driver, and `cargo doc` with `-D rustdoc::broken_intra_doc_links`, on `nightly-2026-09-21`.

CI runs the tests, that lint policy, and the negative-control gate: every test a PR touches must fail on a fault branch the PR declares.
