//! Tests of the clock capability.

use super::*;

#[test]
fn a_fixed_clock_does_not_move() {
    let clock = Clock::fixed(1_000);
    assert_eq!(clock.now(), 1_000);
    assert_eq!(clock.now(), 1_000);
}

#[test]
fn a_fixed_clock_holds_a_time_before_the_epoch() {
    assert_eq!(Clock::fixed(-5).now(), -5);
}

#[test]
fn the_system_clock_is_near_the_present() {
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the machine is past 1970")
        .as_secs();
    let now = Clock::system().now();
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the machine is past 1970")
        .as_secs();
    assert!(
        i64::try_from(before).expect("the time fits") <= now
            && now <= i64::try_from(after).expect("the time fits"),
        "{before} <= {now} <= {after}"
    );
}
