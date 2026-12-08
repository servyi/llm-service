# Agents

## Commands

Use the toolchain CI pins, `nightly-2026-09-21`, for everything that is checked there.

- Build: `cargo +nightly-2026-09-21 build --workspace`
- Test: `cargo +nightly-2026-09-21 test --workspace`
- Lint: CI runs the shared Servyi policy from servyi/lints (`.github/actions/lint-policy/action.yml`): clippy under its flag list, the servyi-lint driver, and `cargo doc` with `-D rustdoc::broken_intra_doc_links`.

## Layout

- `servex` is a workspace of crates that stand on their own. A crate is a directory with its own `Cargo.toml` and its own `README.md`, listed under `members` in the root `Cargo.toml`. `llm-service` is the first; others may follow.
- What belongs to a crate — its README, its notes on itself — lives in its directory. The root holds the workspace: its manifest, its lock file, `clippy.toml`, this file, and CI.

## Keys

- This service runs **on the host**, where it is permitted to see the keys: its configuration is JSON given as text, with the keys in it as text. It reads no file for them.
- Never run it inside a container, and never put a key on a command line, in a variable, in a log, or in anything handed to an agent *there*: what runs inside a container connects to this service and holds no key at all.
- Nothing the service says carries a key: not its log, not its `Debug` output. `llm-service/tests/binary.rs` and `llm-service/tests/service.rs` check.

## The service

- A reply is passed on as it arrives. That is why `llm-service/src/http.rs` exists: a server library with an output buffer of its own was measured holding a reply back, headers included, until its whole body was there. Measure before replacing it.
- A request's head is parsed by `httparse`; nothing here parses text by hand.
- The negative-control gate runs a crate's unit tests through its **library**. This crate has a library and a binary, so unit tests written in the binary would never be run by it — and never be seen to fail. Logic that needs tests lives in the library (`llm-service/src/command.rs` for the command line) and is tested from the crate's `tests/`.
- A request that finds every key blocked waits in slices at the top of its loop, and a flusher brings blocked keys back every block time (`60 s`). A test of that waiting needs a block time **longer** than a wait slice (`Service::with_block_time`, in a test build); with a shorter one the keys are back before the request looks again, and the waiting is never reached.
- Where a test asserts on the order keys are tried in, start the service with `Order::AsConfigured` (`Service::with_order`, in a test build), so that the test fails every time under a fault and not every other time. `keys_are_tried_in_a_random_order` keeps watch that production really is random.

## PRs and the negative-control gate

- Every test a PR touches must fail on a fault branch the PR declares, in its body, under `Negative Control:`. Each fault branch is the PR's head plus one fault, in production code only — no test region may differ from the head's.
- **Write the body before pushing a changed head.** The gate reads the declared branches from the push event, so a body edited after the push is not seen until the next push.
- Commit before making fault branches: a fault branch is built from the committed head, and an uncommitted change would end up inside the branches instead. `/tmp` scripts come and go; the rule stays.
- A test of waiting needs the wait to be reached: see the note on block times under *The service*.

## Code Quality

- Never bypass compiler warnings with `#[allow(...)]` or similar suppression attributes.
- No code duplication. Use good abstractions and put common code into logically self-contained submodules.
- Tests must never document or assert known buggy behavior. If a test reveals a bug, fix the code rather than encoding the buggy behavior as an expected result.
