import { atScale, compareExact, exactText, exactValue, numeric, type Exact, type Measure } from "./formula.ts"
import type { RulePart, RuleRow } from "./rule-table.ts"

type Written = { at: number; text: string; value: Exact; places: number; grouped: boolean; arabic: boolean }
export type RuleDrift = { row: string; language: "english" | "arabic"; says: string; limit: string; field: string }

const token = /[\d\u0660-\u0669]+(?:[.,\u066b\u066c][\d\u0660-\u0669]+)*/g
const western = (text: string) => text.replace(/[\u0660-\u0669]/g, digit => String(digit.charCodeAt(0) - 0x660)).replaceAll("\u066c", ",").replaceAll("\u066b", ".")
const same = (left: Exact, right: Exact) => compareExact(left, right) === 0
const short = (value: Exact): Exact => value.scale && value.units % 10n === 0n ? short({ units: value.units / 10n, scale: value.scale - 1 }) : value

function writtenNumbers(text: string): Written[] {
  return [...text.matchAll(token)].flatMap(found => {
    const raw = found[0], at = found.index, plain = western(raw), before = text.slice(0, at), after = text.slice(at + raw.length)
    if (/[\p{L}_#/]$|[\p{L}\d][-\u2013]$/u.test(before) || /^(?:[\p{L}_/]|[-\u2013][\p{L}\d])/u.test(after)) return []
    if (!/^\d+(?:\.\d+)?$|^\d{1,3}(?:,\d{3})+(?:\.\d+)?$/.test(plain)) return []
    const value = exactValue(plain.replaceAll(",", ""))
    return value ? [{ at, text: raw, value, places: value.scale, grouped: plain.includes(","), arabic: raw !== western(raw) && /[\u0660-\u0669]/.test(raw) }] : []
  })
}

function rewritten(old: Written, value: Exact) {
  const least = short(value), scale = old.places || least.scale ? Math.max(old.places, least.scale, 2) : 0
  const [whole = "", part = ""] = exactText({ units: atScale(least, scale)!, scale }).split("."), grouped = old.grouped || old.value.units < 1000n * 10n ** BigInt(old.value.scale)
  const text = (grouped ? whole.replace(/\B(?=(\d{3})+$)/g, ",") : whole) + (part ? "." + part : "")
  return old.arabic ? text.replace(/\d/g, digit => String.fromCharCode(0x660 + Number(digit))).replaceAll(",", "\u066c").replaceAll(".", "\u066b") : text
}

export function renumbered(text: string, from: string, to: string): string {
  const old = exactValue(from), next = exactValue(to)
  if (!old || !next || next.units < 0n || same(old, next)) return text
  const found = writtenNumbers(text).filter(item => same(item.value, old)), [only] = found
  return only && found.length === 1 ? text.slice(0, only.at) + rewritten(only, next) + text.slice(only.at + only.text.length) : text
}

const limitsOf = (row: Pick<RuleRow, "parts">, fields: readonly Measure[]) => row.parts.flatMap(({ field, value, other }) => {
  const kind = fields.find(item => item.key === field)?.kind, exact = other || kind && !numeric(kind) ? undefined : exactValue(value)
  return exact ? [{ field, value, exact }] : []
})

export function followLimit<Row extends RuleRow>(before: RuleRow, after: Row, fields: readonly Measure[]): Row {
  const old = limitsOf(before, fields), now = limitsOf(after, fields)
  const changed = after.parts.flatMap((part): [string, string][] => {
    const was = before.parts.find((item: RulePart) => item.id === part.id)
    return was && was.field === part.field && was.value !== part.value && old.some(item => item.value === was.value) && !now.some(item => same(item.exact, exactValue(was.value)!)) ? [[was.value, part.value]] : []
  })
  return changed.reduce((row, [from, to]) => ({ ...row, label: renumbered(row.label, from, to), ...(row.arabic ? { arabic: renumbered(row.arabic, from, to) } : {}) }), after)
}

export function messageDrift(row: Pick<RuleRow, "key" | "label" | "arabic" | "parts">, fields: readonly Measure[]): RuleDrift[] {
  const limits = limitsOf(row, fields)
  if (!limits.length) return []
  const texts = [["english", row.label === row.arabic ? "" : row.label], ["arabic", row.arabic ?? ""]] as const
  return texts.flatMap(([language, text]) => {
    const said = writtenNumbers(text), stray = said.find(item => !limits.some(limit => same(limit.exact, item.value)))
    const unsaid = limits.find(limit => !said.some(item => same(limit.exact, item.value)))
    return stray && unsaid ? [{ row: row.key, language, says: stray.text, limit: unsaid.value, field: unsaid.field }] : []
  })
}
