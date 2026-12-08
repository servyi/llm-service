//! The command line: what it takes, and what it says when it is wrong.
//!
//! The scenario literals below are test data; they are the one class the
//! inline_literal policy exempts via allow, as in `servyi/states`.
#![allow(unknown_lints)] // plain clippy does not know the driver's lints
#![allow(inline_literal)]

use servyi_llm_service::command::{options, FLAG_CONFIG, FLAG_LISTEN, LISTEN_DEFAULT};

const ADDRESS: &str = "0.0.0.0:9000";
/// A configuration's text — with a key in it.
const CONFIG: &str =
    r#"{"provider":"zai","url":"https://example.test/v4","keys":["a-key-0123456789"]}"#;
const THE_KEY: &str = "a-key-0123456789";

#[test]
fn every_option_is_taken() {
    let given = options(
        [FLAG_LISTEN, ADDRESS, FLAG_CONFIG, CONFIG]
            .map(str::to_string)
            .into_iter(),
    )
    .expect("the options are well formed");

    assert_eq!(given.listen, ADDRESS);
    assert_eq!(given.config, CONFIG);
}

#[test]
fn what_is_missing_is_named() {
    let none = options(std::iter::empty()).expect_err("nothing was given");

    assert!(none.contains(FLAG_CONFIG), "{none}");
}

#[test]
fn the_listen_address_defaults_to_this_machine() {
    let given = options([FLAG_CONFIG, CONFIG].map(str::to_string).into_iter())
        .expect("the options are well formed");

    assert_eq!(given.listen, LISTEN_DEFAULT);
}

#[test]
fn what_the_options_show_of_them_never_carries_the_configuration() {
    let given = options([FLAG_CONFIG, CONFIG].map(str::to_string).into_iter())
        .expect("the options are well formed");

    let shown = format!("{given:?}");

    assert!(shown.contains(LISTEN_DEFAULT), "{shown}");
    assert!(!shown.contains(THE_KEY), "{shown}");
}
