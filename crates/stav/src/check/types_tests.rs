use super::{ByteTypes, TypeId, Types};
use crate::eval::Eval;
use crate::{Host, ImportRoot, Limits, MemoryLoader, Profile, RootSpec, check};

#[test]
fn repeated_fields_share_the_byte_classification_of_their_payload() {
    let fields = (0..1024)
        .map(|i| format!("f{i}: T"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "struct Record<T> {{ {fields} }}
         type Payload<T> = Result<Record<T>, Str>
         struct Root {{ text: Payload<Str>, data: Payload<Data>, raw: Payload<Bytes> }}"
    );
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).unwrap();
    let record = checked
        .types
        .structs
        .iter()
        .find(|d| d.name == "Root")
        .unwrap();
    let limits = Limits {
        steps: 0,
        value_bytes: 0,
        ..Limits::default()
    };
    let eval = Eval::new(&checked, limits, None, None, None);
    for _ in 0..1024 {
        for (field, (explicit, including_data)) in
            record
                .fields
                .iter()
                .zip([(false, false), (false, true), (true, true)])
        {
            assert_eq!(eval.may_hold_bytes(field.ty, false), explicit);
            assert_eq!(eval.may_hold_bytes(field.ty, true), including_data);
        }
    }
}

#[test]
fn recursive_payloads_reach_bytes_from_both_sides_of_a_cycle() {
    let source = "struct Branch { next: List<Link> where nonEmpty, metadata: Data }
                  type Link = | more(branch: Branch) | end(raw: Bytes)
                  struct Root { branch: Branch, link: Link }";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let checked = check(&host, &root).unwrap();
    let record = checked
        .types
        .structs
        .iter()
        .find(|d| d.name == "Root")
        .unwrap();
    for field in &record.fields {
        assert!(checked.byte_types.may_hold_bytes(field.ty, false));
    }
}

#[test]
fn deeply_chained_inference_variables_use_their_final_binding() {
    let mut types = Types::new();
    let mut binding = types.list(TypeId::BYTES);
    let mut inferred = Vec::new();
    for _ in 0..32_768 {
        let ty = types.fresh_var();
        *types.vars.last_mut().unwrap() = Some(binding);
        inferred.push(ty);
        binding = ty;
    }
    let unbound = types.fresh_var();
    let bytes = ByteTypes::new(&types);
    assert!(!bytes.may_hold_bytes(unbound, true));
    for ty in inferred {
        assert!(bytes.may_hold_bytes(ty, false));
    }
}
