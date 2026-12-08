//! A provider for tests: the real LLM's stand-in.
//!
//! It speaks the OpenAI-compatible protocol too. It keeps what it was asked
//! — the path, the authorization, the body — and answers from a script, one
//! reply per request, unless a standing answer exists for the key.

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;

use crate::http;

const HEADER_AUTHORIZATION: &str = "Authorization";
const NO_REPLY: u16 = 500;
const NO_REPLY_TEXT: &str = "the scripted provider has no reply left";
const NO_RULE: &str = "the scripted provider has no answer for this key";
/// What separates the authorization scheme from the key.
const WORD_END: char = ' ';
/// Where a provider listens for a test: a free local port.
const LISTEN_LOCAL: &str = "127.0.0.1:0";

/// What the provider was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    /// The path of the request, as it came.
    pub path: String,
    /// The authorization the request carried, as it came.
    pub authorization: Option<String>,
    /// The body of the request.
    pub body: String,
}

/// One standing answer: to a key, with a status and a text.
type Rule = (&'static str, u16, String);

/// How the provider answers.
pub enum Reply {
    /// The next request: at once, with this status and this text.
    AtOnce(u16, String),
    /// The next request: in two parts, the first at once and the second only
    /// once `release` lets it go — to show that a reply is passed on as it
    /// arrives.
    InTwoParts {
        first: String,
        second: String,
        release: Receiver<()>,
    },
    /// From the next request on, by the key a request carries — the word
    /// after its authorization's scheme. So that the answer depends neither
    /// on the order keys are tried in, nor on how many requests one ask of a
    /// service becomes. A key with no answer here gets `500`.
    ByKey(Vec<Rule>),
    /// As [`Reply::ByKey`] for `rules` — except that a key its rule has
    /// refused `after` times is answered `then` from then on. For a key that
    /// is blocked for a while, and works again once it comes back.
    ByKeyThen {
        rules: Vec<Rule>,
        after: usize,
        then: Rule,
    },
}

/// What the provider keeps between its requests.
struct State {
    asked: Vec<Asked>,
    replies: VecDeque<Reply>,
    /// The standing answers of [`Reply::ByKey`], by key.
    rules: Vec<Rule>,
    /// Of [`Reply::ByKeyThen`]: per key, after how many refusals it is
    /// answered otherwise — and how.
    then: Vec<(&'static str, usize, Rule)>,
    /// How often each key's standing answer refused it.
    refusals: Vec<(String, usize)>,
}

/// A provider on a local port. It answers the `replies` in order and keeps
/// what it was asked.
pub struct Provider {
    base: String,
    state: Arc<Mutex<State>>,
}

impl Provider {
    /// A provider whose endpoints sit under `path`, as a provider's sit
    /// under its base path.
    ///
    /// # Panics
    ///
    /// When no local port is free.
    pub fn new(path: &str, replies: Vec<Reply>) -> Self {
        let listener = std::net::TcpListener::bind(LISTEN_LOCAL).expect("a local port");
        let base = format!(
            "http://{}{}",
            listener.local_addr().expect("an address"),
            path
        );
        let state = Arc::new(Mutex::new(State {
            asked: Vec::new(),
            replies: replies.into(),
            rules: Vec::new(),
            then: Vec::new(),
            refusals: Vec::new(),
        }));
        let state_in = Arc::clone(&state);
        // on a thread of its own: the loop accepts for as long as it lives
        let _server = thread::spawn(move || {
            http::serve(
                listener,
                Arc::new(move |request: http::Request, reply: &mut http::Reply| {
                    answer(request, reply, &state_in)
                }),
            )
        });
        Self { base, state }
    }

    /// The provider's base URL: where a service should send what it is asked.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// What the provider was asked, in order.
    pub fn asked(&self) -> Vec<Asked> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .asked
            .clone()
    }
}

/// How one request is answered.
enum How {
    /// At once, with a status and a text.
    AtOnce(u16, String),
    /// In two parts, the second released by the test.
    InTwoParts {
        first: String,
        second: String,
        release: Receiver<()>,
    },
}

fn answer(request: http::Request, reply: &mut http::Reply, state: &Mutex<State>) {
    let authorization = request.header(HEADER_AUTHORIZATION).map(str::to_string);
    let key = key_of(authorization.as_deref()).map(str::to_string);
    let body = String::from_utf8_lossy(&request.body).into_owned();
    let asked = Asked {
        path: request.path,
        authorization,
        body,
    };
    let how = {
        let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
        state.asked.push(asked);
        let key = key.as_deref();
        // a standing answer for this key answers, and the script stays as it is
        let mut how = match key.and_then(|key| {
            state
                .rules
                .iter()
                .find(|(known, _, _)| *known == key)
                .cloned()
        }) {
            Some((_, status, text)) => How::AtOnce(status, text),
            None => match state.replies.pop_front() {
                Some(Reply::AtOnce(status, text)) => How::AtOnce(status, text),
                Some(Reply::InTwoParts {
                    first,
                    second,
                    release,
                }) => How::InTwoParts {
                    first,
                    second,
                    release,
                },
                Some(Reply::ByKey(rules)) => {
                    for (known, status, text) in &rules {
                        state.rules.retain(|(had, _, _)| *had != *known);
                        state.rules.push((*known, *status, text.clone()));
                    }
                    let found = key.and_then(|key| {
                        state
                            .rules
                            .iter()
                            .find(|(known, _, _)| *known == key)
                            .cloned()
                    });
                    match found {
                        Some((_, status, text)) => How::AtOnce(status, text),
                        None => How::AtOnce(NO_REPLY, NO_RULE.to_string()),
                    }
                }
                Some(Reply::ByKeyThen { rules, after, then }) => {
                    for (known, status, text) in &rules {
                        state.rules.retain(|(had, _, _)| *had != *known);
                        state.rules.push((*known, *status, text.clone()));
                    }
                    state.then.retain(|(had, _, _)| *had != then.0);
                    state.then.push((then.0, after, then.clone()));
                    let found = key.and_then(|key| {
                        state
                            .rules
                            .iter()
                            .find(|(known, _, _)| *known == key)
                            .cloned()
                    });
                    match found {
                        Some((_, status, text)) => How::AtOnce(status, text),
                        None => How::AtOnce(NO_REPLY, NO_RULE.to_string()),
                    }
                }
                None => How::AtOnce(NO_REPLY, NO_REPLY_TEXT.to_string()),
            },
        };
        // a standing answer that refuses the key counts towards its `then`
        if let (Some(key), How::AtOnce(status, _)) = (key, &how) {
            if *status != http::OK {
                let count = state
                    .refusals
                    .iter()
                    .find(|(known, _)| *known == key)
                    .map_or(0, |(_, n)| *n);
                state.refusals.retain(|(known, _)| known != key);
                state.refusals.push((key.to_string(), count + 1));
                if let Some((_, after, then)) =
                    state.then.iter().find(|(known, _, _)| *known == key)
                {
                    if count + 1 > *after {
                        how = How::AtOnce(then.1, then.2.clone());
                    }
                }
            }
        }
        how
    };
    match how {
        How::AtOnce(status, text) => {
            let _ = reply.start(status, None);
            let _ = reply.write(text.as_bytes());
        }
        How::InTwoParts {
            first,
            second,
            release,
        } => {
            let _ = reply.start(http::OK, None);
            let _ = reply.write(first.as_bytes());
            // the second part waits for the test
            let _ = release.recv();
            let _ = reply.write(second.as_bytes());
        }
    }
}

/// The key in an authorization: the word after its scheme.
fn key_of(authorization: Option<&str>) -> Option<&str> {
    authorization.and_then(|value| value.rsplit(WORD_END).next())
}
