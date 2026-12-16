#![doc = " The cooperative v2 admission context."]
#![doc = ""]
#![doc = " Each rule or action core program is admitted exactly once by `norn-core`"]
#![doc = " ([`admit_core`]), which delegates its match tables to the single match"]
#![doc = " authority (`norn-match`) over the scrutinee ranges it infers. The"]
#![doc = " resulting [`ProgramFacts`] are the one source every v2 check reads: the"]
#![doc = " totality report and match reports feed [`summarize`] directly, so a"]
#![doc = " derive admission proved total never joins `commit_pc`, a match that may"]
#![doc = " find no arm does, and a program whose static fuel bound exceeds its"]
#![doc = " budget joins every value it reaches."]
#![doc = ""]
#![doc = " A `RuleIR` v3 payload is admitted from its mandatory typed `program`."]
#![doc = " Raw ZEN text cannot enter this boundary. When the"]
#![doc = " inferred result range is not within the payload's declared `output`, the"]
#![doc = " commit refuses `core.out_of_range` after clearance on some input, so the"]
#![doc = " result's observed label joins `commit_pc` like a precondition: a marked"]
#![doc = " value can never be binary-searched through that refusal."]

use std::collections::BTreeMap;
use std::fmt;

use norn_core::{Abs, AdmittedCore, CheckError, CoreEnv, Totality, admit_core};
use norn_ir::v2::core::{CoreProgram, ReadPath, RulePayloadV3, TotalityReport, TrapSite};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::{ImplicitRead, LabelSet};
use norn_ir::v2::ty::CoreType;

use super::lattice::LabelCatalog;
use super::summary::{DeclassifyGuard, SummaryInput, SummaryReport, WriteTarget, summarize};

#[doc = " Why a v2 program has no admitted facts."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionRefusal {
    #[doc = " Core admission refused the typed program."]
    Core(CheckError),
}

impl fmt::Display for AdmissionRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => write!(formatter, "core admission: {error}"),
        }
    }
}

impl std::error::Error for AdmissionRefusal {}

#[doc = " What an action adds to its program's summary: the values it refuses on"]
#[doc = " and that fix its write set, its writes, the kernel reads that govern it,"]
#[doc = " its declassification guard and the schema labels of its reads."]
#[derive(Debug, Clone, Copy)]
pub struct ActionFlows<'a> {
    pub preconditions: &'a [ValueId],
    pub identity: &'a [ValueId],
    pub writes: &'a [WriteTarget],
    pub governing: &'a [ImplicitRead],
    pub declassify: DeclassifyGuard<'a>,
    pub schema: &'a BTreeMap<ReadPath, LabelSet>,
}

#[doc = " One admitted v2 program and the facts its checks share."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFacts {
    admitted: AdmittedCore,
    totality: TotalityReport,
    escapes_output: bool,
}

impl ProgramFacts {
    #[doc = " Admit `program` once under `env`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`AdmissionRefusal::Core`] when admission refuses it."]
    pub fn admit(program: CoreProgram, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        admit_core(program, env)
            .map(|admitted| Self {
                totality: admitted.report().clone(),
                admitted,
                escapes_output: false,
            })
            .map_err(AdmissionRefusal::Core)
    }

    #[doc = " Bind the program slots to their declared parameters before admission."]
    #[doc = " A result outside the declared output remains a possible trap."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`AdmissionRefusal::Core`] for mismatched inputs or a refused program."]
    pub fn admit_rule(payload: &RulePayloadV3, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        payload.check_params().map_err(|error| {
            AdmissionRefusal::Core(CheckError {
                at: None,
                code: norn_core::ErrorCode::UnknownParam,
                detail: error.to_string(),
            })
        })?;
        let output = &payload.output;
        let mut facts = Self::admit(payload.program.clone(), env)?;
        facts.escapes_output =
            !Abs::of(output).is_ok_and(|out| within(facts.admitted.range(), &out));
        if facts.escapes_output || !is_untyped_empty_list_for(facts.admitted.range(), output) {
            let at = facts.admitted.program().body.result;
            let narrowed = facts.admitted.range().narrowing(output);
            facts
                .totality
                .traps
                .extend(narrowed.into_iter().map(|kind| TrapSite { at, kind }));
        }
        Ok(facts)
    }

