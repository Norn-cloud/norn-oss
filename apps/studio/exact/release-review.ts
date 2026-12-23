import { isolate } from "./area-text.ts"
import type { AccessLine } from "./access-matrix.ts"
import type { Measure } from "./formula.ts"
import { messageDrift } from "./rule-message.ts"
import { ruleWords } from "./rule-grid.ts"
import { ruleMessage, type PastReport, type RuleRow } from "./rule-table.ts"

export type RuleChange = { app: string; object: string; measures: Measure[]; actions: { id: string; label: string }[]; before: RuleRow | null; after: RuleRow | null; source: boolean; arabic?: Record<string, string> }
export type WaitingRecords = { fits: string[]; refused: string[]; freed: string[] }
export type RuleEffect = { app: string; object: string; past: PastReport | null; problem: string; waiting: WaitingRecords | null; blocked: string[]; steps: string[]; people: string[]; records?: { page: string; ids: [string, string][] }; arabic?: Record<string, string> }
export type RightChange = { kind: "act" | "read" | "show" | "share"; type: string; limit: "" | "own" | "some" | "every" | "notOwn" | "notAll"; name: string; object: string; arabic: { name: string; object: string } }
export type PageChange = { id: string; person: string; self: boolean; gains: string[]; losses: string[]; arabic: Record<string, string>; rights: { gains: RightChange[]; losses: RightChange[] } }
export type AccessGap = { kind: "role" | "empty" | "all"; role: string }
export type WriteFinding = { action: string; object: string; app: string }
export type ReleaseDifference = { app: string; object: string; refused: string[]; accepted: string[]; waiting: string[]; settled: string[]; arabic?: Record<string, string> }
export type ClosedChange = { object: string; arabic: string; stops: boolean }
export type ReleaseStory = {
  access: AccessLine[]; unknown: string[]; failed: boolean; released: boolean
  checked: boolean; rules: RuleChange[]; changes: string[]; effects: RuleEffect[]
  gains: string[]; losses: string[]; findings: WriteFinding[]; pages: PageChange[]; unsure: AccessGap[]; concerns: string[]; differs: ReleaseDifference[]; closed: ClosedChange[]
}
const deeds = { "": "{name}", own: "{name} (except own records)", some: "{name} (in some cases)", every: "{name} (now in every case)", notOwn: "{name} (own records)", notAll: "{name} (in other cases)" } as const satisfies Record<RightChange["limit"], string>
const kinds = { act: "{name}", read: "View records", show: "See protected {name}", share: "Share protected {name}" } as const satisfies Record<RightChange["kind"], string>
const unclear = {
  role: "What {role} allows can’t be worked out in full here. Ask the person who maintains the model before you publish.",
  empty: "{role} allows nothing in this version.",
  all: "Some access rules can’t be worked out here, so this list may not be complete. Ask the person who maintains the model before you publish.",
} as const satisfies Record<AccessGap["kind"], string>
const series = (locale: string, names: string[]) => locale.startsWith("ar") ? "\u200f" + names.map(name => "\u2068" + name + "\u2069").join("، ") : names.join(", ")

export type ReviewChange = { id: string; title: string; place: string; before: string; after: string; app: string; item: string }
export type ReviewLine = { id: string; text: string; tone: "" | "good" | "wrong" | "quiet"; app: string; section: string; item: string; link: string; names: string; records: ReviewRecord[] }
export type ReviewRecord = { id: string; label: string; href: string }
export type ReviewPart = { id: "failed" | "access" | "same" | "effect" | "people" | "concerns" | "unusable" | "differs"; label: string; lines: ReviewLine[] }
export type ReviewStory = { locale: string; stops: string[]; heading: string; now: string; next: string; changes: ReviewChange[]; others: ReviewLine[]; more: string; parts: ReviewPart[] }

const named = 6
const settled = ({ on, person, either, off, parts }: RuleRow) => JSON.stringify([on, person, either, off, parts.map(({ field, operator, value, other }) => [field, operator, value, other])])
const shown = 6

