import { fixed } from "../exact/stable-name.ts"
import type { Input, StudioPanel } from "../exact/studio-view.ts"

export class FormRefusal extends Error {
  constructor(message: string, readonly field: string, cause?: unknown) { super(message, { cause }) }
}

const raw = /RegExp|^Expected |^Missing key|^Unexpected key|^JSON Parse|is not a function|is not an object|undefined|\n\s+at \[/
const named = /^[\w$]+(?:\[\d+\]|\.[\w$-]+)*\.?\b(?=: )/
export const emptyMessage = "Write the message people will see."
const asks: Record<string, string> = { "Refusal message": emptyMessage }
const titles = ["label", "title", "name"]
const keys = ["key", "id", "objectKey"]
const lower = (text: string) => text.replace(/^[A-Z](?=[a-z\s])/, letter => letter.toLowerCase())
const spoken = (field: Input) => lower(field.label.split(" · ")[0]!)
const optional = (field: Input) => /^Optional\b/.test(field.hint)

function limitOf(text: string) {
  return Number(/(?:at most|up to) (\d+)/.exec(text)?.[1] ?? 0)
}

function placeOf(text: string) {
  const path = [...text.matchAll(/\["([^"]+)"\]/g)].at(-1)?.[1]
  return path ?? named.exec(text)?.[0].split(/[.[\]]+/).filter(part => part && !/^\d+$/.test(part)).at(-1) ?? ""
}

function placed(refusal: FormRefusal, panel: StudioPanel, typed: (field: Input) => string) {
  const find = (key: string) => panel.fields.find(field => field.key === key)
  const own = find(refusal.field)
  if (!own) return refusal.field ? new FormRefusal(refusal.message, "", refusal) : refusal
  const made = panel.terms.find(term => term.id === own.key && term.kind.startsWith(fixed + "/"))?.kind.split("/").slice(2) ?? []
  const source = typed(own) ? undefined : made.map(find).find(field => field && typed(field))
  return source ? new FormRefusal("This name is already in use. Choose another one.", source.key, refusal) : refusal
}

export function formRefusal(error: unknown, panel: StudioPanel, input: unknown): Error {
  const text = error instanceof Error ? error.message : ""
  const values = (input as { values?: unknown[] } | null)?.values
  const typed = (field: Input) => String(Array.isArray(values) ? values[field.index] ?? "" : field.value).trim()
  if (error instanceof FormRefusal) return placed(error, panel, typed)
  const fields = panel.fields.filter(field => !field.options.length && !field.key.startsWith("try."))
  const find = (...ids: string[]) => ids.map(id => fields.find(field => field.key === id || field.key === "edit." + id)).find(Boolean)
  const place = placeOf(text)
  const wanted = /^Enter an? (.+) of up to \d+ characters\.$/.exec(text)?.[1]
  const title = find(...titles)

  let field: Input | undefined
  if (wanted) {
    const own = fields.find(item => item.label.toLowerCase() === wanted) ?? find(wanted, wanted.replace(/ name$/, ""))
    field = own && !(optional(own) && !typed(own)) ? own : fields.find(item => !optional(item) && !typed(item)) ?? title
  } else if (keys.includes(place)) {
    const key = find(place, ...keys)
    field = key && typed(key) ? key : title && !typed(title) ? title : key && !optional(key) ? key : undefined
  } else if (place) field = find(place, ...(titles.includes(place) ? titles : []))
  else {
    const said = text.toLowerCase()
    const mentioned = fields.filter(item => said.includes(item.label.toLowerCase()))
    field = mentioned.find(item => !typed(item) && !optional(item)) ?? mentioned.find(typed)
    if (!field && /\bunique (?:lowercase )?(?:key|app address|route)\b/.test(said)) {
      const key = find(...keys)
      field = key && typed(key) ? key : title
    }
  }
  const structural = raw.test(text) || named.test(text) || !!wanted
  if (!field) {
    if (!structural) return error instanceof Error ? error : new FormRefusal("The change could not be completed.", "", error)
    const rest = named.test(text) && !raw.test(text) ? text.replace(named, "").slice(2) : ""
    return new FormRefusal(rest ? rest[0]!.toUpperCase() + rest.slice(1).replace(/\.?$/, ".") : "Something in this form is not filled in correctly. Check your entries and try again.", "", error)
  }
  const value = typed(field), limit = limitOf(text)
  if (!value && (structural || titles.includes(field.key)) && !optional(field)) return new FormRefusal(asks[field.label] ?? `Write the ${spoken(field)}.`, field.key, error)
  if (!structural) return new FormRefusal(text, field.key, error)
  if (limit && (value.length > limit || /length/.test(text))) return new FormRefusal(`Use up to ${limit} characters for the ${spoken(field)}.`, field.key, error)
  if (keys.includes(place) || /RegExp \^\[a-z\]/.test(text))
    return new FormRefusal(`Start the ${spoken(field)} with a letter from a to z, then use only small letters, digits and underscores, such as site_visit.`, field.key, error)
  return new FormRefusal(`Check the ${spoken(field)}. It has something that cannot be used here.`, field.key, error)
}
