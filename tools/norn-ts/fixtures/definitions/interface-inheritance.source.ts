import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const CodePresentRule: Norn.RulePayloadV3 = {"ruleId":"code_present","ruleVersion":"3","params":{},"output":{"kind":"bool"},"slice":[{"name":"self","objectType":"inheritance.Located","key":"triggerObject"}],"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":4294967295},"op":{"kind":"read","path":{"alias":"self","property":"code"}}},{"id":1,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}}

export const Named = Norn.interfaceType({
  name: "inheritance.Named", title: "Named", version: "0.1.0",
  properties: Schema.Struct({ code: Schema.String }),
})

export const Located = Norn.interfaceType({
  name: "inheritance.Located", title: "Located", version: "0.1.0",
  extends: [Named], properties: Schema.Struct({}),
  invariants: [{ id: "code_present", classification: "integrity", rule: CodePresentRule, message: "code is present" }],
})
