//! Tests for the facts of a unit.

use proptest::prelude::*;

use super::*;
use crate::check::model::{IncludeFact, LetFact, LocalId, UnitId};

fn fact() -> impl Strategy<Value = Fact> {
    let ty = (0..4u32).prop_map(TypeId);
    prop_oneof![
        4 => ty.clone().prop_map(|ty| Fact::Expr(ExprFact {
            ty,
            meaning: Meaning::Plain,
            reads: Box::default(),
        })),
        2 => (ty, 0..4u32).prop_map(|(ty, id)| Fact::Expr(ExprFact {
            ty,
            meaning: Meaning::Local(LocalId(id)),
            reads: Box::default(),
        })),
        1 => (0..4u32).prop_map(|id| Fact::Let(LetFact::Local(LocalId(id)))),
        1 => (0..4u32).prop_map(|id| Fact::Include(IncludeFact::File(UnitId(id)))),
    ]
}

proptest! {
    #[test]
    fn each_node_keeps_the_last_fact_it_was_given(
        given in prop::collection::vec((0..8usize, fact()), 0..40),
    ) {
        let mut facts = Facts::new(6);
        let mut expected: [Option<Fact>; 6] = Default::default();
        for (index, fact) in given {
            facts.set(index, fact.clone());
            if let Some(slot) = expected.get_mut(index) {
                *slot = Some(fact);
            }
        }
        for index in 0..8 {
            let known = expected.get(index).and_then(Option::as_ref);
            prop_assert_eq!(format!("{:?}", facts.get(index)), format!("{known:?}"));
        }
        prop_assert_eq!(facts.iter().count(), expected.iter().flatten().count());
    }
}
