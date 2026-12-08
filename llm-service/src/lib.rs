//! An LLM service that needs no key.
//!
//! It acts like an LLM: a client speaks the OpenAI-compatible protocol to it
//! and sends no key. It runs where the keys *can* be read — outside a
//! container — and passes what it is asked on to the real LLM, with a key.
//! What runs inside the container connects to it and holds no key at all.
//!
//! A request is passed on as it came — its path after the provider's base
//! URL, its body, its content type — with two changes, both about keys: its
//! authorization becomes one of the provider's keys, and its model loses the
//! provider's name. A reply is passed back as it arrives, so a stream stays a
//! stream.
//!
//! # The configuration
//!
//! JSON, given to the binary `llm-service` as text, on its command line. One
//! provider:
//!
//! ```json
//! { "provider": "zai",
//!   "url": "https://api.z.ai/api/coding/paas/v4",
//!   "keys": ["the first key, as it is", "a second key, as it is"] }
//! ```
//!
//! or several, each of that shape, under `"providers": […]`.
//!
//! The keys are in it as text. The service runs on the host, where it is
//! permitted to see them; what runs inside a container never is, and sends
//! none.
//!
//! # Choosing a provider
//!
//! The request chooses, in its `model`: `zai/glm-5.3-flash` goes to the
//! provider `zai`, as the model `glm-5.3-flash`. When one provider is
//! configured, the model goes as it is.
//!
//! # Several keys
//!
//! A request tries its provider's keys in a random order. A key the provider
//! refuses — for being used too much, or for not being valid — is set aside
//! and the next is tried. A refusal reaches the client only when every key
//! was refused. A key just refused for use is tried last for a while.
//!
//! # Its own endpoint
//!
//! `GET /health` answers `200` without asking any provider, to show that the
//! service is there.

use std::fmt;
use std::io;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

pub mod command;
mod http;
#[cfg(feature = "test-support")]
pub mod mock;

/// The limit on opening a connection to a provider.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a provider may stay silent in a reply the service is passing
/// on. A long one may legitimately pause between its pieces.
const READ_TIMEOUT: Duration = Duration::from_secs(600);
/// For how long a key the provider refused for use stays blocked: from the
/// moment it is put aside until the next flush brings every blocked key back.
const BLOCK_TIME: Duration = Duration::from_secs(60);
/// How often a request that has no key to use looks again — and looks
/// whether the client gave up.
const WAIT_SLICE: Duration = Duration::from_millis(200);

/// The one endpoint of the service's own.
const HEALTH_PATH: &str = "/health";
const HEALTH_ANSWER: &str = "ok";
const PLAIN_TEXT_TYPE: &str = "text/plain";
const JSON_TYPE: &str = "application/json";

const NOT_FOUND: u16 = 404;
const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const TOO_MANY_REQUESTS: u16 = 429;
const INTERNAL_ERROR: u16 = 500;
const BAD_GATEWAY: u16 = 502;
const SERVICE_UNAVAILABLE: u16 = 503;

const HEADER_AUTHORIZATION: &str = "Authorization";
const HEADER_CONTENT_TYPE: &str = "Content-Type";
const HEADER_ACCEPT: &str = "Accept";
/// What goes before the key, in the authorization header.
const AUTHORIZATION_SCHEME: &str = "Bearer ";
/// A request's path starts with this; anything else is not passed on.
const PATH_SEPARATOR: char = '/';
const QUERY_MARKER: char = '?';
/// What separates a provider's name from the model in a request.
const MODEL_SEPARATOR: char = '/';
const MODEL_SEPARATOR_TEXT: &str = "/";
const FIELD_PROVIDERS: &str = "providers";
const FIELD_MODEL: &str = "model";
const FIELD_ERROR: &str = "error";
const FIELD_CODE: &str = "code";
/// The configuration of exactly one provider.
const ONE_PROVIDER: usize = 1;

