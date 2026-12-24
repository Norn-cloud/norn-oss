import { directoryLookup, words, type DirectoryRow } from "./lookup.ts"
import { intentRuns, reviewChoices } from "./review.ts"

export type IntentAction = { id: string; phrases: readonly string[]; required?: readonly ("amount" | "date" | "site")[] }
type Token = { kind:"action" | "mention" | "amount" | "date" | "tag" | "site"; start:number; end:number; value:string }

function amount(raw: string) {
  const [whole, fraction = ""] = raw.replace(/[,k]/gi, "").split(".")
  const digits = whole + fraction
  const decimals = fraction.length - (/k$/i.test(raw) ? 3 : 0)
  return (decimals <= 0 ? digits + "0".repeat(-decimals) :
    digits.slice(0,-decimals) + "." + digits.slice(-decimals).replace(/0+$/, "")).replace(/\.$/, "")
}

export function parseIntent(text: string, actions: readonly IntentAction[]) {
  if (text.length > 750) throw Error("Message too long")
  const tokens: Token[] = []
  const names: string[] = []
  const parts: string[] = []
  const pattern = /(?<![\p{L}\p{N}_])(?:[@#][\p{L}\p{M}\p{N}_.-]*|\d{4}-\d{2}-\d{2}|today|tomorrow|next weekend|[\p{L}\p{M}]+\s+site|\d+(?:,\d{3})*(?:\.\d+)?k?|[\p{L}\p{M}\p{N}_-]+)(?![\p{L}\p{N}_])/giu
  const matches = [...text.matchAll(pattern)]
  let invalid = /(?:^|\s)[−+-]\s*\d/u.test(text)
  let context = false
  for (let i = 0; i < matches.length; i++) {
    const match = matches[i]!
    const start = match.index
    const raw = match[0]
    let end = start + raw.length
    let value = words(raw)
    let kind: Token["kind"]
    if (raw.startsWith("@")) kind = "mention"
    else if (raw.startsWith("#")) kind = "tag"
    else if (/^\d{4}-/.test(raw)) {
      kind = "date"
      const instant = Date.parse(raw)
      if (!Number.isFinite(instant) || new Date(instant).toISOString().slice(0,10) !== raw) invalid = true
      value = raw
    } else if (["today","tomorrow","next weekend"].includes(value)) kind = "date"
    else if (/ site$/.test(value)) kind = "site"
    else if (/^\d[\d,.]*k?$/i.test(raw)) {
      kind = "amount"
      if (/[−+-]$/.test(text.slice(0,start))) invalid = true
      value = amount(raw)
    } else {
      const found = actions.flatMap(action => action.phrases.flatMap(phrase => {
        const name = words(phrase)
        const count = name.split(" ").length
        const part = matches.slice(i, i + count)
        return name && part.length === count && words(part.map(m => m[0]).join(" ")) === name
          ? [{id:action.id, count}] : []
      })).sort((a,b) => b.count - a.count)
      if (!found.length) {
        if (value === "for" && names.length && / site$/i.test(matches[i + 1]?.[0] ?? "")) context = true
        if (!context && !["for","the","at","to","on","in","a","and"].includes(value)) names.push(value)
        continue
      }
      const best = found[0]!
      if (found.some(x => x.count === best.count && x.id !== best.id)) invalid = true
      kind = "action"
      value = best.id
      i += best.count - 1
      end = matches[i]!.index + matches[i]![0].length
    }
    tokens.push({kind,start,end,value})
    if (kind !== "action" && kind !== "date") parts.push(value)
  }
  const mentions = tokens.filter(t => t.kind === "mention")
  const action = actions.find(a => tokens.some(t => t.kind === "action" && t.value === a.id))
  const conflict = invalid || ["action","mention","amount","date","site"].some(kind => tokens.filter(t => t.kind === kind).length > 1)
  const missing = action?.required?.filter(kind => !tokens.some(t => t.kind === kind)) ?? []
  const query = [...(mentions.length ? [] : names), ...parts].join(" ").trim()
  const runs = intentRuns(text, tokens.map(({kind,start,end}) => ({
    role:kind === "mention" && mentions.length === 1 ? "choice" : "intent", start, end,
  })))
  return {text, tokens, action:action?.id ?? "", query, runs, conflict, missing}
}

type Draft = ReturnType<typeof parseIntent>

export function intentPreview(draft: Draft, rows: readonly DirectoryRow[]) {
  return previewMatches(draft, directoryLookup(rows, draft.query))
}

export function previewMatches(draft:Draft, ordered:readonly DirectoryRow[]) {
  const matches = draft.conflict ? [] : [...ordered]
  const choices = reviewChoices({kind:"collection"}, matches.map(row => ({id:row.id,title:row.title,detail:row.subtitle})))
  const prompt = draft.conflict ? "Clarify the message" : draft.missing.length ? "Add " + draft.missing.join(", ") :
    !matches.length ? "No matching records" : matches.length > 1 ? "Choose a record" : "Review the match"
  return {runs:draft.runs, choices, prompt, matches}
}

type Candidate = { draft: Draft; row: DirectoryRow; key: string }
type Routed = {matches:DirectoryRow[]; prompt?:string; suggestion?:string}

export type ComposerBinding<Preview, Receipt, Result extends Routed = Routed> = {
  actions: readonly IntentAction[]
  lookup?: (query:string) => Promise<readonly DirectoryRow[]>
  route?: (draft:Draft, actions:readonly IntentAction[], rows:readonly DirectoryRow[],
    signal:AbortSignal, attachment?:string) => Promise<Result>
  reread: (row:DirectoryRow, action:string) => Promise<DirectoryRow | undefined>
  preflight: (candidate:Candidate) => Promise<Preview>
  submit: (candidate:Candidate, preview:Preview) => Promise<Receipt>
}

export function intentComposer<P, R, Result extends Routed = Routed>(binding: ComposerBinding<P,R,Result>, paint: (view:ReturnType<typeof intentPreview>) => void,
  debounce = 180) {
  let generation = 0
  let pending:AbortController | undefined
  let directory:readonly DirectoryRow[] = []
  let timer: ReturnType<typeof setTimeout> | undefined
  let draft = parseIntent("", binding.actions)
  let matches: DirectoryRow[] = []
  let choice: Candidate | undefined
  let checked: {candidate:Candidate; preview:P} | undefined
  function reset() {
    generation++
    pending?.abort()
    pending = undefined
    clearTimeout(timer)
    choice = checked = undefined
    matches = []
  }
  function edit(text:string, local?:readonly DirectoryRow[]) {
    reset()
    directory = local ?? []
    draft = parseIntent(text, binding.actions)
    const current = generation
    const display = (rows:readonly DirectoryRow[]) => {
      if (current !== generation) return
      const view = intentPreview(draft, rows)
      matches = view.matches
      paint(view)
    }
    display(directory)
    const lookup = binding.lookup
    if (local || binding.route || !lookup || !text.trim() || draft.conflict) return
    timer = setTimeout(async () => {
      try { display(await lookup(draft.query)) }
      catch { display([]) }
    }, debounce)
  }
  async function resolve(attachment?:string) {
    if (!binding.route || (!draft.text.trim() && !attachment)) return
    reset()
    const current = generation
    pending = new AbortController()
    try {
      const result = await binding.route(draft,binding.actions,directory,pending.signal,attachment)
      if (current !== generation) return
      const view = previewMatches(draft,result.matches)
      matches = view.matches
      paint({...view,prompt:result.prompt ?? view.prompt})
      return result
    } catch (error) {
      if (current !== generation) return
      directory = []
      paint(intentPreview(draft,[]))
      throw error
    }
  }
  function choose(id:string) {
    const row = matches.find(item => item.id === id)
    if (!row || !draft.action || draft.missing.length || draft.conflict) throw Error("Incomplete choice")
    if (choice?.row === row) return
    generation++
    pending?.abort()
    clearTimeout(timer)
    choice = {row, draft, key:crypto.randomUUID()}
    checked = undefined
    return selected().then(() => true,() => false)
  }
  async function selected() {
    const candidate = choice
    if (!candidate) throw Error("Select a record")
    const {row, draft} = candidate
    const fresh = await binding.reread(row,draft.action).catch(() => undefined)
    if (choice !== candidate) throw Error("Draft changed")
    if (!fresh || fresh.type !== row.type || fresh.id !== row.id || fresh.version !== row.version ||
      !directoryLookup([fresh], draft.query).length) {
      reset()
      directory = []
      paint(intentPreview(draft, []))
      throw Error("Choice unavailable")
    }
    return candidate
  }
  async function preflight() {
    const candidate = await selected()
    if (choice !== candidate) throw Error("Draft changed")
    checked = undefined
    const preview = await binding.preflight(candidate)
    if (choice !== candidate) throw Error("Draft changed")
    checked = {candidate, preview}
    return preview
  }
  async function submit() {
    const review = checked
    if (!review) throw Error("Review before sending")
    const candidate = await selected()
    if (checked !== review || review.candidate !== candidate) throw Error("Draft changed")
    const receipt = await binding.submit(candidate, review.preview)
    if (choice !== candidate) throw Error("Draft changed")
    return receipt
  }
  function close() {
    reset()
    directory = []
    draft = parseIntent("",binding.actions)
  }
  return {edit, resolve, choose, preflight, submit, close}
}
