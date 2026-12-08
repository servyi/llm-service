//! The command itself: started with its configuration as text, asked as what
//! runs inside a container asks it.
//!
//! The scenario literals below are test data; they are the one class the
//! inline_literal policy exempts via allow, as in `servyi/states`.
#![allow(unknown_lints)] // plain clippy does not know the driver's lints
#![allow(inline_literal)]

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use servyi_llm_service::mock::{Provider, Reply};

const FLAG_LISTEN: &str = "--listen";
const FLAG_CONFIG: &str = "--config";
const LOCAL: &str = "127.0.0.1";
const LISTEN: &str = "127.0.0.1:0";
const HEALTH: &str = "/health";
const CHAT_COMPLETIONS: &str = "/chat/completions";
const JSON: &str = "application/json";
const CONTENT_TYPE: &str = "Content-Type";
const OK: u16 = 200;
const UP_AND_RUNNING: Duration = Duration::from_secs(10);
const BETWEEN_TRIES: Duration = Duration::from_millis(50);
const WAIT: Duration = Duration::from_secs(5);
const CONFIG: &str = r#"{"provider":"test","url":"PROVIDER_BASE","keys":["the-only-key"]}"#;
const THE_ONLY_KEY: &str = "the-only-key";
const ASK: &str = r#"{"model":"test/the-model","stream":true}"#;
const HELLO: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\ndata: [DONE]\n\n";
/// What the command says of itself: that it listens, and for what — with how
/// many keys, never which.
const SAYS: &str = "listening on";
const SAYS_OF_THE_PROVIDER: &str = "test at ";
const SAYS_ONE_KEY: &str = ": 1 key(s)";

/// A local port nothing listens on.
fn free_port() -> u16 {
    let unlistened = std::net::TcpListener::bind(LISTEN).expect("a local port");
    let port = unlistened.local_addr().expect("an address").port();
    drop(unlistened);
    port
}

/// The command, started with `config` on a free local port. It is stopped
/// when this goes out of scope — however the test ends. A service left
/// running by a failing test would hold the test runner's output open, and
/// the run would hang instead of failing.
struct Running {
    child: std::process::Child,
    port: u16,
}

impl Running {
    fn start(config: &str) -> Self {
        let port = free_port();
        // its output is kept, and nothing else of the runner's is handed on
        let child = Command::new(env!("CARGO_BIN_EXE_llm-service"))
            .args([FLAG_LISTEN, &format!("{LOCAL}:{port}"), FLAG_CONFIG, config])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the command starts");
        Self { child, port }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_command_takes_its_configuration_as_text_and_shows_no_key() {
    let provider = Provider::new(
        "",
        vec![Reply::ByKey(vec![(THE_ONLY_KEY, OK, HELLO.to_string())])],
    );
    let config = CONFIG.replace("PROVIDER_BASE", provider.base());
    let mut service = Running::start(&config);

    // what runs inside the container: no key, just the address
    let base = format!("http://{LOCAL}:{}", service.port);
    let inside = ureq::AgentBuilder::new()
        .timeout_connect(WAIT)
        .timeout_read(WAIT)
        .build();
    let started = Instant::now();
    loop {
        if inside.get(&format!("{base}{HEALTH}")).call().is_ok() {
            break;
        }
        assert!(
            started.elapsed() < UP_AND_RUNNING,
            "the service did not come up"
        );
        std::thread::sleep(BETWEEN_TRIES);
    }
    let reply = inside
        .post(&format!("{base}{CHAT_COMPLETIONS}"))
        .set(CONTENT_TYPE, JSON)
        .send_string(ASK)
        .expect("the service answers");

    assert_eq!(reply.status(), OK);
    let mut text = String::new();
    let _ = reply
        .into_reader()
        .read_to_string(&mut text)
        .expect("the reply is read");
    assert_eq!(text, HELLO);
    // the provider saw the key the configuration holds
    let asked = provider.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].authorization.as_deref(),
        Some("Bearer the-only-key")
    );

    // what the service says of itself: where it listens, the provider and how
    // many keys — never one
    service.child.kill().expect("the service is stopped");
    let mut said = String::new();
    let _ = service
        .child
        .stderr
        .take()
        .expect("its output was kept")
        .read_to_string(&mut said)
        .expect("its output is read");
    assert!(
        said.contains(SAYS) && said.contains(SAYS_OF_THE_PROVIDER) && said.contains(SAYS_ONE_KEY),
        "{said}"
    );
    assert!(!said.contains(THE_ONLY_KEY), "{said}");
}

#[test]
fn a_configuration_that_is_not_one_is_refused() {
    let output = Command::new(env!("CARGO_BIN_EXE_llm-service"))
        .args([FLAG_CONFIG, "provider test"])
        .output()
        .expect("the command runs");

    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("is not the JSON"), "{said}");
}