export const refusesAll = ({ past }: RuleEffect) => !!past?.checked && past.refused === past.checked
export function stopsWork(locale: string, story: Pick<ReleaseStory, "effects" | "closed">): string[] {
  const { say, amount } = ruleWords(locale, [])
  return [...story.closed.filter(item => item.stops).map(item => say("What changes in {name} would stop work there. Ask someone who can open these records to check it.", { name: item.object })), ...story.effects.flatMap(effect => [
    ...(refusesAll(effect) ? [say("This would refuse all {total} past records in {name}.", { total: amount(effect.past!.checked), name: effect.object })] : []),
    ...(effect.blocked.length ? [say("Nothing can pass {action}. Together these rules refuse every record.", { action: series(locale, effect.blocked.map(step => say(step))) })] : []),
  ])]
}

const arabicRight = (right: RightChange): RightChange => ({ ...right, name: right.arabic.name || right.name, object: right.arabic.object || right.object })

function inWords(locale: string, story: ReleaseStory): ReleaseStory {
  if (!locale.startsWith("ar")) return story
  const said = (names: Record<string, string> | undefined) => (label: string) => names && Object.hasOwn(names, label) ? names[label]! : label
  return {
    ...story,
    rules: story.rules.map(rule => {
      const word = said(rule.arabic)
      const row = (item: RuleRow | null) => item && { ...item, label: item.arabic || word(item.label) }
      return { ...rule, before: row(rule.before), after: row(rule.after), object: word(rule.object), measures: rule.measures.map(measure => ({ ...measure, label: word(measure.label) })), actions: rule.actions.map(action => ({ ...action, label: word(action.label) })) }
    }),
    effects: story.effects.map(effect => {
      const word = said(effect.arabic)
      return { ...effect, object: word(effect.object), blocked: effect.blocked.map(word), steps: effect.steps.map(word) }
    }),
    pages: story.pages.map(item => ({ ...item, gains: item.gains.map(said(item.arabic)), losses: item.losses.map(said(item.arabic)),
      rights: { gains: item.rights.gains.map(arabicRight), losses: item.rights.losses.map(arabicRight) } })),
    closed: story.closed.map(item => ({ ...item, object: item.arabic || item.object })),
    differs: story.differs.map(item => ({ ...item, object: said(item.arabic)(item.object) })),
  }
}

