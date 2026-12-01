//! Tests for the limits of an evaluation.

use super::{Limits, NO_GROW_DEPTH, effective_depth};

fn limits(depth: u32) -> Limits {
    Limits {
        depth,
        ..Limits::default()
    }
}

#[test]
fn a_stack_that_cannot_grow_clamps_the_depth_limit() {
    assert_eq!(effective_depth(limits(1000), Some(8 * 1024 * 1024)), 1000);
    assert_eq!(effective_depth(limits(1000), None), NO_GROW_DEPTH);
    assert_eq!(effective_depth(limits(100), None), 100);
}
