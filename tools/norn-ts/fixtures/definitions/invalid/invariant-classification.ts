import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const PositiveRule: Norn.RulePayloadV3 = {"ruleId":"positive","ruleVersion":"3","params":{},"output":{"kind":"bool"},"slice":[{"name":"self","objectType":"commerce.Invalid","key":"triggerObject"}],"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}}

export const Invalid = Norn.interfaceType({
  name: "commerce.Invalid",
  title: "Invalid",
  version: "0.1.0",
  properties: Schema.Struct({ total: Schema.Int }),
  invariants: [{
    id: "positive",
    classification: "",
    rule: PositiveRule,
    message: "total must be non-negative",
  }],
})
