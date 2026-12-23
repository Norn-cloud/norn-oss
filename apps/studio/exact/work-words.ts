import { phraseBook } from "./phrase.ts"
import { messages } from "./work-ar.ts"
import type { MemberModel } from "./generated-model.ts"
import { sameLanguage } from "./generated-labels.ts"
import { signedText } from "./record-model.ts"
import type { Fact, Offer, WorkAdapter, WorkItem, WorkList } from "./work-items.ts"

export type Say = (text: string) => string

export const pageWords: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  ar: messages,
}

const wordsFor = (locale: string) => Object.entries(pageWords).find(([tag]) => sameLanguage(tag, locale))?.[1]
export const pageWord = (locale: string, text: string) => wordsFor(locale)?.[text] ?? text
export const personWord = (id: string, names: ReadonlyMap<string, string> | undefined, locale = "en") =>
  names?.get(id) ?? (id.startsWith("user:") ? pageWord(locale, "Name unavailable") : id)

export function speaker(locale: string, own: MemberModel, shown: MemberModel): Say {
  if (sameLanguage(locale, "en")) return text => text
  const words = new Map<string, string>()
  const add = (from: string | undefined, to: string | undefined) => {
    if (from && to && from !== to && !words.has(from)) words.set(from, to)
  }
  own.domains.forEach((domain, index) => add(domain.label, shown.domains[index]?.label))
  own.objects.forEach((object, index) => {
    const named = shown.objects[index]
    add(object.label, named?.label)
    add(object.plural, named?.plural)
    add(object.group, named?.group)
    object.fields.forEach((field, at) => add(field.label, named?.fields[at]?.label))
  })
  const page = wordsFor(locale)
  if (!page) return text => words.get(text) ?? text
  const known = { names: new Set<string>(), labels: Object.fromEntries(words) }, say = phraseBook(page)
  return text => say(text, known)
}

export function spoken(adapter: WorkAdapter, say: Say, locale: string): WorkAdapter {
  const fact = <T extends Fact>(item: T): T => ({ ...item, label: say(item.label), value: sentence(item.value), ...item.reading ? { reading: say(item.reading) } : {} })
  const signed = (text: string) => signedText(text, locale)
  const sentence = (text: string) => signed(text.includes(" ") || text === "Unassigned" || text === "Recorded" ? say(text) : text)
  const offer = (item: Offer): Offer => ({ ...item, label: say(item.label), consequence: say(item.consequence), ...item.field ? { field: say(item.field) } : {},
    ...item.fields ? { fields: item.fields.map(field => ({ ...field, label: say(field.label) })) } : {} })
  const row = (item: WorkItem): WorkItem => ({ ...item, status: say(item.status), owner: say(item.owner), reason: say(item.reason), amount: signed(item.amount),
    contributions: Object.fromEntries(Object.entries(item.contributions).map(([id, text]) => [id, signed(text)])),
    facts: item.facts.map(fact), history: item.history.map(event => ({ ...event, label: say(event.label), value: sentence(event.value), ...event.amount ? { amount: signed(event.amount) } : {} })),
    offers: item.offers.map(offer),
    ...item.highlights ? { highlights: item.highlights.map(fact) } : {},
    ...item.progress ? { progress: item.progress.map(step => ({ ...step, label: say(step.label) })) } : {},
    ...item.intake ? { intake: { ...item.intake, label: say(item.intake.label) } } : {},
    ...item.reveals ? { reveals: item.reveals.map(reveal => ({ ...reveal, label: say(reveal.label) })) } : {} })
  return { ...adapter,
    refusalMessage: async (code, locale) => {
      const message = await adapter.refusalMessage?.(code, locale)
      return message && say(message)
    },
    async load(context): Promise<WorkList> {
      const list = await adapter.load(context)
      return { ...list, rows: list.rows.map(row), offers: list.offers.map(offer), metrics: list.metrics.map(fact), ...list.quiet ? { quiet: list.quiet.map(fact) } : {}, empty: say(list.empty),
        ...list.importHint ? { importHint: say(list.importHint) } : {} }
    } }
}
