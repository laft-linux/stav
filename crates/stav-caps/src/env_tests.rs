//! Tests of the environment capability.

use stav::{CallCx, Limits};

use super::*;

fn cx() -> CallCx<'static> {
    CallCx::detached(Limits::default().string_bytes)
}

#[test]
fn an_environment_without_names_holds_nothing() {
    assert_eq!(Env::new().lookup(&cx(), "PATH"), None);
}

#[test]
fn a_name_the_host_allows_is_read() {
    let path = std::env::var("PATH").expect("the tests run with a PATH");
    let env = Env::new().allow("PATH");
    assert_eq!(env.lookup(&cx(), "PATH"), Some(path));
}

#[test]
fn a_name_the_host_does_not_allow_is_absent() {
    let env = Env::new().allow("PATH");
    assert_eq!(env.lookup(&cx(), "HOME"), None);
}

#[test]
fn a_name_that_is_not_set_is_absent() {
    let env = Env::new().allow("STAV_CAPS_A_VARIABLE_NOBODY_SETS");
    assert_eq!(env.lookup(&cx(), "STAV_CAPS_A_VARIABLE_NOBODY_SETS"), None);
}

#[test]
fn the_names_of_one_environment_do_not_reach_another() {
    let one = Env::new().allow("PATH");
    let other = Env::new().allow("HOME");
    assert!(one.lookup(&cx(), "PATH").is_some());
    assert_eq!(other.lookup(&cx(), "PATH"), None);
}
