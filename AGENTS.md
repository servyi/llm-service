# Agents

## Commands

Use the toolchain CI pins, `nightly-2026-09-21`, for everything that is checked there.

- Build: `cargo +nightly-2026-09-21 build`
- Test: `cargo +nightly-2026-09-21 test`
- Lint: CI runs the shared Servyi policy from servyi/lints (`.github/actions/lint-policy/action.yml`): clippy under its flag list, the servyi-lint driver, and `cargo doc` with `-D rustdoc::broken_intra_doc_links`.

## Keys

- This service runs **on the host**, where it is permitted to see the keys: its configuration is JSON given as text, with the keys in it as text. It reads no file for them.
- Never run it inside a container, and never put a key on a command line, in a variable, in a log, or in anything handed to an agent *there*: what runs inside a container connects to this service and holds no key at all.
- Nothing the service says carries a key: not its log, not its `Debug` output. `tests/binary.rs` and `tests/service.rs` check.

## The service

- A reply is passed on as it arrives. That is why `src/http.rs` exists: a server library with an output buffer of its own was measured holding a reply back, headers included, until its whole body was there. Measure before replacing it.
- A request's head is parsed by `httparse`; nothing here parses text by hand.
- The negative-control gate runs a crate's unit tests through its **library**. This crate has a library and a binary, so unit tests written in the binary would never be run by it — and never be seen to fail. Logic that needs tests lives in the library (`src/command.rs` for the command line) and is tested from `tests/`.
- Where a test asserts on the order keys are tried in, start the service with `Order::AsConfigured` (`Service::with_order`, in a test build), so that the test fails every time under a fault and not every other time. `keys_are_tried_in_a_random_order` keeps watch that production really is random.

## Code Quality

- Never bypass compiler warnings with `#[allow(...)]` or similar suppression attributes.
- No code duplication. Use good abstractions and put common code into logically self-contained submodules.
- Tests must never document or assert known buggy behavior. If a test reveals a bug, fix the code rather than encoding the buggy behavior as an expected result.
