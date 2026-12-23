import type { Blueprint } from "../exact/studio-schema.ts"
import { foundationValues } from "./foundation-values.ts"
import { objectTitle, plainName } from "../exact/model-graph.ts"
import { ours, told } from "./studio-told.ts"

type Issue = { code?: string; message?: string; artifactId?: string | null; construct?: string; span?: { pointer?: string } }
export type MissingField = { id: string; label: string; wrong: boolean; values: string[] }
export class DraftRefusal extends Error {
  constructor(message: string, readonly object: string, readonly construct: string, detail: string, readonly missing: MissingField[] = []) { super(message, { cause: detail }) }
}

const reasons: Record<string, string> = {
  NAME: "Something in this draft uses a name that is missing or used twice.",
  ACCESS: "Something in this draft gives access to an action or role that does not exist.",
  TYPE: "A condition compares values that do not match, such as text with a number.",
  LITERAL: "A definition has a setting or value that cannot be used there.",
  NUMERIC: "A number has limits or decimal places that do not work.",
  UNIQUE: "A unique key uses a field that cannot be part of a key.",
  EXTENDS: "An object builds on another object that cannot be used here.",
  LIFECYCLE: "The stages of an object do not fit together.",
  OVERLAP: "Two rules cover the same case.",
  TIMEZONE: "Choose a time zone for this domain.",
}
export const kindName = (id: string) => {
  const [space, ...rest] = id.split(".")
  return plainName(id) + (space === "core" && rest.length === 1 ? "" : " · " + plainName(space!))
}
const prose = (message: string) => /^[^"'`{}[\]<>:_]{4,160}$/.test(message) && !/[a-z]\.[a-z]/i.test(message) ? message.replace(/\.$/, "").replace(/(\S+)\.\.=(\S+)/, "$1 to $2") : ""
const listed = (items: string[]) => items.length < 2 ? items.join("") : items.slice(0, -1).join(", ") + " and " + items.at(-1)

function issues(text: string): Issue[] {
  try {
    const report = JSON.parse(text)
    return report.failures?.flatMap((failure: { diagnostics?: Issue[] }) => failure.diagnostics ?? []) ?? report.diagnostics?.diagnostics ?? []
  } catch { return [] }
}

export function draftRefusal(text: string, project: Blueprint) {
  const found = issues(text), issue = found[0]
  const objects = (project.domains ?? []).flatMap(domain => domain.objects.map(object => ({ id: domain.namespace + "." + object.name, object })))
  const id = issue?.artifactId?.replace(/\.entity$/, "") ?? ""
  const owner = objects.find(item => item.id === id)
  const title = owner ? objectTitle(owner.object) : ""
  const refuse = (message: string) => new DraftRefusal(message, id, issue?.construct?.slice(0, 120) ?? "", text.slice(0, 2000))
  const missing = found.flatMap(item => {
    const match = item.artifactId === issue?.artifactId ? /^interface '([^']+)' requires (property|link) '([^']+)'([^]*)/.exec(item.message ?? "") : null
    return match ? [{ kind: match[1]!, member: match[2] === "link" ? "link" : "field", field: match[3]!, wrong: item.code === "object_type.validation.interface_property_type_mismatch", type: /\(expected '([^']+)'\)/.exec(match[4]!)?.[1] ?? "" }] : []
  })
  if (title && missing[0]) {
    const fields = missing.filter((item, i) => missing.findIndex(other => other.field === item.field) === i)
    const kinds = ours(kindName(missing[0].kind))
    const named = (wrong: boolean) => {
      const names = fields.filter(item => item.wrong === wrong).map(item => plainName(item.field)), shown = names.slice(0, 5)
      if (names.length > shown.length) shown.push(names.length - shown.length + " more")
      return { count: names.length, text: listed(shown) }
    }
    const absent = named(false), wrong = named(true)
    const said = [
      absent.count > 1 ? told("{name} is missing what the kind “{kinds}” needs: {fields}. Add them, or choose another kind.", { name: title, kinds, fields: ours(absent.text) })
        : absent.count ? told("{name} is missing what the kind “{kinds}” needs: {fields}. Add it, or choose another kind.", { name: title, kinds, fields: ours(absent.text) }) : "",
      !wrong.count ? "" : absent.count ? (wrong.count > 1 ? told("The type of {fields} does not fit the kind “{kinds}”. Change them.", { kinds, fields: ours(wrong.text) }) : told("The type of {fields} does not fit the kind “{kinds}”. Change it.", { kinds, fields: ours(wrong.text) }))
        : wrong.count > 1 ? told("{name}: the type of {fields} does not fit the kind “{kinds}”. Change them.", { name: title, kinds, fields: ours(wrong.text) }) : told("{name}: the type of {fields} does not fit the kind “{kinds}”. Change it.", { name: title, kinds, fields: ours(wrong.text) }),
    ].filter(Boolean).join(" ")
    return new DraftRefusal(said, id, issue?.construct?.slice(0, 120) ?? "", text.slice(0, 2000), fields.map(item => ({ id: item.member + "/+" + item.field + (item.type ? ":" + item.type : ""), label: plainName(item.field), wrong: item.wrong, values: item.member === "field" ? foundationValues([item.kind], item.field) : [] })))
  }
  if (title && issue?.code === "anchoring.domain.unanchored_object") return refuse(`${title} needs a built-in kind, such as Process. Open its properties and choose one.`)
  const reason = reasons[/^NORN-V2-(.+)$/.exec(issue?.code ?? "")?.[1] ?? ""]
  const said = prose(issue?.message ?? "")
  if (reason) return refuse(said ? told("{reason} Engine: {engine}. Check your last change, then try again.", { reason: ours(reason), engine: said }) : told("{reason} Check your last change, then try again.", { reason: ours(reason) }))
  if (title) return refuse(said ? told("{name} could not be checked. Engine: {engine}. Undo your last change, or ask the person who maintains the model.", { name: title, engine: said }) : told("{name} could not be checked. Undo your last change, or ask the person who maintains the model.", { name: title }))
  return refuse(said ? told("This draft could not be checked. Engine: {engine}. Undo your last change, or ask the person who maintains the model.", { engine: said }) : told("This draft could not be checked. Undo your last change, or ask the person who maintains the model.", {}))
}
