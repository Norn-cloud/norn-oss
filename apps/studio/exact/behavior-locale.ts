import { phraseBook } from "./phrase.ts"

let words: { table: Record<string, string>; say: ReturnType<typeof phraseBook> } | undefined

const isArabic = (locale: string) => locale.startsWith("ar")

export async function readyWords(locale: string) {
  if (words || !isArabic(locale)) return
  const load = () => import("../scripts/exact-strings.ts").catch(() => undefined)
  const area = await load() ?? await load()
  if (area) words = { table: area.messages, say: phraseBook(area.messages) }
}

export const withWords = <T>(locale: unknown, answer: () => T): T | Promise<T> =>
  words || typeof locale !== "string" || !isArabic(locale) ? answer() : readyWords(locale).then(answer)

export function behaviorText(value: string, locale: string) {
  return isArabic(locale) && words && Object.hasOwn(words.table, value) ? words.table[value]! : value
}

export const expressionNotice = (message: string, locale: string) => isArabic(locale) && words ? words.say(message) : message
