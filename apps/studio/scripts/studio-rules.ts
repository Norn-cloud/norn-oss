import type { AppField, Comparison } from "../exact/blueprint.ts"
import { fieldMeasures, typedAmount } from "../exact/formula.ts"
import { choice, fieldValue, option, type Form, type Values } from "./studio-form.ts"

export const operators = [
  choice("present","Has a value"),choice("eq","Equals"),choice("ne","Differs from"),
  choice("gt","Above"),choice("ge","At least"),choice("lt","Below"),choice("le","At most"),
]
export const typedComparison = (v: Values, prefix: string, fields: AppField[], saved?: Comparison): Comparison => {
  const operator = fieldValue(v,prefix + "operator") as Comparison["operator"], key = fieldValue(v,prefix + "field")
  if (operator === "present") return {field:key,operator,value:""}
  const value = fieldValue(v,prefix + "value"), measure = fieldMeasures(fields.filter(field => field.key === key && field.kind === "money"))[0]
  if (saved?.other && saved.field === key && saved.value === value) return {field:key,operator,value,other:true}
  return {field:key,operator,value:measure ? typedAmount(measure,value) : value}
}
export function stepConditions(f: Form, fields: AppField[], items: Comparison[] = []) {
  const prefixes = Array.from({ length: 6 }, (_, i) => "when" + (i + 1) + "_")
  prefixes.forEach((prefix, i) => {
    const title = "Only when " + (i + 1), item = items[i]
    f.select(prefix + "field", title, [...fields.map(option), choice("", "Remove")], item?.field ?? "")
    f.select(prefix + "operator", title + " operator", operators, item?.operator)
    f.field(prefix + "value", title + " value", item?.value)
  })
  return (v: Values) => prefixes.filter(prefix => v[prefix + "field"]).map(prefix => typedComparison(v, prefix, fields, items[prefixes.indexOf(prefix)]))
}
