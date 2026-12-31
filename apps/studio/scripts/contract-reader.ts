export type Token = { kind: "word" | "text" | "number" | "sign"; value: string; line: number; parts: Token[] }
export type Block = { tokens: Token[]; children: Block[]; indent: number }
export type State = "pending" | "failed"
export type Request = {
  file: string; component: string; name: string; kind: "resource" | "mutation"; source: string; line: number
  shown: Set<State>; read: boolean
}

type Sign = "yes" | "no" | "both"
type Mention = { name: string; state: State | "current"; sign: Sign; only?: Request["kind"] | undefined; part?: boolean | undefined }

const mostScanned = 5_000_000
let scanned = 0
let place = ""
const pair: Readonly<Record<string, string>> = { "(": ")", "[": "]", "{": "}" }
const signs = ["===", "!==", "...", "==", "!=", "<=", ">=", "=>", "->", "&&", "||", "??", "?."]
const predicates: Readonly<Record<string, Mention["state"]>> = {
  pending: "pending", pendingMore: "pending", failed: "failed", failedMore: "failed", failure: "failed", failureMore: "failed", current: "current",
}
const cases: Readonly<Record<string, Mention["state"]>> = { Pending: "pending", Failed: "failed", Ok: "current" }
const whole: readonly Mention["state"][] = ["pending", "failed", "current"]
const flip = (sign: Sign, by: Sign): Sign => sign === "both" || by === "both" ? "both" : sign === by ? "yes" : "no"

export function tokenize(source: string, file = "contract"): Token[] {
  const tokens: Token[] = []
  let at = 0
  let line = 1
  const fail = (what: string): never => { throw Error(`${file}:${line}: ${what}`) }
  while (at < source.length) {
    const c = source[at]!
    if (c === "\n") { line++; at++; continue }
    if (/\s/.test(c)) { at++; continue }
    if (source.startsWith("//", at)) {
      while (at < source.length && source[at] !== "\n") at++
      continue
    }
    const start = line
    if (c === "\"" || c === "`") {
      const quote = source.startsWith("\"\"\"", at) ? "\"\"\"" : c
      const parts: Token[] = []
      let value = ""
      at += quote.length
      while (!source.startsWith(quote, at)) {
        if (at >= source.length) fail("a string is not closed")
        if (source[at] === "\\") { value += source.slice(at, at + 2); at += 2; continue }
        if (c === "`" && source.startsWith("${", at)) {
          const from = at + 2
          let depth = 1
          let inner = ""
          for (at = from; depth; at++) {
            const x = source[at]
            if (x === undefined) fail("an expression in a string is not closed")
            if (inner) { if (x === "\\") at++; else if (x === inner) inner = "" }
            else if (x === "\"" || x === "`") inner = x
            else if (x === "{") depth++
            else if (x === "}") depth--
          }
          parts.push(...tokenize(source.slice(from, at - 1), file).map(token => ({ ...token, line: start })))
          value += "${}"
          continue
        }
        if (source[at] === "\n") line++
        value += source[at++]
      }
      at += quote.length
      tokens.push({ kind: "text", value, line: start, parts })
      continue
    }
    const word = /^[\p{L}_$@][\p{L}\p{N}_$]*/u.exec(source.slice(at, at + 200))?.[0]
    const number = /^\d[\d_]*(?:\.\d+)?/.exec(source.slice(at, at + 60))?.[0]
    const value = word ?? number ?? (source.startsWith("/-", at) ? "/-" : signs.find(sign => source.startsWith(sign, at)) ?? c)
    tokens.push({ kind: word ? "word" : number ? "number" : "sign", value, line, parts: [] })
    at += value.length
  }
  return tokens
}

const joined = (token: Token | undefined) => token?.kind === "sign" && ["&&", "||"].includes(token.value)

function bare(tokens: Token[]) {
  const from = tokens.length > 1 && tokens[0]!.value === "case" ? 1 : 0
  return tokens.slice(from, tokens.length > 1 && tokens.at(-1)!.kind === "sign" && tokens.at(-1)!.value === ":" ? -1 : undefined)
}