/// How many codes say that too much was asked at once.
const CONCURRENCY_CODE_COUNT: usize = 2;
/// The codes the provider answers when too much is asked at once — as
/// opposed to a limit over time, or a budget spent. From the provider's list
/// of error codes, `https://docs.z.ai/api-reference/api-code`: 1302, "rate
/// limit reached for requests"; 1305, "the service may be temporarily
/// overloaded". Every other refusal for use is taken as a limit over time.
const CONCURRENCY_CODES: [&str; CONCURRENCY_CODE_COUNT] = ["1302", "1305"];

/// What providers say when a key is being used too much.
const SIG_RATE_LIMIT: &str = "rate limit";
const SIG_RATE_LIMIT_SLASH: &str = "rate_limit";
const SIG_TOO_MANY_REQUESTS: &str = "too many requests";
const SIG_HTTP_429: &str = "code: 429";
const SIG_CODE_1302: &str = "code: 1302";
const SIG_CODE_1305: &str = "code: 1305";

const LOG_PREFIX: &str = "[llm-service] ";
const LOG_ARROW: &str = " -> ";
const LOG_COMMA: &str = ", ";
/// What the log says of a request that named no provider, of its own
/// endpoint, and of a request every key of which was refused.
const LOG_NO_PROVIDER: &str = "-";
const LOG_HEALTH: &str = "health";
const LOG_EVERY_KEY: &str = "every key";
const LOG_INVALID: &str = "ERROR: an invalid key, set aside for good:";
const LOG_TOO_CONCURRENT: &str = "too much at once, counted:";
const LOG_BLOCKED: &str = "blocked for use:";
const LOG_WAITING: &str = "every key is blocked: waiting for one to come back";
const LOG_CLIENT_GONE: &str = "the client gave up: so does this request";
const LOG_FOR: &str = " for ";

const CTX_PATH: &str = "the request's path does not start with a slash";
const CTX_BODY: &str = "the request's body is not a JSON object";
const CTX_MODEL: &str = "the request's body names no model";
const CTX_JSON: &str = "the configuration is not the JSON it should be";
const CTX_NAME: &str = "a provider of the configuration has no name";
const CTX_TWICE: &str = "the configuration names this provider twice";
const CTX_URL: &str = "is not a URL";
const CTX_NO_KEYS: &str = "has no keys";
const CTX_NO_PROVIDER: &str = "no provider of the configuration is named; they are";
const CTX_UNREACHABLE: &str = "the LLM could not be reached";
const CTX_RESERIALIZE: &str = "the request's body could not be written again as JSON";
const CTX_NO_KEY_LEFT: &str = "every key of this provider was refused as invalid";

/// What the log and the debug output call a key.
const KEY_HELD: &str = "<held>";
const DEBUG_SERVICE: &str = "Service";
const DEBUG_PROVIDER: &str = "Provider";
/// Where a count starts.
const NO_COUNT: u64 = 0;
const DEBUG_NAME: &str = "provider";
const DEBUG_URL: &str = "url";
const DEBUG_KEYS: &str = "keys";

/// The configuration: one provider, or several under `providers`.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub enum Config {
    One(ProviderConfig),
    Several { providers: Vec<ProviderConfig> },
}

/// One provider of the configuration.
#[derive(Clone, Deserialize)]
pub struct ProviderConfig {
    /// What a request names it by, before the slash in its model.
    pub provider: String,
    /// Its base URL, the OpenAI-compatible one.
    pub url: String,
    /// The keys, as they are.
    pub keys: Vec<String>,
}

impl Config {
    /// The configuration in the JSON `text`.
    pub fn parse(text: &str) -> Result<Config, String> {
        serde_json::from_str(text).map_err(|e| format!("{CTX_JSON}: {e}"))
    }

    /// The providers it names, in order.
    fn providers(&self) -> Vec<ProviderConfig> {
        match self {
            Config::One(one) => vec![one.clone()],
            Config::Several { providers } => providers.clone(),
        }
    }
}

