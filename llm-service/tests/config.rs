//! The configuration: what it may hold, as text, and what it must.
//!
//! The scenario literals below are test data; they are the one class the
//! inline_literal policy exempts via allow, as in `servyi/states`.
#![allow(unknown_lints)] // plain clippy does not know the driver's lints
#![allow(inline_literal)]

use servyi_llm_service::{Config, Service};

const ZAI: &str = "zai";
const OTHER: &str = "other";
const URL: &str = "https://example.test/v4";
const FIRST_KEY: &str = "the-first-key-0123456789";
const SECOND_KEY: &str = "a-second-key-0123456789";
const TWO_KEYS: usize = 2;

const NOT_THE_JSON: &str = "is not the JSON";
const NAMED_TWICE: &str = "names this provider twice";
const NO_KEYS: &str = "has no keys";
const NO_NAME: &str = "has no name";

const ONE: &str = r#"{ "provider": "zai", "url": "https://example.test/v4",
                    "keys": ["the-first-key-0123456789", "a-second-key-0123456789"] }"#;
const SEVERAL: &str = r#"{ "providers": [
    { "provider": "zai", "url": "https://example.test/v4", "keys": ["the-first-key-0123456789"] },
    { "provider": "other", "url": "https://other.test/v1", "keys": ["another-key-0123456789"] }
] }"#;
const TWICE: &str = r#"{ "providers": [
    { "provider": "zai", "url": "https://example.test/v4", "keys": ["the-first-key-0123456789"] },
    { "provider": "zai", "url": "https://other.test/v1", "keys": ["another-key-0123456789"] }
] }"#;
const NO_KEYS_AT_ALL: &str =
    r#"{ "provider": "zai", "url": "https://example.test/v4", "keys": [] }"#;
const NO_NAME_AT_ALL: &str = r#"{ "provider": "", "url": "https://example.test/v4",
                             "keys": ["the-first-key-0123456789"] }"#;
const SOMETHING_ELSE: &str = r#"{ "provider": "zai" }"#;

/// The service the configuration `json` holds, or what is wrong with it.
fn held(json: &str) -> Result<Service, String> {
    Config::parse(json).and_then(Service::new)
}

#[test]
fn one_provider_is_what_its_text_says() {
    let service = held(ONE).expect("the configuration is well formed");

    let providers = service.providers();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].name(), ZAI);
    assert_eq!(providers[0].url(), URL);
    assert_eq!(providers[0].key_count(), TWO_KEYS);
}

#[test]
fn several_providers_sit_under_providers() {
    let service = held(SEVERAL).expect("the configuration is well formed");

    let names: Vec<&str> = service
        .providers()
        .iter()
        .map(|provider| provider.name())
        .collect();
    assert_eq!(names, vec![ZAI, OTHER]);
}

#[test]
fn what_a_configuration_must_have_it_says_when_it_lacks_it() {
    let twice = held(TWICE).expect_err("a provider is named twice");
    assert!(twice.contains(NAMED_TWICE), "{twice}");

    let no_keys = held(NO_KEYS_AT_ALL).expect_err("a provider has no keys");
    assert!(no_keys.contains(NO_KEYS), "{no_keys}");

    let no_name = held(NO_NAME_AT_ALL).expect_err("a provider has no name");
    assert!(no_name.contains(NO_NAME), "{no_name}");

    let other_shape = held(SOMETHING_ELSE).expect_err("not this configuration");
    assert!(other_shape.contains(NOT_THE_JSON), "{other_shape}");

    let not_json = held("provider zai").expect_err("not JSON at all");
    assert!(not_json.contains(NOT_THE_JSON), "{not_json}");
}

#[test]
fn what_is_shown_of_a_configuration_never_carries_a_key() {
    let config = Config::parse(ONE).expect("the configuration is read");
    let service = Service::new(config.clone()).expect("the keys are taken as they are");

    let shown = format!("{config:?} {service:?}");

    assert!(shown.contains(ZAI) && shown.contains(URL), "{shown}");
    assert!(
        !shown.contains(FIRST_KEY) && !shown.contains(SECOND_KEY),
        "{shown}"
    );
}