    #[doc = " Whether some value of the inferred result range is outside the"]
    #[doc = " payload's declared `output`, so the commit may refuse `core.out_of_range`."]
    #[must_use]
    pub const fn escapes_output(&self) -> bool {
        self.escapes_output
    }

    #[doc = " The admitted program and its analysis."]
    #[must_use]
    pub const fn admitted(&self) -> &AdmittedCore {
        &self.admitted
    }

    #[doc = " Whether the program can neither trap, leave its declared output nor"]
    #[doc = " run out of fuel, so it yields a value on every admitted input."]
    #[must_use]
    pub fn total(&self) -> bool {
        self.totality.traps.is_empty() && !self.escapes_output && !self.over_budget()
    }

    #[doc = " Whether the static fuel bound exceeds the budget."]
    #[must_use]
    pub fn over_budget(&self) -> bool {
        match self.admitted.totality() {
            Totality::Total => false,
            Totality::Fallible { over_budget, .. } => over_budget,
        }
    }

    #[doc = " The information-flow summary of this program with `flows`, read"]
    #[doc = " from the shared admission facts."]
    #[must_use]
    pub fn summarize(&self, catalog: &LabelCatalog, flows: &ActionFlows<'_>) -> SummaryReport {
        let mut preconditions = flows.preconditions.to_vec();
        if self.escapes_output {
            preconditions.push(self.admitted.program().body.result);
        }
        let input = SummaryInput {
            program: self.admitted.program(),
            totality: &self.totality,
            matches: self.admitted.match_reports(),
            preconditions: &preconditions,
            identity: flows.identity,
            writes: flows.writes,
            governing: flows.governing,
            declassify: flows.declassify,
            schema: flows.schema,
            fuel_over_budget: self.over_budget(),
        };
        summarize(catalog, &input)
    }
}

fn is_untyped_empty_list_for(range: &Abs, output: &CoreType) -> bool {
    match (range, output) {
        (Abs::List { max_len: 0, elem }, CoreType::List { .. }) => {
            matches!(elem.as_ref(), Abs::Json)
        }
        (Abs::Opt { inner, .. }, CoreType::Option { inner: target }) => {
            is_untyped_empty_list_for(inner, target)
        }
        _ => false,
    }
}

