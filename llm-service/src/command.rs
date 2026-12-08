//! The command line of `llm-service`: what it may be told, and what it says
//! when it is told wrong.
//!
//! It lives in the library, and is tested from `tests/command.rs`, and not
//! as unit tests of the binary: a crate's unit tests are run through its
//! library, and these would not be run at all.

/// Where to listen when `--listen` is not given: this machine only.
pub const LISTEN_DEFAULT: &str = "127.0.0.1:8787";
pub const FLAG_LISTEN: &str = "--listen";
pub const FLAG_CONFIG: &str = "--config";

/// What a debug log says of the configuration: never its text, which holds
/// the keys.
const CONFIG_HELD: &str = "<text, with the keys>";
const DEBUG_OPTIONS: &str = "Options";
const DEBUG_LISTEN: &str = "listen";
const DEBUG_CONFIG: &str = "config";

/// What the service was asked to do. The configuration is in it as text,
/// keys and all — so it is never shown.
pub struct Options {
    /// Where to listen.
    pub listen: String,
    /// The configuration, as text.
    pub config: String,
}

/// Where it listens; never the configuration's text.
impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct(DEBUG_OPTIONS)
            .field(DEBUG_LISTEN, &self.listen)
            .field(DEBUG_CONFIG, &self.config)
            .finish()
    }
}

pub const USAGE: &str = "llm-service — an LLM service that needs no key

USAGE:
    llm-service [--listen ADDRESS] --config JSON

    --listen  ADDRESS   where to accept requests; default 127.0.0.1:8787.
                         For a container, an address it can reach,
                         such as 0.0.0.0:8787
    --config  JSON      the configuration, as text. One provider, in this
                         shape (a JSON object; the quotes are left out
                         here):
                           { provider: zai, url: https://…/v4,
                             keys: [the first key, a second key] }
                         or several of them, under providers. A request
                         names its provider in its model, as
                         zai/glm-5.3-flash; with one provider it need not.
                         The keys are in it as text: run this on the host,
                         where they may be seen, never inside a container.

A client connects to it as to an LLM that needs no key, and its requests
reach the real LLM with a key. GET /health answers ok.
";

/// The options in `args` — the arguments after the program's own name — or
/// what is wrong with them.
pub fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        listen: LISTEN_DEFAULT.to_string(),
        config: String::new(),
    };
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            FLAG_LISTEN => options.listen = value,
            FLAG_CONFIG => options.config = value,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if options.config.is_empty() {
        return Err(format!("{FLAG_CONFIG} is missing"));
    }
    Ok(options)
}
