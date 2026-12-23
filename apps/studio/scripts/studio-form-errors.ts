import type { Entry, Input, StudioPanel } from "../exact/studio-view.ts"

export class FormRefusal extends Error {
  constructor(message: string, readonly field: string, cause?: unknown) { super(message, { cause }) }
}

const raw = /RegExp|^Expected |^Missing key|^Unexpected key|^JSON Parse|is not a function|is not an object|undefined|\n\s+at \[/
const named = /^[\w$]+(?:\[\d+\]|\.[\w$-]+)*\.?\b(?=: )/
export const emptyMessage = "Write the message people will see."
export const spokenMessage = (english: string, arabic: string) => ({ label: messageText(english || arabic), arabic: arabic && messageText(arabic, "edit.arabic") })
export function messageText(value: string, field = "edit.label") {
  if (!value) throw new FormRefusal(emptyMessage, field)
  if (/[{}\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u.test(value)) throw new FormRefusal("Take the curly brackets and hidden characters out of the message.", field)
  if (new TextEncoder().encode(value).length > 256) throw new FormRefusal("Write a shorter message.", field)
  return value
}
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

const unpublished = {
  changed: "Not published. The rules, this draft or your access changed after your check. Review the release again.",
  overtaken: "Not published. Another release went live first. Your changes are still in your draft.",
  elsewhere: "Not published. Something other than Studio changed this company’s setup. Your changes are still in your draft. Ask the person who runs this workspace to check it.",
  recheck: "Not published. Review the release again before you publish it.",
  differs: "Not published. The check gives a different result now. Review what is different before you publish.",
  moving: "Not published. Records kept changing during the check. Publish again.",
}
export class Unpublished extends Error {
  constructor(readonly outcome: keyof typeof unpublished) { super(unpublished[outcome]) }
}

export class Stopped extends Error {
  constructor(message: string, readonly open: Entry | undefined, cause?: unknown) { super(message, { cause }) }
}

export function formRefusal(error: unknown, panel: StudioPanel, input: unknown): Error {
  if (error instanceof FormRefusal || error instanceof Unpublished || error instanceof Stopped) return error
  const text = error instanceof Error ? error.message : ""
  const values = (input as { values?: unknown[] } | null)?.values
  const typed = (field: Input) => String(Array.isArray(values) ? values[field.index] ?? "" : field.value).trim()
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
    if (!field && /\bunique (?:lowercase )?(?:key|page address|route)\b/.test(said)) {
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