export function readBlocks(source: string, file = "contract"): Block[] {
  const lines = source.split("\n")
  const root: Block = { tokens: [], children: [], indent: -1 }
  const open = [root]
  const closers: string[] = []
  let block: Block | undefined
  let last = 0
  for (const token of tokenize(source, file)) {
    if (!block || (token.line !== last && !closers.length && !joined(block.tokens.at(-1)))) {
      const indent = lines[token.line - 1]!.search(/\S/)
      while (open.at(-1)!.indent >= indent) open.pop()
      block = { tokens: [], children: [], indent }
      open.at(-1)!.children.push(block)
      open.push(block)
    }
    block.tokens.push(token)
    last = token.line + (token.kind === "text" ? token.value.split("\n").length - 1 : 0)
    if (token.kind !== "sign") continue
    if (pair[token.value]) closers.push(pair[token.value]!)
    else if (Object.values(pair).includes(token.value) && closers.pop() !== token.value) throw Error(`${file}:${token.line}: unbalanced ${token.value}`)
  }
  if (closers.length) throw Error(`${file}: ${closers.at(-1)} is missing`)
  const keep = (blocks: Block[]): Block[] => blocks.filter(item => item.tokens[0]!.value !== "/-").map(item => ({ ...item, tokens: bare(item.tokens), children: keep(item.children) }))
  return keep(root.children)
}

export const flatten = (tokens: readonly Token[]): Token[] => tokens.flatMap(token => [token, ...flatten(token.parts)])
export const every = (blocks: readonly Block[]): Block[] => blocks.flatMap(block => [block, ...every(block.children)])
const head = (block: Block) => block.tokens[0]?.value ?? ""

export function closing(tokens: readonly Token[], open: number) {
  let depth = 0
  for (let i = open; i < tokens.length; i++) {
    if (tokens[i]!.kind !== "sign") continue
    if (pair[tokens[i]!.value]) depth++
    else if (Object.values(pair).includes(tokens[i]!.value) && !--depth) return i
  }
  throw Error("Unbalanced tokens")
}

function count(steps: number) {
  scanned += steps
  if (scanned > mostScanned) throw Error(place + ": could not decide, the conditions in this component are too large to follow")
}

function past(tokens: readonly Token[], from: number) {
  const end = closing(tokens, from)
  count(end - from)
  return end
}

const numeric = (tokens: readonly Token[]) => tokens.length === 1 && tokens[0]!.kind === "number"
const literal = (tokens: readonly Token[]) => tokens.length === 1 && !tokens[0]!.parts.length && (tokens[0]!.kind !== "word" || truth(tokens) !== undefined) ? tokens[0]!.kind + tokens[0]!.value : undefined
const truth = (tokens: readonly Token[]) => tokens.length === 1 && tokens[0]!.kind === "word" && ["true", "false"].includes(tokens[0]!.value) ? tokens[0]!.value === "true" : undefined

function blank(tokens: readonly Token[], zero = true): boolean {
  const [first] = tokens
  if (!first) return true
  if (first.value === "(" && first.kind === "sign" && past(tokens, 0) === tokens.length - 1) return blank(tokens.slice(1, -1), zero)
  if (tokens.length === 1) return first.kind === "text" ? !first.value && !first.parts.length : first.value === "none" || (zero && first.value === "0")
  return ["[]", "empty()"].includes(tokens.map(token => token.kind === "text" ? "text" : token.value).join(""))
}

