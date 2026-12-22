import { behaviorText } from "./behavior-locale.ts"
import { gridData, type GridColumnInput, type GridData, type GridInputValue, type GridOption, type GridSourceRow, type GridValueInput } from "./grid.ts"
import { amountText, chosenCurrency, recordCurrency } from "./formula.ts"
import { ruleBench, trialRow, typedRecord, usedMeasures, type CellOperator, type RuleField, type PastRecord, type RuleFinding, type RuleInput, type RulePart, type RuleProof, type RuleRow, type RuleSheet } from "./rule-table.ts"

export type RulePlace = { row: string; column: string }
export type RuleNotice = { row: string; text: string; wrong: boolean }
export type RuleVerdict = { outcome: string; row: string; title: string; detail: string }
export type RulePastItem = { id: string; title: string; detail: string; values: string[] }
export type RulePast = { title: string; change: string; left: string[]; shown: RulePastItem[]; more: string; source: string }
export type RuleWords = { row: string; needs: string; state: string; story: string; money: string }
export type RuleGrid = { words: RuleWords[]; locked: string; grid: GridData; verdict: RuleVerdict; notices: RuleNotice[]; past: RulePast; own: RulePast }

const signs: Record<CellOperator, string> = {
  eq: "Is {value}", ne: "Is not {value}", gt: "Above {value}", ge: "At least {value}", lt: "Below {value}", le: "At most {value}", present: "Has a value", empty: "Is empty",
}
const dates: Partial<Record<CellOperator, string>> = { gt: "After {value}", ge: "On or after {value}", lt: "Before {value}", le: "On or before {value}" }
const dateAllows: Partial<Record<CellOperator, string>> = {
  gt: "{name} must be on or before {value}.", ge: "{name} must be before {value}.", lt: "{name} must be on or after {value}.", le: "{name} must be after {value}.",
}
const allows: Record<CellOperator, string> = {
  gt: "{name} must be at most {value}.", ge: "{name} must be below {value}.", lt: "{name} must be at least {value}.", le: "{name} must be above {value}.",
  eq: "{name} must not be {value}.", ne: "{name} must be {value}.", empty: "{name} must be filled in.", present: "{name} must be empty.",
}
const reasons: Record<string, string> = {
  permission_denied: "This person does not have the role this action needs.",
  independent_step: "This person created or last changed the record, so someone else must do this.",
  wrong_stage: "The record is not in the stage this action starts from.",
  edit_locked: "Only records in the starting stage can be edited.",
  missing_field: "A required field is empty.",
  route_condition: "The step has its own conditions, and this record does not meet them.",
}