/// How many keys each provider has — never a key.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.providers().iter()).finish()
    }
}

/// Its name, its URL and how many keys it has — never a key.
impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(DEBUG_PROVIDER)
            .field(DEBUG_NAME, &self.provider)
            .field(DEBUG_URL, &self.url)
            .field(DEBUG_KEYS, &self.keys.len())
            .finish()
    }
}

/// A key the service holds.
struct Key {
    value: String,
    /// Set once the provider showed it to be no good; never cleared.
    invalid: AtomicBool,
}

/// A provider as the service holds it: its keys in two tables.
pub struct Provider {
    name: String,
    url: url::Url,
    /// Every key, by its number in the configuration — what both tables
    /// point at.
    keys: Vec<Key>,
    /// The main table: the keys a request may use now.
    active: Mutex<Vec<usize>>,
    /// The second table: the keys the provider refused for use. The block
    /// time brings them all back to the main table at once.
    blocked: Mutex<Vec<usize>>,
}

impl Provider {
    /// Its name, as a request names it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How many keys it holds.
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    /// Its base URL, the OpenAI-compatible one.
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// How many of its keys are blocked for use right now.
    pub fn blocked_count(&self) -> usize {
        self.blocked.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// The main table's keys to try, in the service's order. A key shown to
    /// be no good is not among them.
    fn active(&self, order: &Order) -> Vec<usize> {
        let active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let mut ids: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&id| !self.keys[id].invalid.load(Ordering::Relaxed))
            .collect();
        if matches!(order, Order::Random) {
            fastrand::shuffle(&mut ids);
        }
        ids
    }

    /// Move the key from the main table to the second.
    fn block(&self, id: usize) {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|&there| there != id);
        let mut blocked = self.blocked.lock().unwrap_or_else(|p| p.into_inner());
        if !blocked.contains(&id) {
            blocked.push(id);
        }
    }

    /// Take the key out of both tables, for good.
    fn retire(&self, id: usize) {
        self.keys[id].invalid.store(true, Ordering::Relaxed);
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|&there| there != id);
        self.blocked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|&there| there != id);
    }

    /// The second table back into the main one: every key at once.
    fn release(&self) {
        let returned = std::mem::take(&mut *self.blocked.lock().unwrap_or_else(|p| p.into_inner()));
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        for id in returned {
            if !self.keys[id].invalid.load(Ordering::Relaxed) && !active.contains(&id) {
                active.push(id);
            }
        }
        // the main table stays in the configuration's order
        active.sort_unstable();
    }

    /// For the log: which key, of how many. Never the key.
    fn which(&self, id: usize) -> String {
        format!("{DEBUG_KEY}{id}{LOG_OF}{}", self.keys.len())
    }
}

const DEBUG_KEY: &str = "key ";
const LOG_OF: &str = " of ";

/// Its name, its URL and how many keys it holds — never a key.
impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(DEBUG_PROVIDER)
            .field(DEBUG_NAME, &self.name)
            .field(DEBUG_URL, &self.url)
            .field(DEBUG_KEYS, &format!("{KEY_HELD} x {}", self.keys.len()))
            .finish()
    }
}

/// Whether an error is the provider asking to wait: a key is being used too
/// much. In the words of the providers in use.
pub fn is_rate_limit(reason: &str) -> bool {
    let lower = reason.to_lowercase();
    [
        SIG_RATE_LIMIT,
        SIG_RATE_LIMIT_SLASH,
        SIG_TOO_MANY_REQUESTS,
        SIG_HTTP_429,
        SIG_CODE_1302,
        SIG_CODE_1305,
    ]
    .iter()
    .any(|signature| lower.contains(signature))
}

/// In which order a request tries a provider's keys.
pub enum Order {
    /// A random one first — what the service does.
    Random,
    /// As the configuration lists them. For tests, so that what they assert
    /// does not depend on the throw of the dice: only a test build — one
    /// with the feature `test-support` — has the setter that sets it.
    AsConfigured,
}