function outcomes(tokens: readonly Token[], from: number) {
  let at = -1
  let left = 0
  for (let i = from; i < tokens.length && at < 0; i++) {
    count(1)
    const { kind, value } = tokens[i]!
    if (kind !== "sign") continue
    if (value === "?") at = i
    else if (value === "=" || value === "," || value === ":") return
    else if (pair[value]) i = past(tokens, i)
    else if (Object.values(pair).includes(value)) left++
  }
  if (at < 0) return
  let depth = 0
  let middle = -1
  let end = at + 1
  for (; end < tokens.length; end++) {
    count(1)
    const { kind, value } = tokens[end]!
    if (kind === "word" && tokens[end + 1]?.value === "=") break
    if (kind !== "sign") continue
    if (value === "," || Object.values(pair).includes(value)) break
    if (value === "?") depth++
    else if (value === ":" && depth-- === 0) { if (middle >= 0) break; middle = end; depth = 0 }
    else if (pair[value]) end = past(tokens, end)
  }
  return middle < 0 ? { at, left, yes: [], no: [] } : { at, left, yes: tokens.slice(at + 1, middle), no: tokens.slice(middle + 1, end) }
}

function restsAt(tokens: readonly Token[], name: string, rest: "Ok" | "Idle"): readonly Token[] {
  const arms = outcomes(tokens, 0)
  if (!arms) return tokens
  const [subject, is, state] = tokens
  return restsAt(arms.at === 3 && subject?.value === name && is?.value === "is" && state?.value === rest ? arms.yes : arms.no, name, rest)
}

function onlyFor(body: readonly Token[], ok: readonly Token[] | undefined, idle: readonly Token[] | undefined): Request["kind"] | "both" | undefined {
  const own = literal(body)
  const [read, write] = [ok, idle].map(rest => own === undefined || !rest || own !== literal(rest))
  return read && write ? "both" : read ? "resource" : write ? "mutation" : undefined
}

function armsOf(tokens: readonly Token[]) {
  const arms: { head: Token; from: number; body: number }[] = []
  let start: number | undefined
  for (let i = 0; i < tokens.length; i++) {
    const { kind, value } = tokens[i]!
    if (value === "=>" && kind === "sign" && start !== undefined) arms.push({ head: tokens[start]!, from: start, body: i + 1 })
    if (kind !== "text" && (value === "," || value === "case" || value === "=>")) { start = undefined; continue }
    if (tokens[i + 1]?.value === "=>" || tokens[i + 1]?.value === "(") start = i
    if (kind === "sign" && pair[value]) i = past(tokens, i)
  }
  return arms.map(({ head, body }, i) => {
    let end = arms[i + 1]?.from ?? tokens.length
    while (end > body && tokens[end - 1]!.kind !== "text" && [",", "case"].includes(tokens[end - 1]!.value)) end--
    return { head, body: tokens.slice(body, end) }
  })
}

function armOf(block: Block) {
  const at = block.tokens.findIndex(token => token.kind === "sign" && (token.value === "=>" || token.value === ":"))
  const inline = at < 0 ? [] : block.tokens.slice(at + 1)
  return { head: block.tokens[0]!, body: inline.length || block.children.length !== 1 ? [...inline, ...block.children.flatMap(child => child.tokens)] : block.children[0]!.tokens }
}

