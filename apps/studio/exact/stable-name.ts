import type { Input, Term } from "./studio-view.ts"

export const keyFor = (text: string, limit = 24) => text.toLowerCase().replace(/[^a-z0-9]+/g,"_").replace(/^_|_$/g,"").slice(0,limit).replace(/_$/,"")
const mark = (text: string) => [...text.trim()].reduce((sum,letter) => (sum * 31 + letter.codePointAt(0)!) >>> 0, 7).toString(36)

export const stableKey = (text: string, limit = 24) => {
  const key = keyFor(text,limit)
  if (/^[a-z]/.test(key) || !text.trim()) return key
  return ("k_" + (key || mark(text))).slice(0,limit)
}

const shapes = {
  key: (text: string) => stableKey(text),
  name: (text: string) => stableKey(text,48),
  address: (text: string) => stableKey(text).replaceAll("_","-"),
  type: (text: string) => {
    const words = text.match(/[A-Za-z0-9]+/g) ?? []
    const name = words.map(word => word[0]!.toUpperCase() + word.slice(1)).join("").slice(0,48)
    return !text.trim() || /^[A-Z]/.test(name) ? name : "Object" + (name || mark(text).toUpperCase())
  },
}
export type NameShape = keyof typeof shapes

export const chosen = "default"
export const fixed = "fixed"
export const fixedFrom = (shape: NameShape, ...sources: string[]) => [fixed,shape,...sources].join("/")
export const isRest = (term: Term) => !term.flag && (term.kind === chosen || term.kind.split("/")[0] === fixed)

export function derivedName(kind: string, value: string, typed: (key: string) => string) {
  const [, shape, ...sources] = kind.split("/")
  return value || !shape || !Object.hasOwn(shapes,shape) ? value : shapes[shape as NameShape](sources.map(typed).find(Boolean) ?? "")
}

export function formDefaults(terms: Term[], fields: Input[]) {
  if (!Array.isArray(terms) || !Array.isArray(fields)) throw Error("Reload this form.")
  const typed = (key: string) => fields.find(field => field.key === key)?.value.trim() ?? ""
  const rest = terms.filter(isRest).flatMap(term => fields.filter(field => field.key === term.id)
    .map(field => ({ field: { ...field, value: derivedName(term.kind,field.value.trim(),typed) }, fixed: term.kind !== chosen })))
  return { fixed: rest.filter(item => item.fixed).map(item => item.field), open: rest.filter(item => !item.fixed).map(item => item.field) }
}
