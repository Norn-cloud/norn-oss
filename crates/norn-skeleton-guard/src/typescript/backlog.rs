pub(super) const DATA: &[&str] = &[
    "apps/studio/test/fixtures/",
    "tools/lint/corpus/",
    "tools/norn-ts/corpus/",
    "tools/norn-ts/fixtures/",
];

pub(super) const UNCOVERED: &[&str] = &["tools/norn-ts/test/domain-examples.test.ts"];

#[rustfmt::skip]
pub(super) const BANNED: &[(&str, usize)] = &[
    ("packages/norn-sdk/test/client.test.ts", 5),
    ("packages/norn-sdk/test/resources.types.ts", 9),
    ("packages/norn-sdk/test/schema.test.ts", 2),
    ("tools/norn-ts/profile/norn-authoring.d.ts", 122),
    ("tools/norn-ts/templates/agent-v2/rejected.ts", 1),
    ("tools/norn-ts/test/action-nullable.test.ts", 1),
    ("tools/norn-ts/test/analytics-and-units.test.ts", 8),
    ("tools/norn-ts/test/apply.test.ts", 3),
    ("tools/norn-ts/test/authoring-shell.test.ts", 9),
    ("tools/norn-ts/test/authoring-sugar.test.ts", 3),
    ("tools/norn-ts/test/codegen.test.ts", 6),
    ("tools/norn-ts/test/core-wire.types.ts", 5),
    ("tools/norn-ts/test/data-pack.test.ts", 12),
    ("tools/norn-ts/test/dev-harness.ts", 1),
    ("tools/norn-ts/test/domain-examples.test.ts", 1),
    ("tools/norn-ts/test/explain.test.ts", 4),
    ("tools/norn-ts/test/governed-create.test.ts", 1),
    ("tools/norn-ts/test/labels.test.ts", 8),
    ("tools/norn-ts/test/law.test.ts", 1),
    ("tools/norn-ts/test/model.test.ts", 4),
    ("tools/norn-ts/test/ontology-pack.test.ts", 1),
    ("tools/norn-ts/test/pack-link.test.ts", 1),
    ("tools/norn-ts/test/registry-packs.test.ts", 4),
    ("tools/norn-ts/test/soundness-authoring.test.ts", 4),
    ("tools/norn-ts/test/taxonomy-constructors.test.ts", 10),
    ("tools/norn-ts/test/temporal-enum.test.ts", 13),
    ("tools/norn-ts/test/temporal-intervals.test.ts", 3),
    ("tools/norn-ts/test/time-org-foundation.test.ts", 20),
    ("tools/norn-ts/test/widget-builder.test.ts", 4),
];

pub(super) const PEERS: &[(&str, &str, &str)] = &[(
    "packages/norn-sdk/bun.lock",
    "typescript",
    "openapi-typescript",
)];
