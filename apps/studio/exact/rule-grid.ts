import { isArabic, isolate } from "./area-text.ts"
import { behaviorText } from "./behavior-locale.ts"
import { gridData, type GridColumnInput, type GridData, type GridInputValue, type GridOption, type GridSourceRow, type GridValueInput } from "./grid.ts"
import { amountText, recordCurrency } from "./formula.ts"
import { localDate, localInstant } from "./record-model.ts"
import { messageDrift } from "./rule-message.ts"
import { ordered, ruleBench, trialRow, typedRecord, usedMeasures, type CellOperator, type RuleField, type PastRecord, type PastReport, type RuleFinding, type RuleInput, type RulePart, type RuleProof, type RuleRow, type RuleSheet } from "./rule-table.ts"

export type RulePlace = { row: string; column: string }
export type RuleNotice = { row: string; text: string; wrong: boolean }
export type RuleVerdict = { outcome: string; row: string; title: string; detail: string }
export type RulePastItem = { id: string; title: string; detail: string; values: string[] }
export type RulePast = { title: string; change: string; left: string[]; shown: RulePastItem[]; more: string; source: string }
export type RuleWords = { row: string; needs: string; state: string; story: string; money: string }
export type RuleGrid = { words: RuleWords[]; locked: string[]; unruled: string; grid: GridData; verdict: RuleVerdict; notices: RuleNotice[]; past: RulePast; own: RulePast }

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

export function ruleWords(locale: string, measures: readonly RuleField[]) {
  const say = (text: string, values: Record<string, string | number> = {}) =>
    behaviorText(text, locale).replace(/\{(\w+)\}/g, (_, key: string) => isolate(String(values[key] ?? "")))
  const comma = isArabic(locale) ? "، " : ", "
  const amount = (value: number) => String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  const bench = ruleBench(measures), measured = (key: string) => bench.measure(key)
  const shownValue = (field: RuleField, value: string) => field.kind === "bool" ? behaviorText(value === "true" ? "Yes" : "No", locale) : valueName(field, value) ?? (field.kind === "date" ? localDate(value, locale) : amountText(field, value))
  const valueName = (field: RuleField, id: string) => {
    const value = field.values?.find(item => item.id === id)
    return value && (locale.startsWith("ar") && value.arabic || value.label)
  }
  const against = (field: RuleField, part: RulePart) => part.other ? measured(part.value).label : shownValue(field, part.value)
  const written = (field: RuleField, part: RulePart) => !part.other && !part.value && (part.operator === "eq" || part.operator === "ne") ? say(signs[part.operator === "eq" ? "empty" : "present"]) : say((field.kind === "date" && dates[part.operator]) || signs[part.operator], { value: against(field, part) })
  const spoken = (parts: RulePart[], either: boolean) => parts.map(part => measured(part.field).label + " · " + written(measured(part.field), part)).join(either ? " " + say("or") + " " : comma)
  const allowed = (part: RulePart) => say((measured(part.field).kind === "date" && dateAllows[part.operator]) || allows[part.operator], { name: measured(part.field).label, value: against(measured(part.field), part) })
  const stated = (parts: RulePart[], either: boolean) => parts.length === 1 ? allowed(parts[0]!).replace(/\.$/, "") : spoken(parts, either)
  const firstly = (parts: RulePart[], either: boolean, field: string) => {
    const text = parts.length === 1 && parts[0]!.field === field ? written(measured(field), parts[0]!) : spoken(parts, either)
    return parts.length === 1 && parts[0]!.field === field ? text[0]!.toLowerCase() + text.slice(1) : text
  }
  const only = (entries: [number, string][]) => entries.filter(([count]) => count > 0).map(([count, text]) => say(text, { count: amount(count) }))
  const missed = (past: PastReport) => only([
    [past.missing, "{count} could not be checked: you cannot see a value these rules need, or it was never filled in."],
    [past.broken, "{count} could not be checked: the saved record is not valid, such as one with no reference."],
    [past.silent, "{count} could not be checked: the engine gave no answer."],
    [past.skipped, "{count} older ones left out: one run checks the newest records."],
  ])
  return { say, amount, bench, measured, shownValue, against, written, spoken, allowed, stated, firstly, only, missed, comma }
}

