import { Schema } from "effect"; import { Norn } from "@norn/authoring"
export const Request = Norn.type({ name: "leave.Request", title: "Leave request", version: "1.0.0", properties: Schema.Struct({ id: Schema.String, days: Schema.Int }), identity: [{ name: "primary", properties: ["id"] }] })
const Input = Schema.Struct({ id: Schema.String, days: Schema.Int })
export const Submit = Norn.action({ id: "leave.submit", title: "Submit a leave request", version: "1.0.0", scopeRequired: ["orgId", "environmentId"], input: Input, output: Schema.Struct({ id: Schema.String }), idempotent: true, ledgered: true, effect: { kind: "upsert_input_object", type: Request, objectIdField: "id", writeMode: { kind: "create_only" } }, writes: [{ type: Request, change: "created" }] })
export const LeavePack = Norn.pack({ id: "leave.pack", title: "Leave", version: "1.0.0", artifacts: [Request, Submit] })