export function reviewStory(locale: string, given: ReleaseStory): ReviewStory {
  const story = inWords(locale, given)
  const { say, amount } = ruleWords(locale, [])
  const line = (id: string, text: string, rest: Partial<ReviewLine> = {}): ReviewLine => ({ id, text, tone: "", app: "", section: "", item: "", link: "", names: "", records: [], ...rest })
  const joined = (names: string[]) => names.length <= named ? series(locale, names) : say("{names} and {count} more", { names: series(locale, names.slice(0, named)), count: amount(names.length - named) })
  const people: Record<string, string> = { creator: say("Who created it"), updater: say("Who last changed it"), both: say("Who created or changed it") }
  const changes = story.rules.flatMap(({ app, object, measures, actions, before, after, source }, index): ReviewChange[] => {
    const words = ruleWords(locale, measures), row = after ?? before!, { before: old, after: next } = given.rules[index]!
    const steps = (rule: RuleRow) => rule.on === "all" ? say("Every change") : series(locale, rule.on.split("+").map(id => say(actions.find(action => action.id === id)?.label ?? id)))
    const told = (rule: RuleRow | null) => {
      if (!rule) return say("No rule")
      if (rule.off) return say("Turned off")
      const parts = [...(rule.person ? [say("And the person is") + ": " + people[rule.person]] : []), ...(rule.parts.length ? [words.stated(rule.parts, rule.either)] : [])]
      return [...parts, ...(before && after && before.on !== after.on ? [steps(rule)] : [])].join(" · ")
    }
    const base = { id: String(index), app, item: after?.key ?? "" }, fields = [...new Set(row.parts.map(part => words.measured(part.field).label))]
    const place = fields.length ? say("Rule on {name}", { name: series(locale, fields) }) : object, was = old && ruleMessage(old), now = next && ruleMessage(next)
    const said = !now || now.english === was?.english && now.arabic === was.arabic ? [] : ([["english", "Refusal message in English", "Not written. People see the Arabic message."], ["arabic", "Refusal message in Arabic", "Not written. People see the English message."]] as const).flatMap(([key, title, missing]): ReviewChange[] =>
      now[key] && now[key] === was?.[key] ? [] : [{ ...base, id: index + "/" + key, title: say(title), place, before: was ? was[key] ? isolate(was[key]) : say("Not written") : say("No rule"), after: now[key] ? isolate(now[key]) : say(missing) }])
    if (old && next && said.length && settled(old) === settled(next)) return said
    const [from] = before?.parts ?? [], [to] = after?.parts ?? [], same = before && after && before.on === after.on && !before.off && !after.off && !before.person && !after.person
    if (same && from && to && before.parts.length === 1 && after.parts.length === 1 && from.field === to.field && from.operator === to.operator && !from.other && !to.other && ["gt", "ge", "lt", "le"].includes(to.operator))
      return [{ ...base, title: say("{name}: {before} → {after}", { name: say("{name} limit", { name: object }), before: words.shownValue(words.measured(from.field), from.value), after: words.shownValue(words.measured(to.field), to.value) }), place: fields.join(""), before: "", after: "" }, ...said]
    return [{ ...base, title: source && fields.length ? say("Rule on {name}", { name: series(locale, fields) }) : isolate(row.label), place: object, before: told(before), after: told(after) }, ...said]
  })
  const effect = story.effects.flatMap(({ app, object, past, problem, waiting, blocked, records }): ReviewLine[] => {
    const at = (key: string) => app + "/" + key
    const none = blocked.length ? [line(at("blocked"), say("Nothing can pass {action}. Together these rules refuse every record.", { action: series(locale, blocked.map(step => say(step))) }), { tone: "wrong" })] : []
    if (!past) return [...none, line(at("past"), problem ? say("Past records of {name} could not be checked: {reason}", { name: object, reason: problem }) : say("{name} has no past records to check.", { name: object }), { tone: problem ? "wrong" : "quiet" })]
    const { missed } = ruleWords(locale, []), name = object
    const lines = !past.checked ? [line(at("past"), say("{name} has no past records to check.", { name }), { tone: "quiet" })] : [
      line(at("past"), past.refused === past.checked ? say("This would refuse all {total} past records in {name}.", { total: amount(past.checked), name }) : past.refused ? say("{count} of {total} past records in {name} would be refused.", { count: amount(past.refused), total: amount(past.checked), name })
        : say("None of the {total} past records in {name} would be refused.", { total: amount(past.checked), name }), { tone: past.refused ? "wrong" : "good" }),
      ...(past.added ? [line(at("added"), past.added === past.refused ? say("The rule in force accepts all of them today.") : say("The rule in force accepts {count} of them today.", { count: amount(past.added) }), { tone: "wrong" })] : []),
      ...(past.freed > (waiting?.freed.length ?? 0) ? [line(at("freed"), say("{count} that the rule in force refuses would now be accepted.", { count: amount(past.freed) }), { tone: "good" })] : []),
    ]
    if (waiting && waiting.fits.length + waiting.refused.length) {
      const { fits, refused, freed } = waiting, total = fits.length + refused.length, ids = new Map(records?.ids)
      const linked = (names: string[]) => names.flatMap(name => records && ids.has(name) ? [{ id: ids.get(name)!, label: name, href: "/apps/" + encodeURIComponent(records.page) + "/records/" + encodeURIComponent(ids.get(name)!) }] : [])
      if (fits.length) lines.push(line(at("fits"), fits.length === 1 ? say("One of {total} waiting records fits the new rule.", { total: amount(total) }) : say("{count} of {total} waiting records fit the new rule.", { count: amount(fits.length), total: amount(total) }), { tone: "good", names: series(locale, fits), records: linked(fits) }))
      if (refused.length) lines.push(line(at("held"), refused.length === 1 ? say("One of {total} waiting records does not fit the new rule.", { total: amount(total) }) : say("{count} of {total} waiting records do not fit the new rule.", { count: amount(refused.length), total: amount(total) }), { tone: "wrong", names: series(locale, refused), records: linked(refused) }))
      if (freed.length) lines.push(records ? line(at("opened"), say("{count} of them would now pass.", { count: amount(freed.length) }), { tone: "good", names: series(locale, freed), records: linked(freed) }) : line(at("opened"), say("Would now pass: {names}.", { names: joined(freed) }), { tone: "good" }))
    }
    return [...none, ...lines, ...missed(past).map((text, index) => line(at("missed/" + index), text, { tone: "quiet" }))]
  })
  const reach = story.effects.flatMap(({ app, steps, people: names }) => [
    ...(steps.length ? [line(app + "/steps", say("The rule is checked at: {steps}.", { steps: series(locale, steps.map(step => say(step))) })),
      line(app + "/who", names.length ? steps.length > 1 ? say("{names} can do at least one of these steps.", { names: joined(names) }) : say("{names} can do this step.", { names: joined(names) }) : say("Nobody has a role for these steps yet."), names.length ? {} : { tone: "wrong" })] : []),
  ])
  const access = [
    ...story.gains.map((text, index) => line("gain/" + index, say("Gains access: {text}", { text }), { tone: "good" })),
    ...story.losses.map((text, index) => line("loss/" + index, say("Loses access: {text}", { text }), { tone: "wrong" })),
  ]
  const listing = (items: RightChange[]) => [...Map.groupBy(items, item => item.object)].map(([object, own]) => {
    const names = series(locale, [...new Set(own.map(({ kind, limit, name }) => say(deeds[limit], { name: say(kinds[kind], { name }) })))])
    return object ? say("In {name}: {names}", { name: object, names }) : names
  }).join("\n")
  const parted = (names: string[]) => names.length ? series(locale, names) : ""
  const persons = story.pages.map(({ id, person, self, gains, losses, rights }, index) => {
    const given = story.access.filter(item => item.who === id), told = given.map(({ text, values }) => say(text, values))
    const blocks = ([
      [parted(losses), losses.length, "No longer sees: {names}.", "Pages no longer seen: {count}."], [listing(rights.losses), rights.losses.length, "Can no longer do this: {names}.", "Things no longer possible: {count}."],
      [parted(gains), gains.length, "Now sees: {names}.", "New pages: {count}."], [listing(rights.gains), rights.gains.length, "Can now do this: {names}.", "New things possible: {count}."],
    ] as const).filter(([, count]) => count)
    const inline = blocks.every(([names, count]) => count <= named && !names.includes("\n"))
    const said = blocks.map(([names, count, short, long]) => inline ? say(short, { names }) : say(long, { count: amount(count) }))
    const text = [...(told.length ? told : [say("For {name}:", { name: person })]), ...(said.length ? said : [self ? say("What you can see and do stays the same.") : say("What {person} can see and do stays the same.", { person })])].join(" ")
    const lost = losses.length + rights.losses.length > 0
    return line("person/" + index, text, { tone: lost || given.some(item => item.self) ? "wrong" : said.length ? "good" : "quiet", names: inline ? "" : blocks.map(([names, , short]) => say(short, { names: "\n" + names }).replace(/\n?\.$/, "")).join("\n\n") })
  })
  const listedPeople = new Set(story.pages.map(item => item.id)), moved = new Set(story.pages.filter(item => item.gains.length + item.losses.length + item.rights.gains.length + item.rights.losses.length).map(item => item.id))
  const loose = story.access.filter(item => !(item.who && listedPeople.has(item.who)) && !(story.checked && item.role && item.holders?.length && item.holders.every(id => moved.has(id))))
  const vacant = (item: AccessLine) => story.checked && !!item.role && !item.holders?.length
  const waitingRoles = [...Map.groupBy(loose.filter(vacant), item => item.role!).values()].map((items, index) => line("role/vacant/" + index, [...items.map(({ text, values }) => say(text, values)), say("Nobody has this role yet.")].map(text => /[.!?؟]$/.test(text) ? text : text + ".").join(" "), { tone: "quiet" }))
  const reassigned = story.access.some(({ text }) => text.includes("{role}"))
  const gaps = [
    ...story.unsure.map(({ kind, role }, index) => line("gap/" + index, say(unclear[kind], { role }), { tone: kind === "empty" ? "quiet" : "wrong" })),
    ...(reassigned && !story.checked ? [line("gap/unchecked", story.released ? say("This lists which roles changed, not everything each role allowed.") : say("Review the release to see everything each person gains or loses."), { tone: "quiet" })] : []),
  ]
  const steady = !story.released && !access.length && !persons.length && !gaps.length && !story.access.length && !story.unknown.length && !story.failed
  const roles = loose.filter(item => !vacant(item)).map(({ text, values, self }, index) => line("role/" + index, say(text, values), self ? { tone: "wrong" } : {}))
  const drifting = story.rules.flatMap(({ app, object, measures, after }, index) => {
    if (!after || after.off || story.released) return []
    const { measured, shownValue } = ruleWords(locale, measures), told = given.rules[index]!.after!
    return [...new Set(messageDrift(told, measures).map(({ says, limit, field }) => say("A rule in {name} tells people {value}, but its limit is {limit}. Change the message.", { name: object, value: says, limit: shownValue(measured(field), limit) })))]
      .map((text, at) => line("drift/" + index + "/" + at, text, { tone: "wrong", app, section: "rules", item: after.key, link: say("Open {name}", { name: object }) }))
  })
  const unseen = story.closed.map(({ object: name }, index) => line("closed/" + index, story.released ? say("Something changed in {name}. Your roles don’t open these records, so what changed isn’t shown.", { name })
    : say("Something changes in {name}. Your roles don’t open these records, so what changes isn’t shown. Ask someone who can open them to check it before you publish.", { name }), { tone: story.released ? "quiet" : "wrong" }))
  const concerns = [
    ...(story.released ? [] : unseen),
    ...drifting,
    ...story.concerns.map((text, index) => line("concern/" + index, text, { tone: "wrong" })),
  ]
  const unusable = story.findings.map((item, index) => line("finding/" + index, say("Nobody can use {action} in {name} yet.", { action: item.action, name: item.object }), { tone: "quiet", ...(item.app ? { app: item.app, section: "rules", link: say("Open {name}", { name: item.object }) } : {}) }))
  const listed = story.changes.slice(0, shown).map((text, index) => line("other/" + index, text)), left = story.changes.length - listed.length
  const others = [...(story.released ? unseen : []), ...story.unknown.map((name, index) => line("unknown/" + index, say("Other change: {name}", { name }), { tone: "wrong" })), ...listed]
  const differs = story.differs.flatMap(({ object: name, refused, accepted, waiting, settled }, index): ReviewLine[] => {
    const at = (key: string) => "differs/" + index + "/" + key, counted = (names: string[]) => ({ count: amount(names.length), name, names: joined(names) })
    const lines = [
      ...(refused.length ? [line(at("refused"), say("{count} more in {name} would now be refused: {names}.", counted(refused)), { tone: "wrong" })] : []),
      ...(waiting.length ? [line(at("waiting"), say("Now also waiting in {name}, and would be refused: {names}.", counted(waiting)), { tone: "wrong" })] : []),
      ...(accepted.length ? [line(at("accepted"), say("{count} fewer in {name} would be refused: {names}.", counted(accepted)), { tone: "good" })] : []),
      ...(settled.length ? [line(at("settled"), say("No longer waiting in {name}: {names}.", counted(settled)), { tone: "good" })] : []),
    ]
    return lines.length ? lines : [line(at("other"), say("Read the check again before you publish."), { tone: "wrong" })]
  })
  const parts: ReviewPart[] = [
    { id: "failed", label: story.released ? say("This release could not be compared with the one before it.") : say("This draft could not be compared with what is live."), lines: !story.failed ? [] : [line("failed", story.released ? say("Reload the page. If it still fails, ask the person who maintains the model.") : say("You can’t publish it until the comparison works. Reload the page. If it still fails, ask the person who maintains the model."), { tone: "wrong" })] },
    { id: "access", label: say("Access"), lines: [...persons, ...roles, ...access, ...gaps, ...waitingRoles] },
    { id: "effect", label: say("What it does"), lines: effect },
    { id: "people", label: say("Who it affects"), lines: reach },
    { id: "same", label: say("Access"), lines: steady ? [line("access", say("Nobody gains or loses access."), { tone: "quiet" })] : [] },
    { id: "concerns", label: say("Look at this first"), lines: concerns },
    { id: "unusable", label: say("Not usable yet: no access rule"), lines: unusable },
    { id: "differs", label: say("Not published. The records changed, and the check gives a different result now."), lines: differs },
  ]
  return {
    locale, stops: stopsWork(locale, story), heading: story.released ? say("What changed") : say("What changes"), now: story.released ? say("Before") : say("Now"), next: story.released ? say("From this release") : say("After publishing"), changes, others, more: left > 0 ? say("{count} more under Technical details.", { count: amount(left) }) : "",
    parts: parts.filter(part => part.lines.length),
  }
}
