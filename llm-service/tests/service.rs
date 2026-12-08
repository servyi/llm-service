//! The service against a scripted provider: the real LLM's stand-in.
//!
//! Where a test asserts on the order keys are tried in, the service is
//! started with that order fixed to the configuration's — so that a fault
//! makes the test fail every time, not every other time.
//!
//! The scenario literals below are test data; they are the one class the
//! inline_literal policy exempts via allow, as in `servyi/states`.
#![allow(unknown_lints)] // plain clippy does not know the driver's lints
#![allow(inline_literal)]

use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use servyi_llm_service::mock::{Asked, Provider, Reply};
use servyi_llm_service::{serve, Config, Order, ProviderConfig, Service};

const LISTEN: &str = "127.0.0.1:0";
const CHAT_COMPLETIONS: &str = "/chat/completions";
const HEALTH: &str = "/health";
const JSON: &str = "application/json";
const CONTENT_TYPE: &str = "Content-Type";
const WAIT: Duration = Duration::from_secs(5);
/// How many requests it takes for a random order to have shown both keys:
/// the chance of one key coming first that often is 2⁻⁶³.
const ENOUGH_ASKS: usize = 64;

const OK: u16 = 200;
const BAD_REQUEST: u16 = 400;
const UNAUTHORIZED: u16 = 401;
const NOT_FOUND: u16 = 404;
const TOO_MANY_REQUESTS: u16 = 429;
const BAD_GATEWAY: u16 = 502;

const FIRST: &str = "/first";
const SECOND: &str = "/second";
const ZAI: &str = "zai";
const OTHER: &str = "other";
const TEST: &str = "test";
const KEY_ONE: &str = "key-one";
const KEY_TWO: &str = "key-two";
const KEY_THREE: &str = "key-three";

const HELLO_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\ndata: [DONE]\n\n";
const FIRST_PART: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"part one\"}}]}\n\n";
const SECOND_PART: &str = "data: [DONE]\n\n";
const RATE_LIMITED: &str = "{\"error\":{\"code\":\"1302\",\"message\":\"rate limit reached\"}}";
const BAD_KEY: &str = "{\"error\":{\"code\":\"401\",\"message\":\"token expired or incorrect\"}}";
const BAD_REQUEST_BODY: &str =
    "{\"error\":{\"code\":\"1210\",\"message\":\"request format is wrong\"}}";
const COULD_NOT_BE_REACHED: &str = "could not be reached";
const NO_PROVIDER: &str = "no provider of the configuration is named";

/// A one-provider configuration, holding `keys` as they are.
fn one(url: &str, keys: &[&str]) -> Config {
    Config::One(ProviderConfig {
        provider: TEST.to_string(),
        url: url.to_string(),
        keys: keys.iter().map(|key| key.to_string()).collect(),
    })
}

/// A configuration of the providers `named`, pairwise name and base URL, each
/// holding `KEY_ONE`.
fn several(named: &[(&str, &str)]) -> Config {
    Config::Several {
        providers: named
            .iter()
            .map(|(name, url)| ProviderConfig {
                provider: name.to_string(),
                url: url.to_string(),
                keys: vec![KEY_ONE.to_string()],
            })
            .collect(),
    }
}

/// The service for `config`, on a local port. Its base URL.
fn start(config: Config, order: Option<Order>) -> String {
    let listener = std::net::TcpListener::bind(LISTEN).expect("a local port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let mut built = Service::new(config).expect("the keys are taken as they are");
    if let Some(order) = order {
        built = built.with_order(order);
    }
    let held = Arc::new(built);
    let _server = thread::spawn(move || serve(listener, held));
    base
}

/// The service as it runs for real: keys in a random order.
fn service(config: Config) -> String {
    start(config, None)
}

/// The service trying keys in the order the configuration lists them.
fn fixed(config: Config) -> String {
    start(config, Some(Order::AsConfigured))
}

/// A client that gives up after `WAIT`: on a reply that never comes, or one
/// that is held back.
fn client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(WAIT)
        .timeout_read(WAIT)
        .build()
}

