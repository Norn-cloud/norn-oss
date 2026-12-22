import type { AppField, Comparison } from "../exact/blueprint.ts"
import { choice, fieldValue, option, type Form, type Values } from "./studio-form.ts"

const operators = [
  choice("present","Has a value"),choice("eq","Equals"),choice("ne","Differs from"),
  choice("gt","Above"),choice("ge","At least"),choice("lt","Below"),choice("le","At most"),
]
const comparison = (v: Values, prefix = ""): Comparison => {
  const operator = fieldValue(v,prefix + "operator") as Comparison["operator"]
  return {field:fieldValue(v,prefix + "field"),operator,value:operator === "present" ? "" : fieldValue(v,prefix + "value")}
}
export function stepConditions(f: Form, fields: AppField[], items: Comparison[] = []) {
  const prefixes = Array.from({ length: 6 }, (_, i) => "when" + (i + 1) + "_")
  prefixes.forEach((prefix, i) => {
    const title = "Only when " + (i + 1), item = items[i]
    f.select(prefix + "field", title, [...fields.map(option), choice("", "Remove")], item?.field ?? "")
    f.select(prefix + "operator", title + " operator", operators, item?.operator)
    f.field(prefix + "value", title + " value", item?.value)
  })
  return (v: Values) => prefixes.filter(prefix => v[prefix + "field"]).map(prefix => comparison(v, prefix))
}
