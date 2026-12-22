import { isArabic } from "./area-text.ts"
import { behaviorText } from "./behavior-locale.ts"
import { gridData, type GridColumnInput, type GridData, type GridOption, type GridSourceRow, type GridValueInput } from "./grid.ts"
import { trialRow, type CellOperator, type RuleField, type RuleFinding, type RuleInput, type RulePart, type RuleProof, type RuleRow, type RuleSheet } from "./rule-table.ts"

export type RulePlace = { row: string; column: string }
export type RuleNotice = { row: string; text: string }
export type RuleVerdict = { outcome: string; row: string; title: string; detail: string }
export type RuleGrid = { grid: GridData; verdict: RuleVerdict; notices: RuleNotice[] }

const signs: Record<CellOperator, string> = {
  eq: "Is {value}", ne: "Is not {value}", gt: "Above {value}", ge: "At least {value}", lt: "Below {value}", le: "At most {value}", present: "Has a value", empty: "Is empty",
}
const reasons: Record<string, string> = {
  permission_denied: "This person does not have the duty this action needs.",
  independent_step: "This person created or last changed the record, so someone else must do this.",
  wrong_stage: "The record is not in the stage this action starts from.",
  edit_locked: "Only records in the starting stage can be edited.",
  missing_field: "A required field is empty.",
  route_condition: "The step has its own conditions, and this record does not meet them.",
}

