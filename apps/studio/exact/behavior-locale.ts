import type { StudioPanel, Outcome } from "./studio-view.ts"
import { claimLabels, claimWording } from "./access-relation.ts"

import { messages } from "../scripts/exact-strings.ts"

const behaviorMessages: Record<string, string> = messages
export function behaviorText(value: string, locale: string) {
  return locale.startsWith("ar") && Object.hasOwn(behaviorMessages, value) ? behaviorMessages[value]! : value
}

const translate = (value: string) => behaviorText(value, "ar")
const parts = (value: string) =>
  value
    .split(" · ")
    .map((part) => (part.endsWith(" has a value") ? part.slice(0, -11) + translate("has a value") : translate(part)))
    .join(" · ")

export function expressionNotice(message: string, locale: string) {
  if (!locale.startsWith("ar")) return message
  for (const key of [
    "Unknown name ",
    "Fold step must return ",
    "Fallback must match ",
    "Unsupported operation ",
    "Cannot compare ",
  ]) {
    if (message.startsWith(key)) {
      const suffix = message.slice(key.length)
      return (
        translate(key) +
        (key === "Cannot compare "
          ? suffix.split(" and ").map(translate).join(" مع ")
          : key === "Unknown name " || key === "Unsupported operation "
            ? suffix
            : translate(suffix))
      )
    }
  }
  return translate(message)
}

export function formatNotice(message: string, values: string[]) {
  const [first, second, third] = values
  const args: Record<string, string | undefined> = { first, second, third }
  return message.replace(/\{(first|second|third)\}/g, (_, name) => args[name] ?? "")
}

const patterns = Object.keys(messages)
  .filter((key) => key.includes("{first}"))
  .map((key) => {
    const parts = key.split(/\{(?:first|second|third)\}/).map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
    return { key, match: new RegExp("^" + parts.join("(.+?)") + "$") }
  })
