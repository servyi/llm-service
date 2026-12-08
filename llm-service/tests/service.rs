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
use std::time::Instant;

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

const HELLO_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\ndata: [DONE]\n\n";
const FIRST_PART: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"part one\"}}]}\n\n";
const SECOND_PART: &str = "data: [DONE]\n\n";
const RATE_LIMITED: &str = "{\"error\":{\"code\":\"1302\",\"message\":\"rate limit reached\"}}";
/// The provider's own words, from its list of error codes.
const CONCURRENT: &str =
    "{\"error\":{\"code\":\"1302\",\"message\":\"Rate limit reached for requests\"}}";
const OVERLOADED: &str = "{\"error\":{\"code\":\"1305\",\"message\":\"The service may be temporarily overloaded, please try again later\"}}";
const WINDOW: &str = "{\"error\":{\"code\":\"1308\",\"message\":\"Usage limit reached for 100 requests. Your limit will reset at 00:00\"}}";
const OUT_OF_BUDGET: &str = "{\"error\":{\"code\":\"1113\",\"message\":\"Insufficient balance or no resource package. Please recharge.\"}}";
const SERVICE_UNAVAILABLE: u16 = 503;
const REFUSED_AS_INVALID: &str = "was refused as invalid";
/// A block time short enough for a test to see a key come back.
const A_SHORT_BLOCK: Duration = Duration::from_millis(100);
/// Longer than that: the flush has run.
const PAST_THE_BLOCK: Duration = Duration::from_millis(350);
/// A block time longer than the service's own wait between looks. A request
/// that finds every key blocked then waits for the flush — as it does for
/// real, with a block of a minute.
const A_BLOCK_OUTLASTING_A_WAIT: Duration = Duration::from_millis(500);
/// How long a client with little patience waits for an answer: deliberately
/// not a whole number of the service's waits, so that no retry round begins
/// in the same instant that it leaves.
const LITTLE_PATIENCE: Duration = Duration::from_millis(650);
/// How long the service may take to notice that a client left.
const UNTIL_IT_IS_NOTICED: Duration = Duration::from_millis(400);
/// Past more than one block after that.
const LONG_AFTER_IT_LEFT: Duration = Duration::from_millis(900);
const ONE_KEY_BLOCKED: usize = 1;
const NO_KEY_BLOCKED: usize = 0;
const TWO_LIMITS: u64 = 2;
const NO_LIMIT_COUNTED: u32 = 0;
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

/// The service for `config`, on a local port: its base URL, and the service
/// itself — for what it counts and what it blocks.
fn start(
    config: Config,
    order: Option<Order>,
    block_time: Option<Duration>,
) -> (String, Arc<Service>) {
    let listener = std::net::TcpListener::bind(LISTEN).expect("a local port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let mut built = Service::new(config).expect("the keys are taken as they are");
    if let Some(order) = order {
        built = built.with_order(order);
    }
    if let Some(block_time) = block_time {
        built = built.with_block_time(block_time);
    }
    let held = Arc::new(built);
    let serving = Arc::clone(&held);
    let _server = thread::spawn(move || serve(listener, serving));
    (base, held)
}

/// The service as it runs for real: keys in a random order, blocked for the
/// real time. Its base URL.
fn service(config: Config) -> String {
    let (base, _held) = start(config, None, None);
    base
}

/// The service trying keys in the order the configuration lists them. Its
/// base URL.
fn fixed(config: Config) -> String {
    let (base, _held) = start(config, Some(Order::AsConfigured), None);
    base
}

/// The same, a blocked key coming back after `block_time`.
fn fixed_with(config: Config, block_time: Duration) -> (String, Arc<Service>) {
    start(config, Some(Order::AsConfigured), Some(block_time))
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
fn an_invalid_key_is_set_aside_for_good_and_not_tried_again() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, UNAUTHORIZED, BAD_KEY.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
        ])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    // two requests: the second does not touch the key that was shown to be no good
    for _ in 0..2 {
        let (status, _) = ask(&client(), &base, "the-model").expect("the service answers");
        assert_eq!(status, OK);
    }

    assert_eq!(
        keys_of(&provider.asked()),
        vec![
            KEY_ONE.to_string(),
            KEY_TWO.to_string(),
            KEY_TWO.to_string()
        ]
    );
}

#[test]
fn with_every_key_invalid_the_refusal_goes_on_and_then_no_key_is_left() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, UNAUTHORIZED, BAD_KEY.to_string()),
            (KEY_TWO, UNAUTHORIZED, BAD_KEY.to_string()),
        ])],
    );
    let base = fixed(one(provider.base(), &[KEY_ONE, KEY_TWO]));

    // the request that found out: the provider's refusal goes on
    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");
    assert_eq!((status, reply.as_str()), (UNAUTHORIZED, BAD_KEY));
    // a request from then on: nothing is left to try, and nothing comes back
    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");
    assert_eq!(status, SERVICE_UNAVAILABLE);
    assert!(reply.contains(REFUSED_AS_INVALID), "{reply}");
    assert_eq!(provider.asked().len(), 2);
}

