use std::rc::Rc;

use super::{Holds, MapVal, Seq, Size, StructVal, Val, VariantVal};
use crate::check::types::{StructId, SumId};
use crate::host_fn::Capability;

struct Mark;

fn capability() -> Val {
    Val::Capability(Capability::new(Mark).erase())
}

#[test]
fn a_capability_is_found_anywhere_in_a_value() {
    assert!(!Val::None.has_capability());
    assert!(!Val::Int(1).has_capability());
    assert!(capability().has_capability());
    let list = Val::List(Rc::new(Seq {
        items: vec![Val::Int(1), capability()],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    assert!(list.has_capability());
    let map = Val::Map(Rc::new(MapVal {
        entries: vec![(Val::Str("a".into()), capability())],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    assert!(map.has_capability());
    let set = Val::Set(Rc::new(Seq {
        items: vec![capability()],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    assert!(set.has_capability());
    let nested = Val::List(Rc::new(Seq {
        items: vec![Val::Int(1), capability()],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    let structure = Val::Struct(Rc::new(StructVal {
        id: StructId::new(0),
        decl: StructId::new(0),
        fields: vec![Val::Int(1), nested],
        set: vec![true, true].into(),
        depth: 2,
        size: Size { parts: 4, text: 0 },
        holds: Holds::Known,
    }));
    assert!(structure.has_capability());
    let variant = Val::Variant(Rc::new(VariantVal {
        sum: SumId::new(0),
        decl: SumId::new(0),
        index: 0,
        fields: vec![capability()],
        set: vec![true],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    assert!(variant.has_capability());
}