const claimPatterns = patterns.filter(({ key }) => key.endsWith(" " + claimWording + "."))
function claimLine(value: string) {
  for (const { key, match } of claimPatterns) {
    const args = match.exec(value)
    if (args) return formatNotice(translate(key), args.slice(1))
  }
  return value
}
const claimName = (value: string) => {
  const label = Object.values(claimLabels).find((label) => value === label || value.startsWith(label + " · "))
  return label ? translate(label) + value.slice(label.length) : value
}
function localizeClaims(view: StudioPanel): StudioPanel {
  const description = claimLine(view.description)
  return {
    ...view,
    heading: description === view.description ? view.heading : claimName(view.heading),
    description,
    notes: view.notes.map(claimLine),
    rows: view.rows.map((row) => {
      const detail = claimLine(row.detail)
      return detail === row.detail ? row : { ...row, label: claimName(row.label), detail }
    }),
  }
}
const prefixed = (value: string, keys: string[]) => {
  const key = keys.find((key) => value.startsWith(key + " "))
  return key ? translate(key) + value.slice(key.length) : translate(value)
}
function note(value: string) {
  for (const { key, match } of patterns) {
    const args = match.exec(value)
    if (args) return formatNotice(translate(key), args.slice(1))
  }
  if (value.startsWith("Company object · "))
    return value
      .replace(/^Company object/, translate("Company object"))
      .replace(" · Changes apply to ", " · " + translate("Changes apply to") + " ")
      .replace(/No apps yet$/, translate("No apps yet"))
  return prefixed(value, ["Action key", "Next", "Rule", "Arrives via", "Expected result"])
}
function graphText(graph: StudioPanel["graphs"][number]) {
  const lifecycle = graph.title === "Lifecycle"
  const workflow = graph.title === "Workflow"
  const title = graph.title.endsWith(" workflow")
    ? translate("Workflow") + " · " + graph.title.slice(0, -9)
    : translate(graph.title)
  return {
    ...graph,
    title,
    caption: lifecycle ? graph.caption : translate(graph.caption),
    facts: lifecycle
      ? graph.facts
      : graph.facts.map((f) => ({ ...f, label: translate(f.label), value: translate(f.value) })),
    nodes: graph.nodes.map((n) => {
      if (n.kind === "state") return { ...n, detail: translate(n.detail) }
      if (n.kind === "add" || n.id.startsWith("connect/"))
        return { ...n, title: translate(n.title), detail: translate(n.detail), context: translate(n.context) }
      if (lifecycle) return n
      return {
        ...n,
        detail: workflow ? n.detail : parts(n.detail),
        context: workflow ? parts(n.context) : prefixed(n.context, ["Needs", "Creates"]),
      }
    }),
    edges: workflow ? graph.edges.map((e) => ({ ...e, label: parts(e.label) })) : graph.edges,
  }
}
function numberLabel(value: string) {
  return value.replace(
    /^(\d+) (?:steps?|cases?)$/,
    (_, n) => n + " " + translate(value.includes("case") ? "Case" : "Step"),
  )
}
function optionLabel(section: string, key: string, id: string, value: string) {
  if (section === "workflow") {
    if (["independent", "task", "role", "after", "history"].includes(key) || key.endsWith("_operator") || !id)
      return translate(value)
  } else if (section === "scenarios") {
    if ((key === "target" && !id) || key === "expect") return translate(value)
  } else if (section === "declarations") {
    if (key === "type") return parts(value)
    if (["mode", "operation", "replay"].includes(key) || (key === "status" && id === value) || id === "@id")
      return translate(value)
  }
  return value
}
function fieldLabel(key: string, label: string) {
  if (key.startsWith("in_") && key !== "in_reference" && key !== "in_previous") return label
  if (key.startsWith("id_")) return label.replace(/ · ID$/, " · " + translate("ID"))
  if (key.startsWith("expect_")) return prefixed(label, ["Expected"])
  if (key.startsWith("when"))
    return label.replace(
      /^Only when (\d+)(?: (operator|value))?$/,
      (_, n, suffix) => translate("Only when") + " " + n + (suffix ? " · " + translate(suffix) : ""),
    )
  return translate(label)
}
function scenarioRow(r: StudioPanel["rows"][number]) {
  if (r.id === "saved" || r.id === "@") return { ...r, label: translate(r.label), detail: numberLabel(r.detail) }
  if (r.id.startsWith("+"))
    return {
      ...r,
      label: "+ " + (["+create", "+edit"].includes(r.id) ? translate(r.label.slice(2)) : r.label.slice(2)),
    }
  if (r.id.startsWith("case/")) return { ...r, detail: prefixed(r.detail, ["Refused"]) }
  return {
    ...r,
    tag: translate(r.tag),
    label: r.label.replace(/^(\d+\. )(Create|Edit)$/, (_, n, verb) => n + translate(verb)),
  }
}
function declarationRow(r: StudioPanel["rows"][number]) {
  if (r.tag === "section") return r
  if (r.tag === "Binding") return { ...r, detail: prefixed(r.detail, ["pin", "produce", "consume"]) }
  if (r.tag === "Input") return { ...r, detail: translate(r.detail) }
  if (r.tag === "Connector command")
    return { ...r, detail: r.detail.replace(/( · )(create|update|submit|cancel)$/, (_, sep, v) => sep + translate(v)) }
  if (r.id.includes("/scenario/"))
    return {
      ...r,
      label: r.id.includes("/+/")
        ? prefixed(r.label, ["Read", "Reveal", "Run"])
        : r.tag === "Scenario"
          ? translate(r.label)
          : r.label,
      detail: r.tag === "Scenario" ? r.detail : translate(r.detail),
      tag: translate(r.tag),
    }
  return r
}
const counted: Record<string, string> = { role: "Roles", roles: "Roles", duties: "Duties", people: "People", ability: "Abilities", abilities: "Abilities" }
const amount = (value: string) => {
  const [, number, noun = ""] = /^(\d+) ([a-z]+)$/.exec(value) ?? []
  return noun && counted[noun] ? translate(counted[noun]) + ": " + number : translate(value)
}
function localizeAccess(view: StudioPanel): StudioPanel {
  return {
    ...view,
    matrices: view.matrices.map((matrix) => ({
      ...matrix,
      title: translate(matrix.title),
      count: amount(matrix.count),
      actions: matrix.actions.map((action) => ({ ...action, label: /^(read|reveal|share|declassify):/.test(action.id) ? prefixed(action.label, ["Read", "See", "Share"]) : action.label })),
      rows: matrix.rows.map((row) => ({
        ...row,
        tag: amount(row.tag),
        cells: row.cells.map((cell) => ({ ...cell, label: translate(cell.label) })),
      })),
    })),
  }
}
export function localizeBehavior(view: StudioPanel, locale: string): StudioPanel {
  const { section, item } = view
  if (locale.startsWith("ar") && section === "separation") return localizeClaims(view)
  if (locale.startsWith("ar") && ["security", "people", "roles"].includes(section)) return localizeAccess(view)
  if (!locale.startsWith("ar") || !["workflow", "declarations", "scenarios"].includes(section)) return view
  const flow = section === "workflow",
    scenarios = section === "scenarios"
  let heading = view.heading
  if (flow && (["@", "+"].includes(item) || item.startsWith("path/") || item.startsWith("connect/")))
    heading = prefixed(heading, ["Connect", "Add branch from"])
  if (scenarios && !item.startsWith("case/")) {
    const verb = ["Test", "Add"].find((key) => heading.startsWith(key + " "))
    if (verb) {
      const label = heading.slice(verb.length + 1)
      heading = translate(verb) + " " + (["Create", "Edit"].includes(label) ? translate(label) : label)
    } else heading = translate(heading)
  }
  if (
    section === "declarations" &&
    item.includes("/scenario/") &&
    item.split("/").length > 3 &&
    ["Scenario settings", "Export scenario", "Advance clock"].includes(heading)
  )
    heading = translate(heading)
  return {
    ...view,
    title: translate(view.title),
    caption: translate(view.caption),
    group: translate(view.group),
    heading,
    description:
      section === "declarations"
        ? view.description.replace(/ · Step (\d+)$/, (_, n) => " · " + translate("Step") + " " + n)
        : note(view.description),
    fields: view.fields.map((f) => ({
      ...f,
      label: fieldLabel(f.key, f.label),
      hint: translate(f.hint),
      options: f.options.map((o) => ({ ...o, label: optionLabel(section, f.key, o.id, o.label) })),
    })),
    notes: view.notes.map(note),
    controls: view.controls.map((c) => ({ ...c, label: translate(c.label) })),
    graphs: view.graphs.map(graphText),
    rows: scenarios
      ? view.rows.map(scenarioRow)
      : flow
        ? view.rows.map((r) => ({
            ...r,
            label: r.id === "@" || r.id === "+" || r.id.startsWith("connect/") ? translate(r.label) : r.label,
            tag: translate(r.tag),
            detail: prefixed(r.detail, ["Starts in"]),
          }))
        : view.rows,
    starters: (view.starters ?? []).map(declarationRow),
  }
}
export function localizeOutcome(result: Outcome, locale: string, section: string): Outcome {
  if (!locale.startsWith("ar") || !["workflow", "scenarios", "declarations"].includes(section)) return result
  return {
    ...result,
    message: translate(result.message),
    lines: result.lines.map((line) =>
      line
        .replace(/^(\d+ · )(advance_clock|reveal|get_object)( · )/, (_, n, op, sep) => n + translate(op) + sep)
        .replace(/ · Passed$/, " · " + translate("Passed")),
    ),
    checks: result.checks.map((check) => ({ ...check, tag: translate(check.tag) })),
  }
}