export function ruleSheet(locale: string, sheet: RuleSheet, inputs: RuleInput[], proof: RuleProof, at: RulePlace, narrow: boolean): RuleGrid {
  const { say, amount, bench, measured, shownValue, written, allowed, stated, firstly, only, missed, comma } = ruleWords(locale, sheet.measures)
  const place = new Map(sheet.rows.map((row, i) => [row.key, i + 1]))
  const actionName = (id: string) => behaviorText(sheet.actions.find(item => item.id === id)?.label ?? id, locale)
  const listed = (rows: string[]) => rows.map(key => place.get(key)).filter(Boolean).join(comma)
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
    ...sheet.messages.flatMap(({ row: key, english, arabic }) => {
      const row = sheet.rows.find(item => item.key === key)
      return !row || row.off ? [] : [...new Set(messageDrift({ ...row, label: english, arabic }, sheet.measures).map(({ says, limit, field }) => say("The message says {value}, but the limit is {limit}.", { value: says, limit: shownValue(measured(field), limit) })))].map(text => ({ row: key, wrong: true, text: say("Row {row}", { row: place.get(key)! }) + " · " + text }))
    }),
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
      return field.label + " " + isolate(value)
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
    change: !tried || !past.compared ? "" : past.added || past.freed ? say("Compared with the published rules: {added} newly refused, {freed} no longer refused.", { added: amount(past.added), freed: amount(past.freed) }) : checked ? say("The published rules give the same result for every one of them.") : "",
    source: !tried ? "" : past.place === "test" ? say("Records in the open test that {name} can read. Other records are not checked or counted.", { name: past.person }) : say("Published records you can read, with the values they have now. Records you cannot read are not checked or counted."),
  })
  const mine = past.rows.find(item => item.key === at.row), chosen = sheet.rows.find(row => row.key === at.row)
  const everyone = missed(past)
  const summary = listing(past.records.filter(item => item.first), past.refused + past.freed, past.checked, past.refused, everyone)
  const own = listing(past.records.filter(item => item.row === at.row), mine?.refused ?? 0, mine?.checked ?? 0, mine?.refused ?? 0, mine && chosen ? only([
    [mine.waiting, "{count} left out: nobody has done this step on them yet, so there is no person to compare."],
    [mine.elsewhere, "{count} left out: they stop before this rule is reached."],
  ]) : [])

  const columned = new Set(sheet.rows.flatMap(row => row.parts.map(part => part.field))), limited = new Set(sheet.rows.flatMap(row => row.parts.filter(part => ordered.includes(part.operator)).map(part => part.field)))
  const rank = (field: RuleField) => (limited.has(field.key) ? 0 : 2) + (field.formula ? 0 : 1)
  const used = sheet.measures.filter(field => columned.has(field.key)).sort((left, right) => rank(left) - rank(right))
  const choices: GridOption[] = sheet.actions.map(item => ({ value: item.id, label: behaviorText(item.label, locale) }))
  const people: GridOption[] = [["", "Anyone"], ["creator", "Who created it"], ["updater", "Who last changed it"], ["both", "Who created or changed it"]].map(([value, label]) => ({ value: value!, label: say(label!) }))
  const origins = new Map(sheet.origins.map(item => [item.row, item]))
  const words = sheet.rows.map((row): RuleWords => {
    const origin = origins.get(row.key), [only] = row.parts, sole = row.parts.length === 1 && !row.person && only
    const who = origin && { name: origin.person, date: localInstant(origin.at, locale) }
    const source = origin?.source.length ? stated(origin.source, row.either) : "", field = row.parts[0]?.field ?? ""
    const now = row.parts.length ? firstly(row.parts, row.either, field) : "", first = origin?.source.length ? firstly(origin.source, row.either, field) : "", before = origin?.before.length ? firstly(origin.before, row.either, field) : ""
    return {
      row: row.key, state: origin?.state ?? "", needs: sole ? allowed(only) : "",
      story: !origin || origin.state === "source" ? "" : origin.state === "clash" ? source ? say("The source changed this rule too. It now says: {rule}. Publishing waits until you choose.", { rule: source }) : say("The source no longer has this rule. Publishing waits until you choose.")
        : say(origin.state === "added" ? "Added by {name} on {date}." : "Changed by {name} on {date}.", who!) + (first && first !== now ? " " + say("Originally: {rule}.", { rule: first }) : "") + (before && before !== first && before !== now ? " " + say("Before this change: {rule}.", { rule: before }) : ""),
      money: row.parts.some(part => !part.other && measured(part.field).currency === recordCurrency) ? say("Each record keeps its own currency, so this amount is in whichever currency the record uses. Add a rule that refuses other currencies to fix it to one.") : "",
    }
  })
  const flagged = new Map(sheet.findings.map(item => [item.key, item.kind]))
  const personal = sheet.rows.some(row => row.person)
  const acting: GridColumnInput = { id: "on", label: say("Action"), kind: "text", width: choices.some(choice => choice.label.length > 24) ? 176 : choices.some(choice => choice.label.length > 12) ? 140 : 108, editor: "choice", options: choices }
  const columns: GridColumnInput[] = [
    { id: "order", label: say("Rule and result"), kind: "text", width: narrow ? 164 : 188, editor: "custom" },
    ...((tried || looking) && !narrow ? [{ id: "past", label: say("Would refuse"), kind: "text" as const, width: 104, editor: "custom" as const }] : []),
    ...used.map((field): GridColumnInput => ({ id: "field/" + field.key, label: field.label, kind: "text", width: Math.min(228, Math.max(field.formula ? 144 : field.kind === "money" ? 132 : 108, 36 + 7 * field.label.length)), editor: "custom" })),
    ...(personal ? [{ id: "person", label: say("And the person is"), kind: "text" as const, width: 196, editor: "choice" as const, options: people }] : []),
    acting,
    { id: "add", label: say("More"), kind: "text", width: 92, editor: "custom" },
  ]
  const cell = (row: RuleRow, field: RuleField): GridValueInput => {
    const parts = row.parts.filter(part => part.field === field.key)
    const text = parts.map(part => written(field, part)).join(comma)
    if (field.kind === "bool" && parts.length < 2 && !row.either && parts.every(part => part.operator === "eq" || part.operator === "ne")) {
      const part = parts[0]
      const value = part ? (part.operator === "eq") === (part.value === "true") ? "true" : "false" : ""
      return { value: value || "any", ...(value ? {} : { mark: "quiet" as const }), text: value ? behaviorText(value === "true" ? "Yes" : "No", locale) : say("Any"), editor: "choice",
        options: [{ value: "any", label: say("Any") }, { value: "true", label: say("Yes") }, { value: "false", label: say("No") }] }
    }
    return { value: text || "any", text: text.replaceAll("_", "_\u200b") || say("Any"), ...(text ? {} : { mark: "quiet" as const }), ...(row.either && parts.some(part => part.need) ? { note: say("or") } : {}) }
  }
  const quiet = (value: GridInputValue): GridValueInput => ({ ...(typeof value === "object" && value ? value : { value }), mark: "off" })
  const seen = (row: RuleRow): GridValueInput => {
    const count = past.rows.find(item => item.key === row.key)
    const text = looking ? say("Checking…") : !count ? "–" : count.checked ? say("{count} of {total}", { count: amount(count.refused), total: amount(count.checked) }) : say("Not checked")
    return { value: text, text, ...(count?.refused && !looking ? { tone: "rose" } : {}) }
  }
  const state = (row: RuleRow) => {
    const from = origins.get(row.key)?.state ?? "source"
    return from === "clash" ? say("Choose") : flagged.has(row.key) ? say(flagged.get(row.key) === "partial" ? "Overlaps" : "Not used") : from === "source" ? "" : say(from === "added" ? "Added" : "Changed")
  }
  const line = (row: RuleRow): GridSourceRow => ({
    key: row.key, lit: verdict.row === row.key,
    values: {
      order: { value: String(place.get(row.key)), text: place.get(row.key) + ". \u2068" + row.label + "\u2069", note: [say(row.off ? "Turned off" : "Refuses"), state(row)].filter(Boolean).join(" · ") }, on: row.on, person: { value: row.person || "", text: people.find(item => item.value === row.person)!.label },
      ...Object.fromEntries(used.map(field => ["field/" + field.key, cell(row, field)])),
      add: { value: "+", text: "+ " + say("Condition") }, past: seen(row),
    },
  })
  const rows = sheet.rows.map((row): GridSourceRow => {
    const { values, ...rest } = line(row)
    return { ...rest, values: row.off ? Object.fromEntries(Object.entries(values).map(([key, value]) => [key, quiet(value)])) : values }
  })
  const fixed = (text: string): GridValueInput => ({ value: text, text, editor: "" })
  const foot: GridSourceRow = {
    key: "@otherwise", fixed: true, lit: verdict.row === "@otherwise",
    values: { order: { ...fixed(say("Otherwise")), note: say("Allows") }, on: fixed(say("Anything else")), person: fixed(say("Anyone")), ...Object.fromEntries(used.map(field => ["field/" + field.key, { ...fixed(say("Any")), mark: "quiet" as const }])), past: fixed(" "), add: fixed(" ") },
  }
  return { grid: gridData({ columns: columns.filter(column => !(sheet.source && column.id === "person")), rows, foot: [foot] }, { limit: Math.max(1, rows.length), fit: "content", movable: !sheet.source, ...at }), words, locked: [...new Set(sheet.locked.map(item => isolate(item.label.replace(/[^.!?؟]$/, "$&.")) + " " + isolate(item.actions.map(action => behaviorText(action, locale)).join(comma))))], unruled: sheet.unruled.length ? say("No rule can be added yet for {actions}.", { actions: isolate(sheet.unruled.map(action => behaviorText(action, locale)).join(comma)) }) : "", verdict, notices, past: summary, own }
}
