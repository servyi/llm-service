//! `llm-service` — an LLM service that needs no key ([`servyi_llm_service`]).
//!
//! Run it on the host, where the keys may be seen — which a container may
//! not:
//!
//! ```text
//! llm-service --listen 0.0.0.0:8787 --config '{
//!   "provider": "zai",
//!   "url": "https://api.z.ai/api/coding/paas/v4",
//!   "keys": ["the first key", "a second key"] }'
//! ```
//!
//! and point what runs inside the container at it as at an LLM that needs no
//! key: the base URL `http://host.docker.internal:8787`.
//!
//! The configuration is JSON, given as text; what it may hold is documented
//! on [`servyi_llm_service`]. Its keys are in it as text, for this program
//! alone to see: nothing inside the container is ever given one.

use std::sync::Arc;

use servyi_llm_service::command::{options, USAGE};
use servyi_llm_service::{Config, Service};

const LOG_PREFIX: &str = "llm-service: ";
/// What the log says after how many keys a provider holds.
const HOW_MANY_KEYS_HELD: &str = " key(s)";
/// The first argument is the program's own name.
const PROGRAM_NAME: usize = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_CONFIG: i32 = 3;
const EXIT_LISTEN: i32 = 5;

fn main() {
    let options = match options(std::env::args().skip(PROGRAM_NAME)) {
        Ok(options) => options,
        Err(what) => {
            eprint!("{USAGE}");
            eprintln!("{LOG_PREFIX}{what}");
            std::process::exit(EXIT_USAGE);
        }
    };
    eprintln!("{LOG_PREFIX}{}", options.config);
    let service = match Config::parse(&options.config).and_then(Service::new) {
        Ok(service) => service,
        Err(what) => {
            eprintln!("{LOG_PREFIX}{what}");
            std::process::exit(EXIT_CONFIG);
        }
    };
    // one line per provider: its name, where it is, how many keys. Never one.
    for provider in service.providers() {
        eprintln!(
            "{LOG_PREFIX}{} at {}: {}{HOW_MANY_KEYS_HELD}",
            provider.name(),
            provider.url(),
            provider.key_count()
        );
    }
    let listener = match std::net::TcpListener::bind(&options.listen) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("{LOG_PREFIX}cannot listen on {}: {e}", options.listen);
            std::process::exit(EXIT_LISTEN);
        }
    };
    eprintln!(
        "{LOG_PREFIX}listening on {}; passing requests on with the keys",
        options.listen
    );
    servyi_llm_service::serve(listener, Arc::new(service));
}