/// What a request to an LLM looks like: a JSON body naming a model.
fn body(model: &str) -> String {
    format!(r#"{{"model":"{model}","stream":true}}"#)
}

/// Send `text` to `path` with whatever headers; the status and the whole reply.
fn send(
    client: &ureq::Agent,
    base: &str,
    path: &str,
    headers: &[(&'static str, &str)],
    text: &str,
) -> Result<(u16, String), String> {
    let mut ask = client.post(&format!("{base}{path}"));
    for (name, value) in headers {
        ask = ask.set(name, value);
    }
    match ask.send_string(text) {
        Ok(response) => Ok((
            response.status(),
            response.into_string().unwrap_or_default(),
        )),
        Err(ureq::Error::Status(status, response)) => {
            Ok((status, response.into_string().unwrap_or_default()))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Ask the LLM for `model`; the status and the whole reply.
fn ask(client: &ureq::Agent, base: &str, model: &str) -> Result<(u16, String), String> {
    send(
        client,
        base,
        CHAT_COMPLETIONS,
        &[(CONTENT_TYPE, JSON)],
        &body(model),
    )
}

/// The keys the provider was asked with, in order.
fn keys_of(asked: &[Asked]) -> Vec<String> {
    asked
        .iter()
        .map(|asked| asked.authorization.clone().unwrap_or_default())
        .map(|authorization| {
            authorization
                .rsplit(WORD_END)
                .next()
                .unwrap_or(&authorization)
                .to_string()
        })
        .collect()
}

/// What separates the authorization scheme from the key.
const WORD_END: char = ' ';

#[test]
fn a_request_reaches_the_provider_with_a_key_and_its_reply_comes_back() {
    let provider = Provider::new(FIRST, vec![Reply::AtOnce(OK, HELLO_STREAM.to_string())]);
    let base = service(one(provider.base(), &[KEY_ONE]));

    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!((status, reply.as_str()), (OK, HELLO_STREAM));
    let asked = provider.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, format!("{FIRST}{CHAT_COMPLETIONS}"));
    // the client sent no key; the provider saw the service's
    assert_eq!(keys_of(&asked), vec![KEY_ONE.to_string()]);
}

#[test]
fn a_reply_is_passed_on_as_it_arrives() {
    let (let_it_go, release) = mpsc::channel();
    let provider = Provider::new(
        FIRST,
        vec![Reply::InTwoParts {
            first: FIRST_PART.to_string(),
            second: SECOND_PART.to_string(),
            release,
        }],
    );
    let base = service(one(provider.base(), &[KEY_ONE]));

    // The provider holds its second part back until this test lets it go.
    // A service that buffered the reply would leave the first line unread
    // until then — and the client gives up after `WAIT`.
    let response = client()
        .post(&format!("{base}{CHAT_COMPLETIONS}"))
        .set(CONTENT_TYPE, JSON)
        .send_string(&body("the-model"))
        .expect("the first part is passed on while the second is still held");
    let mut lines = BufReader::new(response.into_reader());
    let mut first = String::new();
    let _ = lines
        .read_line(&mut first)
        .expect("the first line arrives on its own");
    assert!(first.contains("part one"), "{first}");

    let_it_go
        .send(())
        .expect("the provider is still there for the second part");
    let mut rest = String::new();
    let _ = lines.read_to_string(&mut rest).expect("the rest follows");
    assert_eq!((first + &rest), format!("{FIRST_PART}{SECOND_PART}"));
}

#[test]
fn a_health_check_does_not_ask_the_provider() {
    let provider = Provider::new(FIRST, Vec::new());
    let base = service(one(provider.base(), &[KEY_ONE]));

    let (status, reply) = send(&client(), &base, HEALTH, &[], "").expect("the service is there");

    assert_eq!((status, reply.as_str()), (OK, "ok"));
    assert!(provider.asked().is_empty(), "the provider was not asked");
}

#[test]
fn the_provider_s_refusal_that_is_not_about_the_key_is_passed_on() {
    // a refusal that is about the request, with a second key at hand: it is
    // passed on at once, and the other key is not tried for it
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![(
            KEY_ONE,
            BAD_REQUEST,
            BAD_REQUEST_BODY.to_string(),
        )])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    let (status, reply) = ask(&client(), &base, "the-model")
        .expect("the refusal is an answer, not a failure of the service");

    assert_eq!((status, reply.as_str()), (BAD_REQUEST, BAD_REQUEST_BODY));
    assert_eq!(keys_of(&provider.asked()), vec![KEY_ONE.to_string()]);
}

#[test]
fn a_provider_that_cannot_be_reached_is_a_bad_gateway() {
    // a port nothing listens on: taken, then given up
    let unlistened = std::net::TcpListener::bind(LISTEN).expect("a local port");
    let base_of_nothing = format!(
        "http://{}{FIRST}",
        unlistened.local_addr().expect("an address")
    );
    drop(unlistened);
    let base = service(one(&base_of_nothing, &[KEY_ONE]));

    let (status, reply) =
        ask(&client(), &base, "the-model").expect("the service says what became of the request");

    assert_eq!(status, BAD_GATEWAY);
    assert!(reply.contains(COULD_NOT_BE_REACHED), "{reply}");
    assert!(!reply.contains(KEY_ONE), "{reply}");
}

#[test]
fn a_key_the_client_sends_is_replaced_not_passed_on() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![(KEY_ONE, OK, HELLO_STREAM.to_string())])],
    );
    let base = service(one(provider.base(), &[KEY_ONE]));

    let _ = send(
        &client(),
        &base,
        CHAT_COMPLETIONS,
        &[("Authorization", "Bearer not-a-key")],
        &body("the-model"),
    )
    .expect("the service answers");

    assert_eq!(keys_of(&provider.asked()), vec![KEY_ONE.to_string()]);
}