#[doc = " Whether every value `range` admits is one `target` admits, per [`Abs::contains`]."]
fn within(range: &Abs, target: &Abs) -> bool {
    match (range, target) {
        (Abs::Bool, Abs::Bool)
        | (Abs::Currency, Abs::Currency)
        | (Abs::Instant, Abs::Instant)
        | (Abs::Duration, Abs::Duration)
        | (Abs::Json | Abs::Record(_), Abs::Json) => true,
        (Abs::Int { lo, hi }, Abs::Int { lo: tlo, hi: thi }) => tlo <= lo && hi <= thi,
        (
            Abs::Dec { scale, lo, hi, .. },
            Abs::Dec {
                scale: tscale,
                lo: tlo,
                hi: thi,
                ..
            },
        ) => scale == tscale && tlo <= lo && hi <= thi,
        (Abs::Text { max_bytes }, Abs::Text { max_bytes: tmax }) => max_bytes <= tmax,
        (Abs::Enum(values), Abs::Enum(tvalues)) => values.is_subset(tvalues),
        (Abs::Enum(values), Abs::Text { max_bytes }) => values
            .iter()
            .all(|value| u32::try_from(value.len()).is_ok_and(|len| len <= *max_bytes)),
        (Abs::Date { lo, hi }, Abs::Date { lo: tlo, hi: thi }) => tlo <= lo && hi <= thi,
        (
            Abs::Opt { may_none, inner },
            Abs::Opt {
                may_none: tnone,
                inner: tinner,
            },
        ) => (!may_none || *tnone) && within(inner, tinner),
        (Abs::List { max_len: 0, elem }, Abs::List { .. })
            if matches!(elem.as_ref(), Abs::Json) =>
        {
            true
        }
        (
            Abs::List { max_len, elem },
            Abs::List {
                max_len: tlen,
                elem: telem,
            },
        ) => max_len <= tlen && within(elem, telem),
        (Abs::Record(members), Abs::Record(tmembers)) => {
            members.keys().eq(tmembers.keys())
                && members
                    .values()
                    .zip(tmembers.values())
                    .all(|(member, tmember)| within(member, tmember))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_core::CoreEnv;
    use norn_ir::PropertyId;
    use norn_ir::v2::closure::LawPolicy;
    use norn_ir::v2::core::{
        Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource, RulePayloadV3, RuleVersionV3,
    };
    use norn_ir::v2::idx::{Idx, IdxVec, TableId, ValueId};
    use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
    use norn_ir::v2::ty::{CoreType, IntRange};

    use super::ProgramFacts;

    fn vid(raw: u32) -> ValueId {
        ValueId::from_raw(raw)
    }

    fn text_lit(id: u32, value: &str) -> Let {
        let max_bytes = u32::try_from(value.len()).unwrap_or(u32::MAX);
        Let {
            id: vid(id),
            ty: CoreType::Text { max_bytes },
            op: Op::Const {
                value: Literal::Text(value.to_owned()),
            },
        }
    }

    fn text_read(id: u32, property: &str) -> Let {
        Let {
            id: vid(id),
            ty: CoreType::Text { max_bytes: 65_536 },
            op: Op::Read {
                path: ReadPath {
                    alias: "event".to_owned(),
                    hops: Vec::new(),
                    property: PropertyId(property.to_owned()),
                },
            },
        }
    }

    fn record_let(id: u32, fields: Vec<(&str, ValueId, CoreType)>) -> (Let, CoreType) {
        let mut field_ids = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (name, field_id, ty) in fields {
            field_ids.insert(name.to_owned(), field_id);
            members.insert(name.to_owned(), ty);
        }
        let ty = CoreType::Record { members };
        let binding = Let {
            id: vid(id),
            ty: ty.clone(),
            op: Op::Record { fields: field_ids },
        };
        (binding, ty)
    }

    fn rule_payload(program: CoreProgram, output: CoreType) -> RulePayloadV3 {
        RulePayloadV3 {
            rule_id: "test.typed_lists".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output,
            slice: Vec::new(),
            program,
            bound: None,
            on_unknown: LawPolicy::ImplicitRefusal,
        }
    }

    fn snapshot_env() -> CoreEnv {
        CoreEnv {
            aliases: BTreeMap::from([("event".to_owned(), ReadSource::Snapshot)]),
            budget: 5_000_000,
        }
    }

    #[test]
    fn bounded_heterogeneous_record_list_rule_is_total_and_oversized_is_fallible() {
        let (set_rec, _) = record_let(
            2,
            vec![
                ("op", vid(0), CoreType::Text { max_bytes: 3 }),
                ("key", vid(1), CoreType::Text { max_bytes: 65_536 }),
            ],
        );
        let (transition_rec, _) = record_let(
            6,
            vec![
                ("op", vid(3), CoreType::Text { max_bytes: 10 }),
                ("key", vid(4), CoreType::Text { max_bytes: 65_536 }),
                ("transition", vid(5), CoreType::Text { max_bytes: 5 }),
            ],
        );
        let base_lets = vec![
            text_lit(0, "set"),
            text_read(1, "id"),
            set_rec,
            text_lit(3, "transition"),
            text_read(4, "id"),
            text_lit(5, "count"),
            transition_rec,
        ];
        let mut bounded_lets = base_lets.clone();
        let bounded_ty = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 2,
        };
        bounded_lets.push(Let {
            id: vid(7),
            ty: bounded_ty.clone(),
            op: Op::List {
                items: vec![vid(2), vid(6)],
            },
        });
        let bounded_rule = rule_payload(
            CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: bounded_lets,
                    result: vid(7),
                },
            },
            bounded_ty,
        );
        let bounded = ProgramFacts::admit_rule(&bounded_rule, &snapshot_env())
            .expect("bounded heterogeneous list admits");
        assert!(bounded.total());
        assert!(!bounded.escapes_output());

        let mut oversized_lets = base_lets;
        let oversized_ty = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 3,
        };
        oversized_lets.push(Let {
            id: vid(7),
            ty: oversized_ty.clone(),
            op: Op::List {
                items: vec![vid(2), vid(6), vid(2)],
            },
        });
        let oversized_rule = rule_payload(
            CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: oversized_lets,
                    result: vid(7),
                },
            },
            oversized_ty,
        );
        let oversized = ProgramFacts::admit_rule(&oversized_rule, &snapshot_env())
            .expect("oversized list analyzes");
        assert!(!oversized.total());
    }

    #[test]
    fn typed_record_list_and_untyped_empty_list_satisfy_declared_list_outputs() {
        let (row_rec, row_ty) =
            record_let(1, vec![("op", vid(0), CoreType::Text { max_bytes: 3 })]);
        let typed_list_prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    text_lit(0, "set"),
                    row_rec,
                    Let {
                        id: vid(2),
                        ty: CoreType::List {
                            elem: Box::new(row_ty.clone()),
                            max_len: 1,
                        },
                        op: Op::List {
                            items: vec![vid(1)],
                        },
                    },
                ],
                result: vid(2),
            },
        };
        let json_list_output = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 2,
        };
        let typed_facts = ProgramFacts::admit_rule(
            &rule_payload(typed_list_prog, json_list_output),
            &snapshot_env(),
        )
        .expect("typed record list admits for JsonExt list output");
        assert!(typed_facts.total());
        assert!(!typed_facts.escapes_output());

        let empty_prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: vid(0),
                    ty: CoreType::List {
                        elem: Box::new(CoreType::JsonExt),
                        max_len: 0,
                    },
                    op: Op::List { items: Vec::new() },
                }],
                result: vid(0),
            },
        };
        let typed_output = CoreType::List {
            elem: Box::new(row_ty),
            max_len: 4,
        };
        let empty_facts =
            ProgramFacts::admit_rule(&rule_payload(empty_prog, typed_output), &snapshot_env())
                .expect("untyped empty list admits for typed record list output");
        assert!(empty_facts.total());
        assert!(!empty_facts.escapes_output());
    }

    #[test]
    fn wrongly_typed_empty_list_escapes_declared_output() {
        let int_empty_prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: vid(0),
                    ty: CoreType::List {
                        elem: Box::new(CoreType::Int(IntRange { lo: 0, hi: 10 })),
                        max_len: 0,
                    },
                    op: Op::List { items: Vec::new() },
                }],
                result: vid(0),
            },
        };
        let bool_list_output = CoreType::List {
            elem: Box::new(CoreType::Bool),
            max_len: 4,
        };
        let facts = ProgramFacts::admit_rule(
            &rule_payload(int_empty_prog, bool_list_output),
            &snapshot_env(),
        )
        .expect("program analyzes");
        assert!(facts.escapes_output());
        assert!(!facts.total());
    }

    #[test]
    fn collect_match_rule_enforces_canonical_byte_limit() {
        let build_collect = |item_let: Let, elem_ty: CoreType| -> RulePayloadV3 {
            let mut arms = IdxVec::new();
            for _ in 0..3 {
                arms.push(Arm {
                    pats: vec![Pat::Wild],
                    guard: None,
                    body: Block {
                        lets: Vec::new(),
                        result: vid(1),
                    },
                })
                .expect("push arm");
            }
            let mut tables = IdxVec::new();
            tables
                .push(MatchTable {
                    hit_policy: HitPolicyV3::Collect,
                    columns: vec![CoreType::Bool],
                    arms,
                })
                .expect("push table");
            let list_ty = CoreType::List {
                elem: Box::new(elem_ty),
                max_len: 3,
            };
            rule_payload(
                CoreProgram {
                    params: IdxVec::new(),
                    tables,
                    body: Block {
                        lets: vec![
                            Let {
                                id: vid(0),
                                ty: CoreType::Bool,
                                op: Op::Read {
                                    path: ReadPath {
                                        alias: "event".to_owned(),
                                        hops: Vec::new(),
                                        property: PropertyId("flag".to_owned()),
                                    },
                                },
                            },
                            item_let,
                            Let {
                                id: vid(2),
                                ty: list_ty.clone(),
                                op: Op::Match {
                                    table: TableId::from_raw(0),
                                    scrutinees: vec![vid(0)],
                                },
                            },
                        ],
                        result: vid(2),
                    },
                },
                list_ty,
            )
        };

        let oversized = build_collect(text_read(1, "id"), CoreType::Text { max_bytes: 65_536 });
        let oversized_facts = ProgramFacts::admit_rule(&oversized, &snapshot_env())
            .expect("oversized collect analyzes");
        assert!(!oversized_facts.total());

        let bounded = build_collect(text_lit(1, "ok"), CoreType::Text { max_bytes: 2 });
        let bounded_facts =
            ProgramFacts::admit_rule(&bounded, &snapshot_env()).expect("bounded collect admits");
        assert!(bounded_facts.total());
    }
}
