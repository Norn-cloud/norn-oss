import { fill, isolate, months } from "./area-text.ts"
import { localDate, localInstant } from "./record-model.ts"

export type Table = Readonly<Record<string, string>>
export type Words = { names: ReadonlySet<string>; labels: Table; ours?: boolean }
export const noWords: Words = { names: new Set(), labels: {} }

const slot = /\{([a-z]+)\}/g
const dated = RegExp("^(\\d{1,2}) (" + months.join("|") + ")(?: (\\d{4}))?(?:, (\\d{2}:\\d{2})( UTC)?)?$")
const plain = /^[^\u0590-\u08ff]*[A-Za-z0-9][^\u0590-\u08ff]*$/

export function arabicDate(text: string): string | undefined {
  const [from, to, more] = text.split("–"), last = to && more === undefined ? arabicDate(to) : undefined
  if (last) {
    const first = arabicDate(/^\d+$/.test(from!) ? to!.replace(/^\d+/, from!) : from!)
    return first && first + " – " + last
  }
  const [, day, month, year, time, zone] = dated.exec(text) ?? []
  if (!day) return undefined
  if (!year) return arabicDate(text + " 2000")?.replace(" 2000", "")
  const date = [year, String(months.indexOf(month!) + 1).padStart(2, "0"), day.padStart(2, "0")].join("-")
  return time ? localInstant(date + "T" + time + (zone ? "Z" : ""), "ar") : localDate(date, "ar")
}

const apart = (text: string, separator: string) => text.split(RegExp(separator + "(?![^“”]*”)"))

export function phraseBook(table: Table, told: (text: string, say: (text: string) => string, label: (name: string) => string) => string | undefined = () => undefined) {
  const patterns = Object.keys(table).filter(key => key.search(slot) >= 0)
    .map(key => ({ key, weight: key.replace(slot, "").length,
      form: RegExp("^" + key.replace(/[.*+?^$()|[\]\\]/g, "\\$&").replace(slot, (_, name: string, at: number, form: string) => "(?<" + name + ">" + (name === "count" ? "\\d+" : form[at - 1] === "“" ? "[^”\\n]+?" : /^(?:kinds|details)$/.test(name) ? ".+?" : /s$|^time$/.test(name) ? "[^·\\n]+?" : "(?:[^·,\\n]|,(?=\\d))+?") + ")") + "$") }))
    .sort((a, b) => b.weight - a.weight)

  function word(text: string, { names, labels, ours }: Words) {
    if (!ours && names.has(text)) return undefined
    const [first, second] = ours ? [table, labels] : [labels, table]
    return Object.hasOwn(first, text) ? first[text] : Object.hasOwn(second, text) ? second[text] : arabicDate(text)
  }

  function paired(text: string, words: Words) {
    const parts = /^([^()]+) \(([^()]+)\)$/.exec(text)?.slice(1), said = parts?.map(part => word(part, words))
    return parts?.every((part, index) => said![index] !== undefined || words.names.has(part)) ? parts.map((part, index) => isolate(said![index] ?? part)).join(" (") + ")" : undefined
  }

  function list(text: string, words: Words) {
    const parts = text.split(/, | and /), said = parts.map(part => word(part, words) ?? paired(part, words) ?? (/^\d+ more$/.test(part) && Object.hasOwn(table, "{count} more") ? fill(table["{count} more"]!, { count: part.split(" ")[0]! }) : undefined))
    return said.some(part => part !== undefined) && parts.every((part, index) => said[index] !== undefined || words.names.has(part))
      ? parts.map((part, index) => said[index] ?? part).join("، ") : text
  }

  function detail(text: string, words: Words): string {
    for (const separator of [" · ", " → "]) if (apart(text, separator).length > 1) return split(text, separator, part => detail(part, words))
    for (const lead of ["only when ", "when "]) if (text.startsWith(lead) && Object.hasOwn(table, lead.trim())) return table[lead.trim()] + " " + detail(text.slice(lead.length), words)
    const parts = text.split(/ (and|or) /), said = parts.map((part, index) => say(part, index % 2 ? noWords : words))
    return parts.length > 1 && said.every((part, index) => part !== parts[index] || words.names.has(part)) ? said.join(" ").replace(/ و (?=\S)/g, " و") : say(text, words)
  }

  function split(text: string, separator: string, each: (part: string) => string) {
    const parts = apart(text, separator), said = parts.map(each)
    return said.every((part, index) => part === parts[index]) ? text
      : said.map((part, index) => part === parts[index] && plain.test(part) ? isolate(part) : part).join(separator === " → " ? " ← " : separator)
  }

  return say

  function say(text: string, words: Words = noWords): string {
    const known = told(text, part => detail(part, words), name => !words.names.has(name) && Object.hasOwn(words.labels, name) ? words.labels[name]! : name)
    if (known !== undefined) return known
    if (!text || (!words.ours && words.names.has(text))) return text
    for (const lead of ["! ", "Saved. "]) if (text.startsWith(lead)) return (table[lead.trim()] ?? lead.trim()) + " " + say(text.slice(lead.length), words)
    const exact = word(text, words)
    if (exact !== undefined) return exact
    if (text.includes("\n")) return text.split("\n").map(part => say(part, words)).join("\n")
    const formed = shaped(text, words)
    if (formed !== undefined) return formed
    if (/^\+ (?!\d)/.test(text)) return "+ " + say(text.slice(2), words)
    for (const separator of [" · ", " → ", " / "]) if (apart(text, separator).length > 1) return split(text, separator, part => say(part, { ...words, ours: false }))
    const sentences = text.split(/(?<=\.) (?=[A-Z“])/)
    for (let end = sentences.length - 1; end > 0; end--) {
      const lead = sentences.slice(0, end).join(" "), told = word(lead, words) ?? shaped(lead, words)
      if (told !== undefined || end === 1) return (told ?? lead) + " " + say(sentences.slice(end).join(" "), words)
    }
    return list(text, words)
  }

  function shaped(text: string, whole: Words) {
    const words = { ...whole, ours: false }
    const several = /\. (?=[A-Z“])/.test(text.replace(/“[^”]*”/g, "“”"))
    for (const { key, form } of patterns) {
      const slots = (key.endsWith("}") && text.endsWith(".")) || (several && !/\. |\{details\}/.test(key)) ? undefined : form.exec(text)?.groups
      if (slots) return fill(table[key]!, Object.fromEntries(Object.entries(slots).map(([name, value]) => [name, name === "code" ? value : name === "details" ? detail(value, words) : name === "input" ? say(value[0]!.toUpperCase() + value.slice(1), noWords) : value.split(" · ").map(part => word(part, words) ?? list(part, words)).join(" · ")])), isolate)
    }
    return undefined
  }
}