/// What the service needs: the providers, and their keys.
pub struct Service {
    providers: Vec<Provider>,
    agent: ureq::Agent,
    order: Order,
    block_time: Duration,
    /// How often a provider said that too much was asked at once. One count
    /// for the whole service.
    concurrency_limits: AtomicU64,
}

impl Service {
    /// The service for `config`, keys and all.
    pub fn new(config: Config) -> Result<Self, String> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(READ_TIMEOUT)
            .build();
        let mut providers = Vec::new();
        for configured in config.providers() {
            providers.push(hold(configured, &providers)?);
        }
        Ok(Self {
            providers,
            agent,
            order: Order::Random,
            block_time: BLOCK_TIME,
            concurrency_limits: AtomicU64::new(NO_COUNT),
        })
    }

    /// The same, trying keys in the order `order` says. For tests.
    #[cfg(feature = "test-support")]
    pub fn with_order(mut self, order: Order) -> Self {
        self.order = order;
        self
    }

    /// The same, with a blocked key coming back after `block_time`. For
    /// tests.
    #[cfg(feature = "test-support")]
    pub fn with_block_time(mut self, block_time: Duration) -> Self {
        self.block_time = block_time;
        self
    }

    /// The providers the service passes requests on to.
    pub fn providers(&self) -> &[Provider] {
        &self.providers
    }

    /// How often a provider said that too much was asked at once, since the
    /// service started.
    pub fn concurrency_limits(&self) -> u64 {
        self.concurrency_limits.load(Ordering::Relaxed)
    }

    /// The provider a request's model names, and the model without the
    /// provider's name.
    fn route(&self, model: &str) -> Result<(&Provider, String), String> {
        let mut parts = model.split(MODEL_SEPARATOR);
        if let Some(name) = parts.next() {
            if let Some(provider) = self.named(name) {
                return Ok((
                    provider,
                    parts.collect::<Vec<_>>().join(MODEL_SEPARATOR_TEXT),
                ));
            }
        }
        if let Some(the_one) = self
            .providers
            .first()
            .filter(|_| self.providers.len() == ONE_PROVIDER)
        {
            return Ok((the_one, model.to_string()));
        }
        let names: Vec<&str> = self
            .providers
            .iter()
            .map(|provider| provider.name.as_str())
            .collect();
        Err(format!("{CTX_NO_PROVIDER} {}", names.join(LOG_COMMA)))
    }

    fn named(&self, name: &str) -> Option<&Provider> {
        self.providers.iter().find(|provider| provider.name == name)
    }
}

/// Take a configured provider as the service holds it.
fn hold(configured: ProviderConfig, held: &[Provider]) -> Result<Provider, String> {
    let ProviderConfig {
        provider,
        url,
        keys,
    } = configured;
    if provider.is_empty() {
        return Err(CTX_NAME.to_string());
    }
    if held.iter().any(|other| other.name == provider) {
        return Err(format!("{CTX_TWICE}: {provider}"));
    }
    if keys.is_empty() {
        return Err(format!("{provider} {CTX_NO_KEYS}"));
    }
    let url = url::Url::parse(&url).map_err(|_| format!("{provider}: {url} {CTX_URL}"))?;
    let count = keys.len();
    let held = keys
        .into_iter()
        .map(|value| Key {
            value,
            invalid: AtomicBool::new(false),
        })
        .collect();
    Ok(Provider {
        name: provider,
        url,
        keys: held,
        active: Mutex::new((0..count).collect()),
        blocked: Mutex::new(Vec::new()),
    })
}

/// Never the keys.
impl fmt::Debug for Service {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(DEBUG_SERVICE)
            .field(FIELD_PROVIDERS, &self.providers)
            .finish()
    }
}