function mentions(tokens: readonly Token[], children: readonly Block[], otherwise: boolean, derived: ReadonlyMap<string, readonly Mention[]>): Mention[] {
  const found: Mention[] = []
  const turned: boolean[] = []
  const passed: boolean[] = []
  tokens.forEach((token, i) => {
    count(1)
    found.push(...mentions(token.parts, [], false, derived))
    const before = tokens[i - 1]?.value
    const denied = before === "!" || before === "not"
    if (token.kind === "sign") {
      if (pair[token.value]) {
        turned.push(denied)
        passed.push(token.value === "(" && tokens[i - 1]?.kind === "word" && /^\p{Lu}/u.test(before!))
      } else if (Object.values(pair).includes(token.value)) { turned.pop(); passed.pop() }
      return
    }
    if (token.kind !== "word" || before === "." || before === "?.") return
    const odd = (list: readonly boolean[]) => list.filter(Boolean).length % 2 === 1
    const wrong = odd(turned)
    const open = otherwise || passed.includes(true)
    const add = (name: string, state: Mention["state"], own: Sign, reversed: boolean, end: number, only?: Request["kind"], joined?: boolean) => {
      const part = joined || (state === "current" && [tokens[end]?.value, tokens[i - (denied ? 2 : 1)]?.value].some(value => value === "and" || value === "&&"))
      const arms = outcomes(tokens, end)
      const outer = arms ? turned.length - arms.left : 0
      const plain = flip(own, odd(turned.slice(outer)) !== reversed ? "no" : "yes")
      const first = (plain === "yes") === (state !== "current")
      const drawn = arms && plain !== "both" && (first ? arms.yes : arms.no)
      const other = arms && (first ? arms.no : arms.yes)
      if (!drawn || !other) found.push({ name, state, sign: arms || (open && !(part && plain === "yes" && !passed.includes(true))) ? "both" : plain, only, part })
      else if (truth(drawn) !== undefined) {
        const by = onlyFor(drawn, restsAt(other, name, "Ok"), restsAt(state === "current" ? drawn : other, name, "Idle"))
        if (by) found.push({ name, state, only: by === "both" ? only : by, sign: open ? "both" : (truth(drawn) === (state !== "current")) !== odd(turned.slice(0, outer)) ? "yes" : "no" })
      }
      else if (!blank(drawn, !numeric(other) && !other.some(token => token.kind === "sign" && token.value === "?"))) found.push({ name, state, sign: "both", only })
    }
    const next = tokens[i + 1]?.value
    const target = tokens[i + 2]
    if (Object.hasOwn(predicates, token.value) && next === "(" && target?.kind === "word") {
      add(target.value, predicates[token.value]!, "yes", denied, past(tokens, i + 1) + 1)
    } else if (next === "is" && target && Object.hasOwn(cases, target.value)) {
      add(token.value, cases[target.value]!, "yes", denied, i + 3)
    } else if (before === "match") {
      const arms = next === "{" ? armsOf(tokens.slice(i + 2, past(tokens, i + 1))) : children.map(armOf)
      const named = arms.filter(arm => arm.head.kind === "word" && Object.hasOwn(cases, arm.head.value)).map(arm => ({ state: cases[arm.head.value]!, body: arm.body }))
      const request = named.length > 0 || arms.some(arm => arm.head.value === "Idle")
      const rest = !request ? [] : arms.flatMap(arm => arm.head.value === "_" ? whole.filter(state => !named.some(item => item.state === state)).map(state => ({ state, body: arm.body })) : [])
      const zero = arms.some(arm => !numeric(arm.body))
      const ok = [...named, ...rest].find(arm => arm.state === "current")?.body
      const idle = arms.find(arm => arm.head.value === "Idle")?.body ?? arms.find(arm => arm.head.value === "_")?.body ?? ok
      const turn = wrong !== ["!", "not"].includes(tokens[i - 2]?.value ?? "")
      for (const { state, body } of [...named, ...rest]) {
        const by = onlyFor(body, ok, idle)
        if (state === "current" || blank(body, zero) || !by) continue
        found.push({ name: token.value, state, only: by === "both" ? undefined : by, sign: open ? "both" : (truth(body) === false) !== turn ? "no" : "yes" })
      }
      if (!request) for (const mention of derived.get(token.value) ?? []) found.push({ ...mention, sign: "both" })
    } else if (next !== "=") {
      for (const mention of derived.get(token.value) ?? []) add(mention.name, mention.state, mention.sign, denied, i + 1, mention.only, mention.part)
    }
  })
  return [...new Map(found.map(item => [[item.name, item.state, item.sign, item.only, item.part].join(), item])).values()]
}

function shownBy(blocks: readonly Block[], derived: ReadonlyMap<string, readonly Mention[]>): Mention[] {
  return blocks.flatMap((block, i) => {
    let otherwise = false
    if (["if", "elif", "else"].includes(head(block))) for (let j = i + 1; j < blocks.length; j++) {
      const next = blocks[j]!
      if (head(next) === "else" && next.tokens[1]?.value !== "if") { otherwise = true; break }
      if (head(next) !== "elif" && head(next) !== "else") break
    }
    return [...mentions(block.tokens, block.children, otherwise, derived), ...shownBy(block.children, derived)]
  })
}