#[test]
fn a_concurrency_limit_is_counted_and_the_key_is_kept() {
    for said in [CONCURRENT, OVERLOADED] {
        let provider = Provider::new(
            FIRST,
            vec![Reply::ByKey(vec![
                (KEY_ONE, TOO_MANY_REQUESTS, said.to_string()),
                (KEY_TWO, OK, HELLO_STREAM.to_string()),
            ])],
        );
        let (base, held) = fixed_with(one(provider.base(), &[KEY_ONE, KEY_TWO]), A_SHORT_BLOCK);

        // two requests, both answered; the key that ran into the limit is tried again
        for _ in 0..2 {
            let (status, _) = ask(&client(), &base, "the-model").expect("the service answers");
            assert_eq!(status, OK, "{said}");
        }

        assert_eq!(
            keys_of(&provider.asked()),
            vec![
                KEY_ONE.to_string(),
                KEY_TWO.to_string(),
                KEY_ONE.to_string(),
                KEY_TWO.to_string()
            ],
            "{said}"
        );
        assert_eq!(
            held.providers()[0].blocked_count(),
            NO_KEY_BLOCKED,
            "{said}"
        );
        assert_eq!(held.concurrency_limits(), TWO_LIMITS, "{said}");
    }
}

#[test]
fn a_limit_over_time_or_a_budget_spent_blocks_the_key() {
    for said in [WINDOW, OUT_OF_BUDGET] {
        let provider = Provider::new(
            FIRST,
            vec![Reply::ByKey(vec![
                (KEY_ONE, TOO_MANY_REQUESTS, said.to_string()),
                (KEY_TWO, OK, HELLO_STREAM.to_string()),
            ])],
        );
        let (base, held) = fixed_with(one(provider.base(), &[KEY_ONE, KEY_TWO]), A_SHORT_BLOCK);

        for _ in 0..2 {
            let (status, _) = ask(&client(), &base, "the-model").expect("the service answers");
            assert_eq!(status, OK, "{said}");
        }

        // the second request goes straight to the other key
        assert_eq!(
            keys_of(&provider.asked()),
            vec![
                KEY_ONE.to_string(),
                KEY_TWO.to_string(),
                KEY_TWO.to_string()
            ],
            "{said}"
        );
        assert_eq!(
            held.providers()[0].blocked_count(),
            ONE_KEY_BLOCKED,
            "{said}"
        );
        // and it is no concurrency limit
        assert_eq!(
            held.concurrency_limits(),
            u64::from(NO_LIMIT_COUNTED),
            "{said}"
        );
    }
}

#[test]
fn a_blocked_key_comes_back_when_the_block_time_has_passed() {
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, TOO_MANY_REQUESTS, WINDOW.to_string()),
            (KEY_TWO, OK, HELLO_STREAM.to_string()),
        ])],
    );
    let (base, held) = fixed_with(one(provider.base(), &[KEY_ONE, KEY_TWO]), A_SHORT_BLOCK);

    let _ = ask(&client(), &base, "the-model").expect("the service answers");
    let _ = ask(&client(), &base, "the-model").expect("the service answers");
    assert_eq!(held.providers()[0].blocked_count(), ONE_KEY_BLOCKED);

    // the block time passes, and the flush brings the key back
    std::thread::sleep(PAST_THE_BLOCK);
    assert_eq!(held.providers()[0].blocked_count(), NO_KEY_BLOCKED);
    let (status, _) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!(status, OK);
    // the third request tries it again — and is refused again, as the provider still says so
    assert_eq!(
        keys_of(&provider.asked()),
        vec![
            KEY_ONE.to_string(),
            KEY_TWO.to_string(),
            KEY_TWO.to_string(),
            KEY_ONE.to_string(),
            KEY_TWO.to_string()
        ]
    );
}

#[test]
fn when_every_key_is_blocked_the_request_waits_for_one_to_come_back() {
    // both keys are over their window once; from then on the second one works
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKeyThen {
            rules: vec![
                (KEY_ONE, TOO_MANY_REQUESTS, WINDOW.to_string()),
                (KEY_TWO, TOO_MANY_REQUESTS, WINDOW.to_string()),
            ],
            after: 1,
            then: (KEY_TWO, OK, HELLO_STREAM.to_string()),
        }],
    );
    let (base, _held) = fixed_with(
        one(provider.base(), &[KEY_ONE, KEY_TWO]),
        A_BLOCK_OUTLASTING_A_WAIT,
    );
    let started = Instant::now();

    // no refusal reaches the client: it waits, and is answered
    let (status, reply) = ask(&client(), &base, "the-model").expect("the service answers");

    assert_eq!((status, reply.as_str()), (OK, HELLO_STREAM));
    assert!(
        started.elapsed() >= A_BLOCK_OUTLASTING_A_WAIT,
        "answered at {:?}",
        started.elapsed()
    );
}

#[test]
fn a_client_that_gives_up_waiting_is_given_up_on() {
    // both keys stay over their window for good
    let provider = Provider::new(
        FIRST,
        vec![Reply::ByKey(vec![
            (KEY_ONE, TOO_MANY_REQUESTS, WINDOW.to_string()),
            (KEY_TWO, TOO_MANY_REQUESTS, WINDOW.to_string()),
        ])],
    );
    let (base, _held) = fixed_with(
        one(provider.base(), &[KEY_ONE, KEY_TWO]),
        A_BLOCK_OUTLASTING_A_WAIT,
    );
    // a client with little patience
    let impatient = ureq::AgentBuilder::new()
        .timeout_connect(WAIT)
        .timeout_read(LITTLE_PATIENCE)
        .build();

    // it waits, gets nothing, and goes
    assert!(ask(&impatient, &base, "the-model").is_err());
    std::thread::sleep(UNTIL_IT_IS_NOTICED);

    // from then on the provider is not asked again for it
    let when_it_left = provider.asked().len();
    std::thread::sleep(LONG_AFTER_IT_LEFT);
    assert_eq!(provider.asked().len(), when_it_left);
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