export function ruleSheet(locale: string, sheet: RuleSheet, inputs: RuleInput[], proof: RuleProof, at: RulePlace, narrow: boolean): RuleGrid {
  const say = (text: string, values: Record<string, string | number> = {}) =>
    behaviorText(text, locale).replace(/\{(\w+)\}/g, (_, key: string) => "\u2068" + String(values[key] ?? "") + "\u2069")
  const amount = (value: number) => String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  const place = new Map(sheet.rows.map((row, i) => [row.key, i + 1]))
  const actionName = (id: string) => behaviorText(sheet.actions.find(item => item.id === id)?.label ?? id, locale)
  const bench = ruleBench(sheet.measures), measured = (key: string) => bench.measure(key)
  const shownValue = (field: RuleField, value: string) => field.kind === "bool" ? behaviorText(value === "true" ? "Yes" : "No", locale) : field.kind === "person" ? sheet.members.find(member => member.id === value)?.label ?? value : amountText(field, value)
  const against = (field: RuleField, part: RulePart) => part.other ? measured(part.value).label : shownValue(field, part.value)
  const written = (field: RuleField, part: RulePart) => say((field.kind === "date" && dates[part.operator]) || signs[part.operator], { value: against(field, part) })
  const spoken = (parts: RulePart[], either: boolean) => parts.map(part => measured(part.field).label + " · " + written(measured(part.field), part)).join(either ? " " + say("or") + " " : ", ")
  const listed = (rows: string[]) => rows.map(key => place.get(key)).filter(Boolean).join(", ")
  const finding = (item: RuleFinding) => {
    const row = sheet.rows.find(entry => entry.key === item.key)!
    const blank = row.parts.map(part => part.operator === "empty" && sheet.fields.find(field => field.key === part.field && field.required)).find(Boolean)
    if (item.kind === "covered") return say("Never decides. Row {rows} refuses the same records first.", { rows: listed(item.by) })
    if (item.kind === "partial") return say("Overlaps row {rows}. The higher row decides.", { rows: listed(item.by) })
    return blank ? say("{name} is required, so an empty one is refused before this rule.", { name: blank.label }) : say("Never matches. Its conditions cannot all be true.")
  }
  const notices: RuleNotice[] = [
    ...sheet.blocked.map(action => ({ row: "", wrong: true, text: say("Nothing can pass {action}. Together these rules refuse every record.", { action: actionName(action) }) })),
    ...[...sheet.findings].sort((left, right) => Number(left.kind === "partial") - Number(right.kind === "partial")).map(item => ({ row: item.key, wrong: item.kind !== "partial", text: say("Row {row}", { row: place.get(item.key)! }) + " · " + finding(item) })),
    ...sheet.gaps.map(gap => ({ row: gap.above, wrong: false, text: say("Between rows {above} and {below}, {field} {range} is in neither.", {
      above: place.get(gap.above)!, below: place.get(gap.below)!, field: measured(gap.field).label,
      range: gap.from === gap.to ? amountText(measured(gap.field), gap.from) : say("{from} to {to}", { from: amountText(measured(gap.field), gap.from), to: amountText(measured(gap.field), gap.to) }),
    }) + (gap.action === "create" ? "" : " · " + actionName(gap.action)) })),
    ...(sheet.complete ? [] : [{ row: "", wrong: false, text: say("There are too many combinations to look for overlaps here. Test the records you care about.") }]),
  ]
  const answer = proof.outcome ? {
    outcome: proof.outcome, at: proof.at, reason: proof.stopped,
    row: sheet.rows.find(row => row.key === proof.stopped)?.key ?? "",
  } : trialRow(sheet, inputs)
  const wanted = inputs.find(item => item.key === "try.action")?.value ?? "create"
  const early = answer.outcome !== "allowed" && answer.at !== wanted ? say("Stopped earlier, at {action}.", { action: actionName(answer.at) }) + " " : ""
  const entered = typedRecord(sheet.fields, Object.fromEntries(inputs.filter(item => item.key.startsWith("try.value.")).map(item => [item.key.slice(10), item.value])))
  const worked = (row: RuleRow) => usedMeasures([row]).map(measured).filter(field => field.formula).map(field => " " + say("{name} is {value}.", { name: field.label, value: amountText(field, String(bench.read(entered, field.key) ?? "")) })).join("")
  const verdict: RuleVerdict = answer.outcome === "allowed" ? { outcome: "allowed", row: "@otherwise", title: say("Allowed"), detail: say("No row refuses this record.") }
    : answer.row ? { outcome: "refused", row: answer.row, title: say("Refused by row {row}", { row: place.get(answer.row)! }), detail: early + sheet.rows.find(row => row.key === answer.row)!.label.replace(/[^.!?؟]$/, "$&.") + worked(sheet.rows.find(row => row.key === answer.row)!) }
    : { outcome: "refused", row: "", title: say("Refused before the rules"), detail: early + say(reasons[answer.reason] ?? "The engine refused this action.") }

  const { past, looking } = proof, tried = past.stamp !== ""
  const factOf = (item: PastRecord) => {
    const facts = item.facts.map(fact => {
      const field = measured(fact.field), value = fact.value ? shownValue(field, fact.value) : behaviorText("Empty", locale)
      return field.label + " \u2068" + value + "\u2069"
    })
    const mark = item.change === "added" ? [say("Newly refused")] : item.change === "freed" ? [say("No longer refused")] : []
    return [...mark, ...facts, item.person ? actionName(item.action) + " · " + item.person : actionName(item.action)].join(" · ")
  }
  const told = (refused: number, checked: number) => refused ? say("Would refuse {count} of {total} records", { count: amount(refused), total: amount(checked) })
    : checked ? say("Would refuse none of {total} records", { total: amount(checked) }) : say("No past record can be checked against this")
  const listing = (records: PastRecord[], count: number, checked: number, refused: number, left: string[]): RulePast => ({
    title: tried ? told(refused, checked) : "", left,
    shown: records.map(item => ({ id: item.id, title: item.title === item.id ? item.id : item.id + " · " + item.title, detail: factOf(item), values: item.values })),
    more: count > records.length ? say("Showing the first {count} of {total}.", { count: records.length, total: amount(count) }) : "",
    change: !tried || !past.compared ? "" : past.added || past.freed ? say("Compared with the published rules: {added} newly refused, {freed} no longer refused.", { added: amount(past.added), freed: amount(past.freed) }) : say("The published rules give the same result for every one of them."),
    source: !tried ? "" : past.place === "test" ? say("Records in the open test that {name} can read. Other records are not checked or counted.", { name: past.person }) : say("Published records you can read, with the values they have now. Records you cannot read are not checked or counted."),
  })
  const only = (entries: [number, string][]) => entries.filter(([count]) => count > 0).map(([count, text]) => say(text, { count: amount(count) }))
  const mine = past.rows.find(item => item.key === at.row), chosen = sheet.rows.find(row => row.key === at.row)
  const everyone = only([
    [past.missing, "{count} could not be checked: you cannot see a value these rules need, or it was never filled in."],
    [past.broken, "{count} could not be checked: the saved record is not valid, such as one with no reference."],
    [past.silent, "{count} could not be checked: the engine gave no answer."],
    [past.skipped, "{count} older ones left out: one run checks the newest records."],
  ])
  const summary = listing(past.records.filter(item => item.first), past.refused + past.freed, past.checked, past.refused, everyone)
  const own = listing(past.records.filter(item => item.row === at.row), mine?.refused ?? 0, mine?.checked ?? 0, mine?.refused ?? 0, mine && chosen ? only([
    [mine.waiting, "{count} left out: nobody has done this step on them yet, so there is no person to compare."],
    [mine.elsewhere, "{count} left out: they stop before this rule is reached."],
  ]) : [])

  const columned = new Set(sheet.rows.flatMap(row => row.parts.map(part => part.field))), used = sheet.measures.filter(field => columned.has(field.key))
  const choices: GridOption[] = sheet.actions.map(item => ({ value: item.id, label: behaviorText(item.label, locale) }))
  const people: GridOption[] = [["", "Anyone"], ["creator", "Who created it"], ["updater", "Who last changed it"], ["both", "Who created or changed it"]].map(([value, label]) => ({ value: value!, label: say(label!) }))
  for (const { key, label, kind } of sheet.fields) if (kind === "person") people.push({ value: "not:" + key, label: say("The person in {field}", { field: label }) }, { value: "only:" + key, label: say("Not the person in {field}", { field: label }) })
  const origins = new Map(sheet.origins.map(item => [item.row, item]))
  const words = sheet.rows.map((row): RuleWords => {
    const origin = origins.get(row.key), [only] = row.parts, sole = row.parts.length === 1 && !row.person && only
    const who = origin && { name: origin.person, date: origin.at }
    const source = origin?.source.length ? spoken(origin.source, row.either) : "", before = origin?.before.length ? spoken(origin.before, row.either) : ""
    return {
      row: row.key, state: origin?.state ?? "", needs: sole ? say((measured(only.field).kind === "date" && dateAllows[only.operator]) || allows[only.operator], { name: measured(only.field).label, value: against(measured(only.field), only) }) : "",
      story: !origin || origin.state === "source" ? "" : origin.state === "clash" ? source ? say("The source changed this rule too. It now says: {rule}. Publishing waits until you choose.", { rule: source }) : say("The source no longer has this rule. Publishing waits until you choose.")
        : say(origin.state === "added" ? "Added by {name} on {date}." : "Changed by {name} on {date}.", who!) + (source ? " " + say("The source says: {rule}.", { rule: source }) : "") + (before && before !== source ? " " + say("Before this change: {rule}.", { rule: before }) : ""),
      money: row.parts.some(part => !part.other && measured(part.field).currency === recordCurrency) ? say("Each record keeps its own currency, so this amount is in whichever currency the record uses. Add a rule that refuses other currencies to fix it to one.")
        : row.parts.some(part => part.other && [part.field, part.value].some(key => measured(key).currency === chosenCurrency)) ? say("Two amounts are compared only when they are in the same currency. Records where the currencies differ are not limited by this row.")
        : row.parts.some(part => measured(part.field).currency === chosenCurrency) ? say("A limit in one currency checks only records in that currency. Records in any other currency are not limited by this row.") : "",
    }
  })
  const flagged = new Map(sheet.findings.map(item => [item.key, item.kind]))
  const personal = sheet.rows.some(row => row.person)
  const outcome: GridColumnInput = { id: "label", label: say("Refuse and say"), kind: "text", width: narrow ? 210 : 158, editor: "text" }
  const columns: GridColumnInput[] = [
    { id: "order", label: "#", kind: "text", width: 92, editor: "custom" },
    ...((tried || looking) && !narrow ? [{ id: "past", label: say("Would refuse"), kind: "text" as const, width: 104, editor: "custom" as const }] : []),
    ...(narrow ? [outcome] : []),
    { id: "on", label: say("Action"), kind: "text", width: choices.some(choice => choice.label.length > 12) ? 140 : 108, editor: "choice", options: choices },
    ...used.map((field): GridColumnInput => ({ id: "field/" + field.key, label: field.label, kind: "text", width: field.formula || field.kind === "money" ? 152 : 112, editor: "custom" })),
    ...(personal ? [{ id: "person", label: say("And the person is"), kind: "text" as const, width: 196, editor: "choice" as const, options: people }] : []),
    { id: "add", label: say("More"), kind: "text", width: 92, editor: "custom" },
    ...(narrow ? [] : [outcome]),
  ]
  const cell = (row: RuleRow, field: RuleField): GridValueInput => {
    const parts = row.parts.filter(part => part.field === field.key)
    const text = parts.map(part => written(field, part)).join(", ")
    if (field.kind === "bool" && parts.length < 2 && !row.either && parts.every(part => part.operator === "eq" || part.operator === "ne")) {
      const part = parts[0]
      const value = part ? (part.operator === "eq") === (part.value === "true") ? "true" : "false" : ""
      return { value: value || "any", text: value ? behaviorText(value === "true" ? "Yes" : "No", locale) : say("Any"), editor: "choice",
        options: [{ value: "any", label: say("Any") }, { value: "true", label: say("Yes") }, { value: "false", label: say("No") }] }
    }
    return { value: text || "any", text: text || say("Any"), ...(row.either && parts.some(part => part.need) ? { note: say("or") } : {}) }
  }
  const quiet = (value: GridInputValue): GridValueInput => ({ ...(typeof value === "object" && value ? value : { value }), mark: "off" })
  const seen = (row: RuleRow): GridValueInput => {
    const count = past.rows.find(item => item.key === row.key)
    const text = looking ? say("Checking…") : !count ? "–" : count.checked ? say("{count} of {total}", { count: amount(count.refused), total: amount(count.checked) }) : say("Not checked")
    return { value: text, text, ...(count?.refused && !looking ? { tone: "rose" } : {}) }
  }
  const line = (row: RuleRow): GridSourceRow => ({
    key: row.key, lit: verdict.row === row.key,
    values: {
      order: { value: String(place.get(row.key)), ...(origins.get(row.key)?.state === "clash" ? { note: say("Choose") } : flagged.has(row.key) ? { note: say(flagged.get(row.key) === "partial" ? "Overlaps" : "Not used") } : origins.has(row.key) && origins.get(row.key)!.state !== "source" ? { note: say(origins.get(row.key)!.state === "added" ? "Added" : "Changed") } : {}) }, on: row.on, person: { value: row.person || "", text: people.find(item => item.value === row.person)!.label },
      ...Object.fromEntries(used.map(field => ["field/" + field.key, cell(row, field)])),
      add: { value: "+", text: "+ " + say("Condition") }, label: row.label, past: seen(row),
    },
  })
  const rows = sheet.rows.map((row): GridSourceRow => {
    const { values, ...rest } = line(row)
    return { ...rest, values: row.off ? Object.fromEntries(Object.entries(values).map(([key, value]) => [key, quiet(value)])) : values }
  })
  const fixed = (text: string): GridValueInput => ({ value: text, text, editor: "" })
  const foot: GridSourceRow = {
    key: "@otherwise", fixed: true, lit: verdict.row === "@otherwise",
    values: { order: fixed(say("Otherwise")), on: fixed(say("Anything else")), person: fixed(say("Anyone")), ...Object.fromEntries(used.map(field => ["field/" + field.key, fixed(say("Any"))])), past: fixed(" "), add: fixed(" "), label: { ...fixed(say("Allow")), tone: "emerald" } },
  }
  return { grid: gridData({ columns: columns.filter(column => !(sheet.source && column.id === "person")), rows, foot: [foot] }, { limit: Math.max(1, rows.length), fit: "content", movable: !sheet.source, ...at }), words, locked: sheet.locked.length ? say("Also checked, but not editable here: {rules}.", { rules: sheet.locked.map(item => item.label).join(", ") }) : "", verdict, notices, past: summary, own }
}