export function ruleSheet(locale: string, sheet: RuleSheet, inputs: RuleInput[], proof: RuleProof, at: RulePlace, narrow: boolean): RuleGrid {
  const say = (text: string, values: Record<string, string | number> = {}) =>
    behaviorText(text, locale).replace(/\{(\w+)\}/g, (_, key: string) => "\u2068" + String(values[key] ?? "") + "\u2069")
  const comma = isArabic(locale) ? "، " : ", "
  const place = new Map(sheet.rows.map((row, i) => [row.key, i + 1]))
  const actionName = (id: string) => behaviorText(sheet.actions.find(item => item.id === id)?.label ?? id, locale)
  const written = (field: RuleField, part: RulePart) => {
    const value = field.kind === "bool" ? behaviorText(part.value === "true" ? "Yes" : "No", locale)
      : field.kind === "int" ? part.value.replace(/\B(?=(\d{3})+(?!\d))/g, ",") : part.value
    return say(signs[part.operator], { value })
  }
  const listed = (rows: string[]) => rows.map(key => place.get(key)).filter(Boolean).join(comma)
  const finding = (item: RuleFinding) => {
    const row = sheet.rows.find(entry => entry.key === item.key)!
    const blank = row.parts.map(part => part.operator === "empty" && sheet.fields.find(field => field.key === part.field && field.required)).find(Boolean)
    if (item.kind === "covered") return say("Never decides. Row {rows} refuses the same records first.", { rows: listed(item.by) })
    if (item.kind === "partial") return say("Overlaps row {rows}. The higher row decides.", { rows: listed(item.by) })
    return blank ? say("{name} is required, so an empty one is refused before this rule.", { name: blank.label }) : say("Never matches. Its conditions cannot all be true.")
  }
  const notices = [
    ...sheet.blocked.map(action => ({ row: "", text: say("Nothing can pass {action}. Together these rules refuse every record.", { action: actionName(action) }) })),
    ...sheet.findings.map(item => ({ row: item.key, text: say("Row {row}", { row: place.get(item.key)! }) + " · " + finding(item) })),
    ...(sheet.complete ? [] : [{ row: "", text: say("There are too many combinations to look for overlaps here. Test the records you care about.") }]),
  ]
  const answer = proof.outcome ? {
    outcome: proof.outcome, at: proof.at, reason: proof.stopped,
    row: sheet.rows.find(row => row.key === proof.stopped)?.key ?? "",
  } : trialRow(sheet, inputs)
  const wanted = inputs.find(item => item.key === "try.action")?.value ?? "create"
  const early = answer.outcome !== "allowed" && answer.at !== wanted ? say("Stopped earlier, at {action}.", { action: actionName(answer.at) }) + " " : ""
  const verdict: RuleVerdict = answer.outcome === "allowed" ? { outcome: "allowed", row: "@otherwise", title: say("Allowed"), detail: say("No row refuses this record.") }
    : answer.row ? { outcome: "refused", row: answer.row, title: say("Refused by row {row}", { row: place.get(answer.row)! }), detail: early + sheet.rows.find(row => row.key === answer.row)!.label }
    : { outcome: "refused", row: "", title: say("Refused before the rules"), detail: early + say(reasons[answer.reason] ?? "The engine refused this action.") }

  const used = sheet.fields.filter(field => sheet.rows.some(row => row.parts.some(part => part.field === field.key)))
  const choices: GridOption[] = sheet.actions.map(item => ({ value: item.id, label: behaviorText(item.label, locale) }))
  const people: GridOption[] = [["", "Anyone"], ["creator", "Who created it"], ["updater", "Who last changed it"], ["both", "Who created or changed it"]].map(([value, label]) => ({ value: value!, label: say(label!) }))
  const flagged = new Map(sheet.findings.map(item => [item.key, item.kind]))
  const personal = sheet.rows.some(row => row.person)
  const outcome: GridColumnInput = { id: "label", label: say("Refuse and say"), kind: "text", width: narrow ? 210 : 230, editor: "text" }
  const columns: GridColumnInput[] = [
    { id: "order", label: "#", kind: "text", width: 88, editor: "custom" },
    ...(narrow ? [outcome] : []),
    { id: "on", label: say("Action"), kind: "text", width: 140, editor: "choice", options: choices },
    ...used.map((field): GridColumnInput => ({ id: "field/" + field.key, label: field.label, kind: "text", width: 130, editor: "custom" })),
    ...(personal ? [{ id: "person", label: say("And the person is"), kind: "text" as const, width: 196, editor: "choice" as const, options: people }] : []),
    { id: "add", label: say("More"), kind: "text", width: 108, editor: "custom" },
    ...(narrow ? [] : [outcome]),
  ]
  const cell = (row: RuleRow, field: RuleField): GridValueInput => {
    const parts = row.parts.filter(part => part.field === field.key)
    const text = parts.map(part => written(field, part)).join(comma)
    if (field.kind === "bool" && parts.length < 2 && !row.either && parts.every(part => part.operator === "eq" || part.operator === "ne")) {
      const part = parts[0]
      const value = part ? (part.operator === "eq") === (part.value === "true") ? "true" : "false" : ""
      return { value: value || "any", text: value ? behaviorText(value === "true" ? "Yes" : "No", locale) : say("Any"), editor: "choice",
        options: [{ value: "any", label: say("Any") }, { value: "true", label: say("Yes") }, { value: "false", label: say("No") }] }
    }
    return { value: text || "any", text: text || say("Any"), ...(row.either && parts.some(part => part.need) ? { note: say("or") } : {}) }
  }
  const rows = sheet.rows.map((row): GridSourceRow => ({
    key: row.key, lit: verdict.row === row.key,
    values: {
      order: { value: String(place.get(row.key)), ...(flagged.has(row.key) ? { note: say(flagged.get(row.key) === "partial" ? "Overlaps" : "Not used") } : {}) }, on: row.on, person: { value: row.person || "", text: people.find(item => item.value === row.person)!.label },
      ...Object.fromEntries(used.map(field => ["field/" + field.key, cell(row, field)])),
      add: { value: "+", text: "+ " + say("Condition") }, label: row.label,
    },
  }))
  const fixed = (text: string): GridValueInput => ({ value: text, text, editor: "" })
  const foot: GridSourceRow = {
    key: "@otherwise", fixed: true, lit: verdict.row === "@otherwise",
    values: { order: fixed(say("Otherwise")), on: fixed(say("Anything else")), person: fixed(say("Anyone")), ...Object.fromEntries(used.map(field => ["field/" + field.key, fixed(say("Any"))])), add: fixed(" "), label: { ...fixed(say("Allow")), tone: "emerald" } },
  }
  return { grid: gridData({ columns, rows, foot: [foot] }, { limit: Math.max(1, rows.length), fit: "content", movable: true, ...at }), verdict, notices }
}
