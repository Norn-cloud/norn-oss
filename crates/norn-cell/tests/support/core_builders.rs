use std::collections::BTreeMap;

use norn_ir::mapping::{
    LinkMap, LogicalSource, MapTarget, MappingFormat, MappingIr, ObjectMap, PropertyMap,
    SourceBinding,
};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx as _, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange, widest_decimal};
use norn_ir::{JsonValue, LinkId, PropertyId};

const TEXT_MAX_BYTES: u32 = 65_536;
pub(crate) fn text_ty() -> CoreType {
    CoreType::Text {
        max_bytes: TEXT_MAX_BYTES,
    }
}

pub(crate) fn widest_decimal_ty(scale: u8) -> CoreType {
    CoreType::Decimal(Box::new(widest_decimal(scale)))
}

fn program_of(lets: Vec<Let>, result: u32) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: ValueId::from_raw(result),
        },
    }
}

use norn_testkit::core_program::Program;
fn read_input(field: &str, ty: CoreType) -> CoreProgram {
    Program::build(|p| p.read(ty, "input", &[], field))
}

pub(crate) fn read_input_text(field: &str) -> CoreProgram {
    read_input(field, text_ty())
}

pub(crate) fn read_input_optional_text(field: &str) -> CoreProgram {
    read_input(
        field,
        CoreType::Option {
            inner: Box::new(text_ty()),
        },
    )
}

pub(crate) fn read_input_decimal(field: &str, scale: u8) -> CoreProgram {
    read_input(field, widest_decimal_ty(scale))
}

pub(crate) fn read_input_instant(field: &str) -> CoreProgram {
    read_input(field, CoreType::Instant)
}

pub(crate) fn prefix_input_text(prefix: &str, field: &str) -> CoreProgram {
    concat_input(field, prefix, true)
}

pub(crate) fn suffix_input_text(field: &str, suffix: &str) -> CoreProgram {
    concat_input(field, suffix, false)
}

fn concat_input(field: &str, text: &str, prefix: bool) -> CoreProgram {
    let mut p = Program::default();
    let read = p.read(text_ty(), "input", &[], field);
    let literal = p.text(text);
    let (a, b) = if prefix {
        (literal, read)
    } else {
        (read, literal)
    };
    let max_bytes = TEXT_MAX_BYTES.saturating_add(u32::try_from(text.len()).unwrap_or(u32::MAX));
    let result = p.binary(CoreType::Text { max_bytes }, BinOp::Add, a, b);
    p.finish(result)
}

pub(crate) fn slice_len_non_negative(
    entry: &str,
    max_len: u32,
    elem_members: BTreeMap<String, CoreType>,
) -> CoreProgram {
    let max_i64 = i64::from(max_len);
    program_of(
        vec![
            Let {
                id: ValueId::from_raw(0),
                ty: CoreType::List {
                    elem: Box::new(CoreType::Record {
                        members: elem_members,
                    }),
                    max_len,
                },
                op: Op::Read {
                    path: ReadPath {
                        alias: "slice".to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(entry.to_owned()),
                    },
                },
            },
            Let {
                id: ValueId::from_raw(1),
                ty: CoreType::Int(IntRange { lo: 0, hi: max_i64 }),
                op: Op::Un {
                    fun: UnOp::Len,
                    arg: ValueId::from_raw(0),
                },
            },
            Let {
                id: ValueId::from_raw(2),
                ty: CoreType::Int(IntRange { lo: 0, hi: 0 }),
                op: Op::Const {
                    value: Literal::Int(0),
                },
            },
            Let {
                id: ValueId::from_raw(3),
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Ge,
                    lhs: ValueId::from_raw(1),
                    rhs: ValueId::from_raw(2),
                },
            },
        ],
        3,
    )
}

pub(crate) fn property_map(property: &str, value: CoreProgram) -> PropertyMap {
    PropertyMap {
        property: PropertyId(property.to_owned()),
        value,
        nested: None,
    }
}

pub(crate) fn link_map(link: &str, target_map: &str, key: CoreProgram) -> LinkMap {
    LinkMap {
        link: LinkId(link.to_owned()),
        target_map: Some(target_map.to_owned()),
        identity_binding: false,
        key,
    }
}

pub(crate) fn object_map(
    id: &str,
    dataset: &str,
    target: (&str, &str),
    identity: (CoreProgram, CoreProgram),
    properties: Vec<PropertyMap>,
    links: Vec<LinkMap>,
) -> ObjectMap {
    ObjectMap {
        id: id.to_owned(),
        source: LogicalSource {
            dataset: dataset.to_owned(),
            nested_in: None,
        },
        target: MapTarget {
            entity: target.0.to_owned(),
            interface: target.1.to_owned(),
        },
        when: None,
        subject: identity.0,
        source_record: identity.1,
        properties,
        links,
        lifecycles: Vec::new(),
        gaps: Vec::new(),
        ignored_fields: Vec::new(),
    }
}

pub(crate) fn generic_mapping(
    source: SourceBinding,
    interfaces: Vec<String>,
    maps: Vec<ObjectMap>,
) -> MappingIr {
    let generic = JsonValue::Object(BTreeMap::from([(
        "parity".to_owned(),
        JsonValue::String("unqualified".to_owned()),
    )]));
    MappingIr {
        format: MappingFormat::V1,
        source,
        interfaces,
        maps,
        path_mappings: Vec::new(),
        entitlements: Vec::new(),
        identity_bindings: Vec::new(),
        source_acl: None,
        extensions: Some(BTreeMap::from([(
            "norn.mapping.generic/1.0.0".to_owned(),
            generic,
        )])),
    }
}
