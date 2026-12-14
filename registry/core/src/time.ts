import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const TimeIntervalProperties = Schema.Struct({
  starts_at: Norn.ref("core.time.instant"),
  ends_at: Norn.ref("core.time.instant"),
  timezone: Schema.NullOr(Norn.ref("core.time.iana_timezone")),
})

export const TimeInterval = Norn.interfaceType({
  name: "core.TimeInterval",
  role: "happening",
  title: "Time interval",
  version: "0.1.0",
  description: "A proper half-open temporal interval [starts_at, ends_at) in UTC with an optional canonical IANA timezone label.",
  properties: TimeIntervalProperties,
  invariants: [
    {
      id: "proper_interval",
      message: "starts_at must be strictly before ends_at",
      classification: "integrity",
      rule: { ruleId: "proper_interval", ruleVersion: "3", params: {}, output: { kind: "bool" },
        slice: [{ name: "self", objectType: "core.TimeInterval", key: "triggerObject" }],
        program: { params: [], body: { lets: [
          {id: 0, ty: {kind: "instant"}, op: {kind: "read", path: {alias: "self", property: "starts_at"}}},
          {id: 1, ty: {kind: "instant"}, op: {kind: "read", path: {alias: "self", property: "ends_at"}}},
          {id: 2, ty: {kind: "bool"}, op: {kind: "bin", fun: "lt", lhs: 0, rhs: 1}},
        ], result: 2 } },
      },
    },
  ],
})