#[test]
fn a_request_names_its_provider_in_its_model() {
    let zai = Provider::new(FIRST, Vec::new());
    let other = Provider::new(
        SECOND,
        vec![Reply::ByKey(vec![(KEY_ONE, OK, HELLO_STREAM.to_string())])],
    );
    let base = service(several(&[(ZAI, zai.base()), (OTHER, other.base())]));

    let (status, _) =
        ask(&client(), &base, &format!("{OTHER}/its-own-model")).expect("the service answers");

    assert_eq!(status, OK);
    assert!(zai.asked().is_empty(), "the other provider was not asked");
    let asked = other.asked();
    assert_eq!(asked.len(), 1);
    // the provider's name came off the model
    let sent: serde_json::Value = serde_json::from_str(&asked[0].body).expect("JSON");
    assert_eq!(sent["model"], "its-own-model");
}

#[test]
fn with_one_provider_the_model_goes_as_it_is() {
    // a slash of its own is no provider's name: the model is not cut at it
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![(KEY_ONE, OK, HELLO_STREAM.to_string())])],
    );
    let base = service(one(provider.base(), &[KEY_ONE]));

    let _ = ask(&client(), &base, "vendor/model-x").expect("the service answers");

    let sent: serde_json::Value = serde_json::from_str(&provider.asked()[0].body).expect("JSON");
    assert_eq!(sent["model"], "vendor/model-x");
}

#[test]
fn a_provider_nobody_configured_is_refused_by_name() {
    let zai = Provider::new(FIRST, Vec::new());
    let other = Provider::new(SECOND, Vec::new());
    let base = service(several(&[(ZAI, zai.base()), (OTHER, other.base())]));

    let (status, reply) = ask(&client(), &base, "nobody/model").expect("the service answers");

    assert_eq!(status, NOT_FOUND);
    let error: serde_json::Value = serde_json::from_str(&reply).expect("the answer is JSON");
    let said = error["error"].as_str().expect("the error is named");
    assert!(said.contains(NO_PROVIDER), "{said}");
    assert!(said.contains(ZAI) && said.contains(OTHER), "{said}");
    assert!(zai.asked().is_empty() && other.asked().is_empty());
}