function derivedMentions(component: Block) {
  const derived = new Map<string, readonly Mention[]>()
  const rules = component.children.filter(block => head(block) === "derive" && block.tokens[1])
  const byName = new Map(rules.map(block => [block.tokens[1]!.value, block]))
  const settle = (block: Block) => {
    const name = block.tokens[1]!.value
    if (derived.has(name)) return
    derived.set(name, [])
    const words = every([block]).flatMap(item => flatten(item.tokens))
    for (const [i, token] of words.entries()) {
      const needed = token.kind === "word" && ![".", "?."].includes(words[i - 1]?.value ?? "") ? byName.get(token.value) : undefined
      if (needed) settle(needed)
    }
    derived.set(name, mentions(block.tokens.slice(3), block.children, false, derived))
  }
  rules.forEach(settle)
  return derived
}

const isElse = (block: Block) => head(block) === "elif" || head(block) === "else"
function chainAt(blocks: readonly Block[], at: number): Block[] {
  let end = at + 1
  while (blocks[end] && isElse(blocks[end]!)) end++
  return blocks.slice(at, end)
}

export function choices(blocks: readonly Block[]): Block[][] {
  return blocks.flatMap((block, i) => [
    ...(isElse(block) ? [] : [head(block) === "if" ? chainAt(blocks, i) : head(block) === "match" || head(block) === "enum" ? [block, ...block.children] : [block]]),
    ...choices(block.children),
  ])
}

function sourceOf(tokens: readonly Token[]) {
  const open = tokens.findIndex(token => token.value === "(")
  const from = tokens.findIndex(token => token.value === "=") + 1
  return from && open > from ? tokens.slice(from, open).map(token => token.value).join("") : ""
}

function commanded(tokens: readonly Token[], at: number) {
  let i = at - 1
  while (tokens[i]?.value === "," && tokens[i - 1]?.kind === "word") i -= 2
  return ["refresh", "refreshes", "retry", "more", "forget"].includes(tokens[i]?.value ?? "")
}

export function readRequests(source: string, file: string): Request[] {
  return readBlocks(source, file).flatMap(component => {
    const declared = component.children.filter(block => ["resource", "mutation"].includes(head(block)) && block.tokens[1]?.kind === "word" &&
      (head(block) === "mutation" || ["=", "as"].includes(block.tokens[2]?.value ?? "")))
    if (!declared.length) return []
    scanned = 0
    place = `${file}:${component.tokens[0]!.line}`
    const derived = derivedMentions(component)
    const shown = shownBy(component.children.filter(block => head(block) === "view"), derived)
    return declared.map(block => {
      const name = block.tokens[1]!.value
      const states = new Set<State>()
      for (const mention of shown) if (mention.name === name && (!mention.only || mention.only === head(block))) {
        if (mention.state === "current" ? mention.sign !== "yes" : mention.sign !== "no") states.add(mention.state === "failed" ? "failed" : "pending")
      }
      if ([block, ...block.children].some(({ tokens }) => tokens.some((token, i) => token.kind === "word" && token.value === "on" && tokens[i + 1]?.value === "failed"))) states.add("failed")
      const uses = component.children.filter(child => child !== block).flatMap(child => every([child])).flatMap(child => {
        const tokens = flatten(child.tokens)
        return tokens.filter((token, i) => token.kind === "word" && token.value === name && tokens[i - 1]?.value !== "." &&
          tokens[i + 1]?.value !== "=" && (tokens[i + 1]?.value !== "is" || (tokens[i + 2]?.value === "Ok" && tokens[i + 3]?.value === "(")) && !commanded(tokens, i) &&
          !(tokens[i - 1]?.value === "(" && Object.hasOwn(predicates, tokens[i - 2]?.value ?? "")))
      })
      return { file, component: component.tokens[1]?.value ?? "", name, kind: head(block) as Request["kind"], source: sourceOf(block.tokens),
        line: block.tokens[0]!.line, shown: states, read: uses.length > 0 }
    })
  })
}
