import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const NonNegativeTotalRule: Norn.RulePayloadV3 = {"ruleId":"non_negative_total","ruleVersion":"3","params":{},"output":{"kind":"bool"},"slice":[{"name":"self","objectType":"commerce.TotalBearing","key":"triggerObject"}],"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}}
const NamePresentDefaultRule: Norn.RulePayloadV3 = {"ruleId":"name_present_default_integrity","ruleVersion":"3","params":{},"output":{"kind":"bool"},"slice":[{"name":"self","objectType":"commerce.LegacyInterface","key":"triggerObject"}],"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":4294967295},"op":{"kind":"read","path":{"alias":"self","property":"name"}}},{"id":1,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}}
const NamePresentExplicitRule: Norn.RulePayloadV3 = {"ruleId":"name_present_explicit_integrity","ruleVersion":"3","params":{},"output":{"kind":"bool"},"slice":[{"name":"self","objectType":"commerce.LegacyInterface","key":"triggerObject"}],"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":4294967295},"op":{"kind":"read","path":{"alias":"self","property":"name"}}},{"id":1,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}}

export const TotalBearing = Norn.interfaceType({
  name: "commerce.TotalBearing",
  title: "Total bearing",
  version: "0.1.0",
  properties: Schema.Struct({ total: Schema.Int }),
  invariants: [
    {
      id: "non_negative_total",
      classification: "quality",
      rule: NonNegativeTotalRule,
      message: "total must be non-negative",
    },
  ],
})

export const LegacyInterface = Norn.interfaceType({
  name: "commerce.LegacyInterface",
  title: "Legacy interface",
  version: "0.1.0",
  properties: Schema.Struct({ name: Schema.String }),
  invariants: [
    {
      id: "name_present_default_integrity",
      classification: "integrity",
      rule: NamePresentDefaultRule,
      message: "name must not be empty",
    },
    {
      id: "name_present_explicit_integrity",
      classification: "integrity",
      rule: NamePresentExplicitRule,
      message: "name must not be empty",
    },
  ],
})

export const EmptyInterface = Norn.interfaceType({
  name: "commerce.EmptyInterface",
  title: "Empty interface",
  version: "0.1.0",
  properties: Schema.Struct({ name: Schema.String }),
})
