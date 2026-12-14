import { Norn } from "@norn/authoring"
import { Schema } from "effect"

// This fixture pack is loaded only by the isolated scenario.
const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const access = { artifactId: "directory.fixture.org_unit.access.policy", version }
const orgUnit = "org.OrgUnit"
const Empty = Schema.Struct({})
const Id = Schema.Struct({ id: Schema.String })
const OrgUnitInput = Schema.Struct({ id: Schema.String, display_name: Schema.String, unit_code: Schema.String })

export const OrgUnitFixture = Norn.type({
  name: "directory.fixture.OrgUnitSeed", title: "Organizational unit fixture input", version,
  properties: Id,
  identity: [{ name: "primary", properties: ["id"] }],
})

export const OrgUnitFact = Norn.decision({
  id: "directory.fixture.org_unit.emit", title: "Emit a foundation organizational unit", version, contract: "decide",
  scopeRequired: scope,
  input: Schema.Struct({
    slice: Empty,
    event: Schema.Struct({ input: OrgUnitInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("org.OrgUnit"), key: Schema.String,
      values: Schema.Struct({
        id: Schema.String, display_name: Schema.String, unit_code: Schema.String, kind: Schema.Literal("organization"),
      }),
    })),
    commands: Schema.Array(Empty),
    timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{
    op: "create", objectType: "org.OrgUnit", key: ctx.event.input.id,
    values: {
      id: ctx.event.input.id, display_name: ctx.event.input.display_name, unit_code: ctx.event.input.unit_code, kind: "organization",
    },
  }],
  commands: [], timers: [],
}))

export const SeedOrgUnit = Norn.action({
  id: "directory.fixture.org_unit.seed", title: "Seed an organizational unit", version, access, scopeRequired: scope,
  input: OrgUnitInput, output: Id, idempotent: true, ledgered: true,
  dependencies: [{ artifactId: "org.OrgUnit.entity", version: "0.1.0", kind: "entity" }],
  effect: { kind: "upsert_input_object", type: OrgUnitFixture, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: OrgUnitFact,
  writes: [{ type: OrgUnitFixture, change: "created" }, { type: orgUnit, change: "created" }],
})

export const SeedAccess = Norn.access({
  id: "directory.fixture.org_unit.access", title: "Scenario fixture authority", version,
  rules: [
    { ruleId: "read_fixture", resourceType: OrgUnitFixture, actions: ["norn.read"],
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["fixture_loader"] } }] },
    { ruleId: "seed_fixture", resourceType: OrgUnitFixture, actions: [SeedOrgUnit],
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["fixture_loader"] } }] },
    { ruleId: "seed_org_unit", resourceType: orgUnit, actions: [SeedOrgUnit],
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["fixture_loader"] } }] },
  ],
})