/// Answer every request that reaches `listener`, for as long as it lives —
/// and, every block time, bring every blocked key back.
pub fn serve(listener: TcpListener, service: Arc<Service>) {
    let flushing = Arc::clone(&service);
    let _flusher = thread::spawn(move || loop {
        thread::sleep(flushing.block_time);
        for provider in flushing.providers() {
            provider.release();
        }
    });
    // the parameters are spelled out: through `Arc::new`, a closure is not
    // told what signature it is meant to have
    http::serve(
        listener,
        Arc::new(move |request: http::Request, reply: &mut http::Reply| {
            answer(request, reply, &service)
        }),
    );
}

/// What a provider said when it refused a key — kept in case every key is.
struct Refusal {
    status: u16,
    content_type: Option<String>,
    body: String,
}

/// Answer one request.
fn answer(request: http::Request, reply: &mut http::Reply, service: &Arc<Service>) {
    let method = request.method.as_str();
    let path = request.path.as_str();
    if path == HEALTH_PATH {
        passed(method, path, LOG_HEALTH, http::OK);
        let _ = reply.start(http::OK, Some(PLAIN_TEXT_TYPE));
        let _ = reply.write(HEALTH_ANSWER.as_bytes());
        return;
    }
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(&request.body) else {
        return refused_locally(request, reply, http::BAD_REQUEST, CTX_BODY);
    };
    let Some(model) = body.get(FIELD_MODEL).and_then(Value::as_str) else {
        return refused_locally(request, reply, http::BAD_REQUEST, CTX_MODEL);
    };
    let (provider, bare) = match service.route(model) {
        Ok(routed) => routed,
        Err(what) => return not_found(request, reply, what),
    };
    let Some(target) = target(&provider.url, path) else {
        return refused_locally(request, reply, http::BAD_REQUEST, CTX_PATH);
    };
    let _ = body.insert(FIELD_MODEL.to_string(), Value::String(bare));
    let Ok(bytes) = serde_json::to_vec(&Value::Object(body)) else {
        return refused_locally(request, reply, INTERNAL_ERROR, CTX_RESERIALIZE);
    };

    let name = provider.name.as_str();
    // what this request has seen the provider refuse so far
    let mut seen: Option<Refusal> = None;
    'keys: loop {
        let ids = provider.active(&service.order);
        if ids.is_empty() {
            // A blocked key comes back; a key shown to be no good never does.
            if provider.blocked_count() == NO_KEY {
                let _ = last_refusal_for(reply, method, path, name, seen.take());
                return;
            }
            eprintln!("{LOG_PREFIX}{name}: {LOG_WAITING}");
            if give_up(reply, method, path) {
                return;
            }
            thread::sleep(WAIT_SLICE);
            continue 'keys;
        }
        let mut only_concurrency = true;
        for id in ids {
            let which = provider.which(id);
            let mut ask = service.agent.post(target.as_str()).set(
                HEADER_AUTHORIZATION,
                &format!("{AUTHORIZATION_SCHEME}{}", provider.keys[id].value),
            );
            for header in [HEADER_CONTENT_TYPE, HEADER_ACCEPT] {
                if let Some(value) = request.header(header) {
                    ask = ask.set(header, value);
                }
            }
            match ask.send_bytes(&bytes) {
                Ok(response) => {
                    let status = response.status();
                    // only the content type is passed on: the body arrives as
                    // this client decodes it, not as the provider encoded it
                    let content_type = response.content_type();
                    let content_type =
                        (!content_type.is_empty()).then_some(content_type.to_string());
                    passed(method, path, &which, status);
                    if reply.start(status, content_type.as_deref()).is_err() {
                        return;
                    }
                    let _ = reply.pipe(&mut response.into_reader());
                    return;
                }
                Err(ureq::Error::Status(status, response)) => {
                    let content_type = response.content_type();
                    let content_type =
                        (!content_type.is_empty()).then_some(content_type.to_string());
                    let text = response.into_string().unwrap_or_default();
                    passed(method, path, &which, status);
                    let refusal = Refusal {
                        status,
                        content_type,
                        body: text,
                    };
                    match verdict(status, &refusal.body) {
                        Verdict::Invalid | Verdict::TooConcurrent | Verdict::Spent => {
                            let _ = reply.start(status, refusal.content_type.as_deref());
                            let _ = reply.write(refusal.body.as_bytes());
                            return;
                        }
                        // the request's fault, not the key's: passed on as it is
                        Verdict::NotAboutTheKey => {
                            let _ = reply.start(status, refusal.content_type.as_deref());
                            let _ = reply.write(refusal.body.as_bytes());
                            return;
                        }
                        Verdict::Invalid => {
                            eprintln!("{LOG_PREFIX}{LOG_INVALID} {name}, {which}");
                            provider.retire(id);
                            only_concurrency = false;
                            seen = Some(refusal);
                        }
                        Verdict::TooConcurrent => {
                            // counted, and nothing else: a later request tries this key again
                            let count = service
                                .concurrency_limits
                                .fetch_add(ONE_MORE, Ordering::Relaxed)
                                + ONE_MORE;
                            eprintln!(
                                "{LOG_PREFIX}{name}, {which}: {LOG_TOO_CONCURRENT}{LOG_FOR}{count}"
                            );
                            seen = Some(refusal);
                        }
                        Verdict::Spent => {
                            let block_time = service.block_time;
                            eprintln!(
                                "{LOG_PREFIX}{name}, {which}: {LOG_BLOCKED}{LOG_FOR}{block_time:?}"
                            );
                            provider.block(id);
                            only_concurrency = false;
                            seen = Some(refusal);
                        }
                    }
                }
                Err(e) => {
                    passed(method, path, &which, BAD_GATEWAY);
                    let _ = reply.start(BAD_GATEWAY, Some(PLAIN_TEXT_TYPE));
                    let _ = reply.write(format!("{CTX_UNREACHABLE}: {e}").as_bytes());
                    return;
                }
            }
        }
        if only_concurrency {
            // Too much was asked at once, and nothing else: the refusal goes
            // on, and a later request tries its luck again.
            if let Some(refusal) = seen {
                passed(method, path, LOG_EVERY_KEY, refusal.status);
                let _ = reply.start(refusal.status, refusal.content_type.as_deref());
                let _ = reply.write(refusal.body.as_bytes());
            }
            return;
        }
        // Keys were blocked or retired: wait a moment, then try what is left.
        if give_up(reply, method, path) {
            return;
        }
        thread::sleep(WAIT_SLICE);
    }
    /// What became of the provider's keys, for a request that found none to
    /// use: the refusal this request saw goes on if there was one; else the
    /// service says of what it knows — every key was shown to be no good.
    fn last_refusal_for(
        reply: &mut http::Reply,
        method: &str,
        path: &str,
        name: &str,
        seen: Option<Refusal>,
    ) -> io::Result<()> {
        match seen {
            Some(refusal) => {
                passed(method, path, LOG_EVERY_KEY, refusal.status);
                reply.start(refusal.status, refusal.content_type.as_deref())?;
                reply.write(refusal.body.as_bytes())
            }
            None => {
                passed(method, path, LOG_EVERY_KEY, SERVICE_UNAVAILABLE);
                eprintln!("{LOG_PREFIX}{LOG_INVALID} {name}: {CTX_NO_KEY_LEFT}");
                reply.start(SERVICE_UNAVAILABLE, Some(JSON_TYPE))?;
                let mut error = serde_json::Map::new();
                let _ = error.insert(
                    FIELD_ERROR.to_string(),
                    Value::String(format!("{name}: {CTX_NO_KEY_LEFT}")),
                );
                reply.write(serde_json::to_vec(&error).unwrap_or_default().as_slice())
            }
        }
    }

    /// Whether the client gave up — its connection closed — and, if so, say so.
    fn give_up(reply: &mut http::Reply, method: &str, path: &str) -> bool {
        match reply.client_gone() {
            Ok(true) => {
                eprintln!("{LOG_PREFIX}{method} {path}: {LOG_CLIENT_GONE}");
                true
            }
            Ok(false) => false,
            Err(e) => {
                eprintln!("{LOG_PREFIX}{method} {path}: {LOG_CLIENT_GONE} ({e})");
                true
            }
        }
    }

    /// How much one more concurrency limit adds to the count.
    const ONE_MORE: u64 = 1;
    const NO_KEY: usize = 0;

    /// What the provider said of a key.
    enum Verdict {
        /// Nothing about the key: the request itself was refused.
        NotAboutTheKey,
        /// The key is no good, and will not become good.
        Invalid,
        /// Too much was asked at once. The key is fine; it is only counted.
        TooConcurrent,
        /// Used too much in a window, or out of budget: the key is blocked for a
        /// while.
        Spent,
    }

    /// What a refusal says of the key it was made with.
    fn verdict(status: u16, text: &str) -> Verdict {
        if status == UNAUTHORIZED || status == FORBIDDEN {
            return Verdict::Invalid;
        }
        if status != TOO_MANY_REQUESTS && !is_rate_limit(text) {
            return Verdict::NotAboutTheKey;
        }
        match code_in(text) {
            Some(code) if CONCURRENCY_CODES.contains(&code.as_str()) => Verdict::TooConcurrent,
            _ => Verdict::Spent,
        }
    }

    /// The provider's own code in the body of an error, when it has one:
    /// `{"error":{"code":"1302", …}}`.
    fn code_in(text: &str) -> Option<String> {
        let body: Value = serde_json::from_str(text).ok()?;
        let code = body.get(FIELD_ERROR)?.get(FIELD_CODE)?;
        Some(match code {
            Value::String(code) => code.clone(),
            number => number.to_string(),
        })
    }

    /// Answer from the service itself, in plain text: the request was not one
    /// the service could pass on.
    fn refused_locally(
        request: http::Request,
        reply: &mut http::Reply,
        status: u16,
        why: &'static str,
    ) {
        passed(
            request.method.as_str(),
            request.path.as_str(),
            LOG_NO_PROVIDER,
            status,
        );
        let _ = reply.start(status, Some(PLAIN_TEXT_TYPE));
        let _ = reply.write(why.as_bytes());
    }

    /// Answer that no provider is named, in JSON: the way an LLM says what is
    /// wrong with a request.
    fn not_found(request: http::Request, reply: &mut http::Reply, what: String) {
        passed(
            request.method.as_str(),
            request.path.as_str(),
            LOG_NO_PROVIDER,
            NOT_FOUND,
        );
        let mut error = serde_json::Map::new();
        let _ = error.insert(FIELD_ERROR.to_string(), Value::String(what));
        let _ = reply.start(NOT_FOUND, Some(JSON_TYPE));
        let _ = reply.write(serde_json::to_vec(&error).unwrap_or_default().as_slice());
    }

    /// One line about a request, for whoever runs the service: what came, and
    /// what went back. Never a body, never a key.
    fn passed(method: &str, path: &str, who: &str, status: u16) {
        eprintln!("{LOG_PREFIX}{method} {path}{LOG_ARROW}{who}{LOG_ARROW}{status}");
    }

    /// Where a provider's base URL and a request's path meet.
    fn target(upstream: &url::Url, path: &str) -> Option<url::Url> {
        let mut parts = path.split(QUERY_MARKER);
        let path = parts.next()?;
        if !path.starts_with(PATH_SEPARATOR) {
            return None;
        }
        let mut target = upstream.clone();
        let _ = target.path_segments_mut().ok()?.pop_if_empty().extend(
            path.split(PATH_SEPARATOR)
                .filter(|segment| !segment.is_empty()),
        );
        if let Some(query) = parts.next() {
            target.set_query(Some(query));
        }
        Some(target)
    }
}