#[test]
fn a_rate_limited_key_is_set_aside_and_another_is_tried() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, TOO_MANY_REQUESTS, RATE_LIMITED.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
        ])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    // the client never learns of the refusal
    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!((status, reply.as_str()), (OK, HELLO_STREAM));
    // the limited key first, as configured; then the other one
    assert_eq!(
        keys_of(&provider.asked()),
        vec![KEY_ONE.to_string(), KEY_TWO.to_string()]
    );
}

#[test]
fn when_every_key_is_refused_the_refusal_goes_on() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, TOO_MANY_REQUESTS, RATE_LIMITED.to_string()),
            (KEY_TWO, TOO_MANY_REQUESTS, RATE_LIMITED.to_string()),
        ])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!((status, reply.as_str()), (TOO_MANY_REQUESTS, RATE_LIMITED));
    // every key, each once
    assert_eq!(
        keys_of(&provider.asked()),
        vec![KEY_ONE.to_string(), KEY_TWO.to_string()]
    );
}

#[test]
fn an_invalid_key_is_set_aside_like_a_limited_one() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, UNAUTHORIZED, BAD_KEY.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
        ])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!((status, reply.as_str()), (OK, HELLO_STREAM));
    assert_eq!(
        keys_of(&provider.asked()),
        vec![KEY_ONE.to_string(), KEY_TWO.to_string()]
    );
}

#[test]
fn a_key_the_provider_just_refused_is_not_the_first_one_tried_again() {
    let rules = || {
        vec![
            (KEY_ONE, TOO_MANY_REQUESTS, RATE_LIMITED.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
            (KEY_THREE, OK, HELLO_STREAM.to_string()),
        ]
    };
    let provider = Provider::new(FIRST, vec![Reply::ByKey(rules()), Reply::ByKey(rules())]);
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO, KEY_THREE]));

    let _ = ask(&client(), &base, "the-model").expect("the service answers");
    let first_request = provider.asked();
    let _ = ask(&client(), &base, "the-model").expect("the service answers");
    let second_request = &provider.asked()[first_request.len()..];

    // the first request: the limited key, then the next one
    assert_eq!(
        keys_of(&first_request),
        vec![KEY_ONE.to_string(), KEY_TWO.to_string()]
    );
    // the second does not begin with the key that was just refused
    assert_eq!(keys_of(second_request), vec![KEY_TWO.to_string()]);
}

#[test]
fn keys_are_tried_in_a_random_order() {
    // both keys work: which is tried is up to the dice, and over enough
    // requests both come first at least once
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, OK, HELLO_STREAM.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
        ])],
    );
    let base = service(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    for _ in 0..ENOUGH_ASKS {
        let _ = ask(&client(), &base, "the-model").expect("the service answers");
    }

    let tried = keys_of(&provider.asked());
    assert_eq!(tried.len(), ENOUGH_ASKS);
    assert!(tried.iter().any(|key| key == KEY_ONE), "never {KEY_ONE}");
    assert!(tried.iter().any(|key| key == KEY_TWO), "never {KEY_TWO}");
}

#[test]
fn a_key_is_taken_as_it_is_written_even_when_it_looks_like_something_to_read() {
    // nothing is read for the service: text that looks like a file URL is a key
    let looks_like_a_file = "file:///nowhere/a-key-that-looks-like-a-file";
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![(
            looks_like_a_file,
            OK,
            HELLO_STREAM.to_string(),
        )])],
    );
    let base = service(one(provider.base(), &[looks_like_a_file]));

    let (status, _) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!(status, OK);
    assert_eq!(
        keys_of(&provider.asked()),
        vec![looks_like_a_file.to_string()]
    );
}

#[test]
fn nothing_the_service_shows_carries_a_key() {
    let literal = "sk-never-shown-0123456789";
    let provider = Provider::new(FIRST, Vec::new());
    let configured = one(provider.base(), &[literal]);
    let held = Service::new(configured.clone()).expect("the key is taken as it is");

    let shown = format!("{configured:?} {held:?}");

    assert!(
        shown.contains(TEST) && shown.contains(provider.base()),
        "{shown}"
    );
    assert!(!shown.contains(literal), "{shown}");
}
