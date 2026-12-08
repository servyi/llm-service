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
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
/// For how long a key the provider just refused for use is tried last.
const LIMIT_MEMORY: Duration = Duration::from_secs(30);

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
/// The configuration of exactly one provider.
const ONE_PROVIDER: usize = 1;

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
const LOG_REFUSED: &str = "the provider refused this key";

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

/// What the log and the debug output call a key.
const KEY_HELD: &str = "<held>";
const DEBUG_SERVICE: &str = "Service";
const DEBUG_PROVIDER: &str = "Provider";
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

/// A key the service holds, and when its provider last refused it for use.
struct Key {
    value: String,
    refused: Mutex<Option<Instant>>,
}

impl Key {
    /// Whether the provider refused this key for use just now.
    fn refused_just_now(&self) -> bool {
        self.refused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|at| at.elapsed() < LIMIT_MEMORY)
    }
}

/// A provider as the service holds it.
pub struct Provider {
    name: String,
    url: url::Url,
    keys: Vec<Key>,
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

    /// The keys to try, in order: the service's order, and one the provider
    /// just refused for use last.
    fn order(&self, order: &Order) -> Vec<usize> {
        let mut order = match order {
            Order::Random => shuffled(self.keys.len()),
            Order::AsConfigured => (0..self.keys.len()).collect(),
        };
        // a stable sort: among those refused just now the order stays
        order.sort_by_key(|&index| self.keys[index].refused_just_now());
        order
    }

    /// Note what the provider did with the key at `index`.
    fn note(&self, index: usize, refused_for_use: bool) {
        let mut refused = self.keys[index]
            .refused
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *refused = refused_for_use.then_some(Instant::now());
    }

    /// For the log: which key, of how many. Never the key.
    fn which(&self, index: usize) -> String {
        format!("{DEBUG_KEY}{index}{LOG_OF}{}", self.keys.len())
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
        })
    }

    /// The same, trying keys in the order `order` says. For tests.
    #[cfg(feature = "test-support")]
    pub fn with_order(mut self, order: Order) -> Self {
        self.order = order;
        self
    }

    /// The providers the service passes requests on to.
    pub fn providers(&self) -> &[Provider] {
        &self.providers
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
    let held = keys
        .into_iter()
        .map(|value| Key {
            value,
            refused: Mutex::new(None),
        })
        .collect();
    Ok(Provider {
        name: provider,
        url,
        keys: held,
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

/// Answer every request that reaches `listener`, for as long as it lives.
pub fn serve(listener: TcpListener, service: Arc<Service>) {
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

    let mut last_refusal: Option<Refusal> = None;
    for index in provider.order(&service.order) {
        let which = provider.which(index);
        let name = provider.name.as_str();
        let mut ask = service.agent.post(target.as_str()).set(
            HEADER_AUTHORIZATION,
            &format!("{AUTHORIZATION_SCHEME}{}", provider.keys[index].value),
        );
        for name in [HEADER_CONTENT_TYPE, HEADER_ACCEPT] {
            if let Some(value) = request.header(name) {
                ask = ask.set(name, value);
            }
        }
        match ask.send_bytes(&bytes) {
            Ok(response) => {
                provider.note(index, false);
                let status = response.status();
                // only the content type is passed on: the body arrives as
                // this client decodes it, not as the provider encoded it
                let content_type = response.content_type();
                let content_type = (!content_type.is_empty()).then_some(content_type.to_string());
                passed(method, path, &which, status);
                if reply.start(status, content_type.as_deref()).is_err() {
                    return;
                }
                let _ = reply.pipe(&mut response.into_reader());
                return;
            }
            Err(ureq::Error::Status(status, response)) => {
                let content_type = response.content_type();
                let content_type = (!content_type.is_empty()).then_some(content_type.to_string());
                let text = response.into_string().unwrap_or_default();
                let refused = status == TOO_MANY_REQUESTS
                    || status == UNAUTHORIZED
                    || status == FORBIDDEN
                    || is_rate_limit(&text);
                passed(method, path, &which, status);
                if !refused {
                    let _ = reply.start(status, content_type.as_deref());
                    let _ = reply.write(text.as_bytes());
                    return;
                }
                eprintln!("{LOG_PREFIX}{name}: {LOG_REFUSED}");
                provider.note(index, true);
                last_refusal = Some(Refusal {
                    status,
                    content_type,
                    body: text,
                });
            }
            Err(e) => {
                passed(method, path, &which, BAD_GATEWAY);
                let _ = reply.start(BAD_GATEWAY, Some(PLAIN_TEXT_TYPE));
                let _ = reply.write(format!("{CTX_UNREACHABLE}: {e}").as_bytes());
                return;
            }
        }
    }
    // every key was refused: the last refusal goes on
    if let Some(Refusal {
        status,
        content_type,
        body,
    }) = last_refusal
    {
        passed(method, path, LOG_EVERY_KEY, status);
        let _ = reply.start(status, content_type.as_deref());
        let _ = reply.write(body.as_bytes());
    }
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

/// The numbers below `len`, in a random order.
fn shuffled(len: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    fastrand::shuffle(&mut order);
    order
}
