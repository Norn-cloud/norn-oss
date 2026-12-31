import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs"
import { dirname, join, relative, resolve } from "node:path"
import type { Expression, Node } from "oxc-parser"
import { resolveBase } from "./check-ui-lint.ts"
import { choices, closing, every, flatten, readBlocks, readRequests, tokenize, type Token } from "./contract-reader.ts"
import { nativeCli } from "./native-cli.ts"
import { forEachChild, parseSource, stringLiteral } from "./source-ast.ts"

const requestRules = ["read_without_loading", "read_without_failure", "read_never_shown", "write_without_pending", "write_without_failure"] as const
const textRules = ["refusal_dropped", "person_id"] as const
const modelRules = ["refusal_without_label", "action_without_label", "stage_without_label", "copied_stages", "business_threshold"] as const
const rules = [...requestRules, ...textRules, ...modelRules]
type Rule = typeof rules[number]
type Finding = { rule: Rule; file: string; at: string }
type Counts = Partial<Record<Rule, Record<string, number>>>
type Budget = { format: "norn-screen-states/1"; counts: Counts }
type Json = Record<string, unknown>
type Model = { stages: { owner: string; values: Set<string> }[]; numbers: Set<string>; unlabelled: Finding[] }

const record = (value: unknown): value is Json => !!value && typeof value === "object" && !Array.isArray(value)
const list = (value: unknown): unknown[] => Array.isArray(value) ? value : []
const records = (value: unknown) => list(value).filter(record)
const personId = /^(?:user|person|agent):[\w.@-]+$/
const notAFeed = /^(?:check|verify|sweep)-|\.test\.ts$|\.d\.ts$/
const orders = ["<", "<=", ">", ">=", "==", "===", "!=", "!=="]

function specExemptions(path: string) {
  const tokens = tokenize(readFileSync(path, "utf8"), path)
  const names: string[] = []
  tokens.forEach((token, i) => {
    if (token.value !== "ScreenExemption" || tokens[i + 1]?.value !== "(") return
    const open = closing(tokens, i + 1) + 1
    const body = tokens.slice(open, closing(tokens, open))
    const at = body.findIndex((item, j) => item.value === "bindings" && body[j + 1]?.value === "=")
    if (at < 0) throw Error(`${path}: a ScreenExemption has no bindings`)
    names.push(...body.slice(at + 2, closing(body, at + 2)).filter(item => item.kind === "text").map(item => item.value))
  })
  return names
}

function parse(path: string) {
  return parseSource(readFileSync(path, "utf8"), "Invalid TypeScript in " + path)
}

function walk(node: Node, visit: (node: Node) => void) {
  visit(node)
  forEachChild(node, child => walk(child, visit))
}

function localBindings(path: string) {
  const names = new Map<string, Set<string>>()
  walk(parse(path).program, node => {
    if (node.type !== "ObjectExpression") return
    const field = (name: string) => {
      const found = node.properties.find(item => item.type === "Property" && item.key.type === "Identifier" && item.key.name === name)
      return found?.type === "Property" && stringLiteral(found.value) ? found.value.value : undefined
    }
    const name = field("name")
    const effect = field("effect")
    if (name && effect) names.set(name, (names.get(name) ?? new Set()).add(effect))
  })
  return [...names].filter(([, effects]) => effects.size === 1 && effects.has("local")).map(([name]) => name)
}

function readModel(path: string): Model {
  const raw = statSync(path).isDirectory() ? compile(path) : readFileSync(path, "utf8")
  const artifacts: unknown = JSON.parse(raw)
  if (!Array.isArray(artifacts) || !artifacts.length) throw Error(path + " is not a compiled model")
  const labels = new Set<string>()
  const needs = new Map<string, Rule>()
  const stages: Model["stages"] = []
  const numbers = new Set<string>()
  for (const { payload } of records(artifacts)) {
    if (!record(payload)) continue
    for (const { target, label } of records(payload.entries)) if (record(target) && record(label) && Object.keys(label).length) {
      if (target.kind === "refusal") labels.add("refusal:" + target.code)
      if (target.kind === "action") labels.add("action:" + target.actionId)
      if (target.kind === "enumValue") labels.add(`stage:${target.objectType}.${target.property}=${target.value}`)
    }
    const ext = record(payload.extensions) ? payload.extensions["norn.v2/1.0.0"] : undefined
    if (!record(ext)) continue
    for (const refusal of records(ext.refusals)) needs.set("refusal:" + refusal.code, "refusal_without_label")
    if (record(ext.action) && record(ext.action.contract)) needs.set("action:" + ext.action.contract.actionId, "action_without_label")
    if (!record(ext.object) || !record(ext.object.properties)) continue
    const governed = new Set(records(record(payload.objectType) ? payload.objectType.lifecycles : []).map(item => item.property))
    for (const [name, property] of Object.entries(ext.object.properties)) {
      const type = record(property) && record(property.type) ? property.type : {}
      const inner = type.kind === "option" && record(type.inner) ? type.inner : type
      if (["int", "decimal", "quantity"].includes(String(inner.kind))) numbers.add(name)
      if (inner.kind !== "enum" || !(governed.has(name) || ["stage", "status", "state"].includes(name))) continue
      const owner = ext.object.name + "." + name
      const values = new Set(list(inner.values).map(String))
      stages.push({ owner, values })
      for (const value of values) needs.set(`stage:${owner}=${value}`, "stage_without_label")
    }
  }
  const unlabelled = [...needs].filter(([id]) => !labels.has(id)).map(([id, rule]): Finding =>
    ({ rule, file: "model:" + id.slice(id.indexOf(":") + 1).split(".")[0], at: id }))
  return { stages, numbers, unlabelled }
}

function compile(path: string) {
  const cli = nativeCli()
  const result = Bun.spawnSync([cli, "compile", "."], { cwd: path, timeout: 60000, stdout: "pipe", stderr: "pipe" })
  if (result.exitCode !== 0) throw Error(`${cli} compile failed with ${result.exitCode}: ` + result.stderr.toString().trim().slice(-300))
  return result.stdout.toString()
}

function copied(values: string[], model: Model) {
  const distinct = new Set(values)
  return model.stages.find(stage => [...distinct].filter(value => stage.values.has(value)).length >= 3)?.owner
}

function argumentsOf(tokens: readonly Token[]) {
  const found = new Map<string, Token[]>()
  let current: Token[] | undefined
  for (let i = 0; i < tokens.length; i++) {
    const token = tokens[i]!
    if (token.kind === "word" && tokens[i + 1]?.value === "=") { found.set(token.value, current = []); i++; continue }
    const end = ["(", "[", "{"].includes(token.value) && token.kind === "sign" ? closing(tokens, i) : i
    if (token.value === ",") current = undefined
    current?.push(...tokens.slice(i, end + 1))
    i = end
  }
  return found
}

function contractFindings(source: string, file: string, exempt: ReadonlySet<string>, model: Model | undefined): Finding[] {
  const found: Finding[] = []
  const add = (rule: Rule, line: number, what: string) => found.push({ rule, file, at: `${file}:${line} ${what}` })
  for (const request of readRequests(source, file)) {
    if (exempt.has(request.source)) continue
    const what = request.component + "." + request.name
    const read = request.kind === "resource"
    if (!request.shown.has("pending")) add(read ? "read_without_loading" : "write_without_pending", request.line, what)
    if (!request.shown.has("failed")) add(read ? "read_without_failure" : "write_without_failure", request.line, what)
    if (read && !request.read) add("read_never_shown", request.line, what)
  }
  for (const block of every(readBlocks(source, file))) {
    const tokens = flatten(block.tokens)
    tokens.forEach((token, i) => {
      const next = tokens[i + 1]
      if (token.kind === "text" && personId.test(token.value)) add("person_id", token.line, token.value)
      if (token.kind === "word" && /^\p{Lu}/u.test(token.value) && next?.value === "(") {
        const args = argumentsOf(tokens.slice(i + 2, closing(tokens, i + 1)))
        const code = args.get("code")
        const given = [args.get("status"), args.get("reason") ?? args.get("message")]
        if (code?.length === 1 && code[0]!.kind === "text" && !code[0]!.value && given.some(value => value?.some(item => item.kind === "word" && item.value !== "t")))
          add("refusal_dropped", token.line, token.value + " is given no code")
      }
      if (!model || token.kind !== "sign" || !orders.includes(token.value)) return
      const field = (at: number) => tokens[at]?.kind === "word" && tokens[at - 1]?.value === "." && model.numbers.has(tokens[at]!.value) ? tokens[at]!.value : undefined
      let end = i + 1
      while (tokens[end + 1]?.value === "." && tokens[end + 2]?.kind === "word") end += 2
      for (const [name, limit, reversed] of [[field(i - 1), next?.value === "-" ? tokens[i + 2] : next, false], [field(end), tokens[i - 1], true]] as const)
        if (name && limit?.kind === "number" && ![0, 1].includes(Number(limit.value.replaceAll("_", "")))) add("business_threshold", token.line, reversed ? `${limit.value} ${token.value} ${name}` : `${name} ${token.value} ${next?.value === "-" ? "-" : ""}${limit.value}`)
    })
  }
  if (model) for (const group of choices(readBlocks(source, file))) {
    const compared = group.map(block => {
      const tokens = flatten(block.tokens)
      return tokens.filter((token, i) => token.kind === "text" && (["==", "!="].includes(tokens[i + 1]?.value ?? "") || (i ? ["==", "!=", "case", "[", "{", "|", ",", "=", "*", "<"].includes(tokens[i - 1]!.value) : group.length > 1))).map(token => token.value)
    })
    const lists = [compared.flat(), ...compared]
    const at = lists.findIndex(values => copied(values, model))
    if (at >= 0) add("copied_stages", group[Math.max(at - 1, 0)]!.tokens[0]!.line, copied(lists[at]!, model)!)
  }
  return found
}

function plain(node: Expression): Expression {
  if (node.type === "ParenthesizedExpression" || node.type === "ChainExpression") return plain(node.expression)
  if (node.type === "UnaryExpression" && (node.operator === "+" || node.operator === "-")) return plain(node.argument)
  const [only] = node.type === "CallExpression" && node.callee.type === "Identifier" && ["Number", "BigInt"].includes(node.callee.name) ? node.arguments : []
  return only && only.type !== "SpreadElement" ? plain(only) : node
}

function scriptFindings(path: string, file: string, model: Model | undefined): Finding[] {
  const found: Finding[] = []
  const source = parse(path)
  const code = readFileSync(path, "utf8")
  const add = (rule: Rule, node: Node, what: string) => found.push({ rule, file, at: `${file}:${code.slice(0, node.start).split("\n").length} ${what}` })
  const given: { names: string[]; from: Set<string>; start: number }[] = []
  const namesIn = (node: Node) => {
    const names: string[] = []
    walk(node, item => { if (item.type === "Identifier") names.push(item.name) })
    return names
  }
  walk(source.program, node => {
    if (node.type === "VariableDeclarator" && node.init) given.push({ names: namesIn(node.id), from: new Set(namesIn(node.init)), start: node.start })
    if (node.type === "AssignmentExpression" && node.left.type === "Identifier") given.push({ names: [node.left.name], from: new Set(namesIn(node.right)), start: node.start })
  })
  given.sort((a, b) => a.start - b.start)
  walk(source.program, node => {
    if (stringLiteral(node) && personId.test(node.value)) add("person_id", node, node.value)
    if (node.type === "IfStatement") {
      const answers = new Set<string>()
      walk(node.test, item => {
        if (item.type !== "UnaryExpression" || item.operator !== "!") return
        const target = plain(item.argument)
        if (target.type === "MemberExpression" && !target.computed && target.property.type === "Identifier" && target.property.name === "ok" && target.object.type === "Identifier")
          answers.add(target.object.name)
      })
      const before = given.filter(item => item.start < node.start)
      const first = before.findLastIndex(item => item.names.some(name => answers.has(name)))
      const read = new Set(answers)
      for (const item of before.slice(first + 1)) if ([...read].some(name => item.from.has(name))) for (const name of item.names) read.add(name)
      let leaves = false
      let explains = false
      const keys = new Set<Node>()
      walk(node.consequent, item => {
        if (item.type === "Property" && !item.computed && !item.shorthand) keys.add(item.key)
        if (item.type === "ThrowStatement" || item.type === "ReturnStatement") leaves = true
        if (item.type === "Identifier" && !keys.has(item) && (read.has(item.name) || ["code", "reason", "message", "refusal", "status"].includes(item.name))) explains = true
      })
      if (answers.size && leaves && !explains) add("refusal_dropped", node, "the failed answer is not read")
    }
    if (!model) return
    const names = node.type === "ArrayExpression" ? node.elements.map(item => stringLiteral(item) ? item.value : "")
      : node.type === "ObjectExpression" ? node.properties.map(item => item.type !== "Property" ? "" : item.key.type === "Identifier" && !item.computed ? item.key.name : stringLiteral(item.key) ? item.key.value : "")
      : node.type === "TSUnionType" ? node.types.map(item => item.type === "TSLiteralType" && stringLiteral(item.literal) ? item.literal.value : "")
      : []
    if (node.type === "SwitchStatement") names.push(...node.cases.map(item => item.test && stringLiteral(item.test) ? item.test.value : ""))
    if (node.type === "ArrayExpression") names.push(...node.elements.flatMap(item => item?.type === "ArrayExpression" && stringLiteral(item.elements[0]) ? [item.elements[0].value] : []))
    const rows = new Map<string, string[]>()
    if (node.type === "ArrayExpression") for (const item of node.elements) if (item?.type === "ObjectExpression") for (const part of item.properties)
      if (part.type === "Property" && part.key.type === "Identifier" && stringLiteral(part.value)) rows.set(part.key.name, [...rows.get(part.key.name) ?? [], part.value.value])
    const owner = [names, ...rows.values()].map(values => copied(values, model)).find(Boolean)
    if (owner) add("copied_stages", node, owner)
    if (node.type !== "BinaryExpression" || !orders.includes(node.operator) || node.left.type === "PrivateIdentifier") return
    for (const [value, limit] of [[node.left, node.right], [node.right, node.left]] as const) {
      const field = plain(value)
      const number = plain(limit)
      if (field.type === "MemberExpression" && !field.computed && field.property.type === "Identifier" && model.numbers.has(field.property.name) &&
          number.type === "Literal" && (typeof number.value === "number" || typeof number.value === "bigint") && ![0, 1].includes(Number(number.value)))
        add("business_threshold", node, code.slice(node.start, node.end))
    }
  })
  return found
}

function tally(findings: Finding[], active: readonly Rule[]): Counts {
  const counts: Counts = {}
  for (const rule of active) {
    const files: Record<string, number> = {}
    for (const { file } of findings.filter(item => item.rule === rule)) files[file] = (files[file] ?? 0) + 1
    counts[rule] = Object.fromEntries(Object.entries(files).sort(([a], [b]) => a.localeCompare(b)))
  }
  return counts
}

const sum = (files: Record<string, number> | undefined) => Object.values(files ?? {}).reduce((total, count) => total + count, 0)

function readBudget(text: string): Budget {
  const budget: unknown = JSON.parse(text)
  if (!record(budget) || budget.format !== "norn-screen-states/1" || !record(budget.counts)) throw Error("Invalid screen budget")
  for (const [rule, files] of Object.entries(budget.counts))
    if (!rules.includes(rule as Rule) || !record(files) || !Object.values(files).every(count => Number.isSafeInteger(count) && Number(count) > 0))
      throw Error("Invalid screen budget for " + rule)
  return budget as unknown as Budget
}

function compare(findings: Finding[], actual: Counts, allowed: Counts, base: Counts | undefined): string[] {
  const errors: string[] = []
  for (const rule of rules) {
    const now = actual[rule]
    const limit = allowed[rule]
    if (!now) { if (limit) errors.push(`${rule}: the budget has this rule, so pass --model`); continue }
    if (!limit) { errors.push(`${rule}: the budget does not have this rule`); continue }
    if (base?.[rule]) for (const [file, count] of Object.entries(limit)) {
      const before = base[rule][file] ?? 0
      if (count > before) errors.push(`${rule}: the budget for ${file} grew from ${before} to ${count}`)
    }
    for (const file of new Set([...Object.keys(now), ...Object.keys(limit)])) {
      const count = now[file] ?? 0
      const most = limit[file] ?? 0
      if (count > most) errors.push(`${rule}: ${file} has ${count}, the budget allows ${most}`,
        ...findings.filter(item => item.rule === rule && item.file === file).map(item => "  " + item.at))
      if (count < most) errors.push(`${rule}: ${file} has ${count}, the budget still says ${most}. Lower it with --write`)
    }
  }
  return errors
}

function git(args: string[], cwd: string) {
  const result = Bun.spawnSync(["git", ...args], { cwd, stdout: "pipe", stderr: "pipe" })
  return result.exitCode === 0 ? result.stdout.toString() : undefined
}

function baseBudget(path: string, explicit: string | undefined) {
  const cwd = dirname(path)
  const top = git(["rev-parse", "--show-toplevel"], cwd)?.trim()
  if (!top) {
    if (explicit) throw Error("No Git repository for --base")
    return undefined
  }
  const text = git(["show", `${resolveBase(cwd, explicit)}:${relative(top, path)}`], cwd)
  return text === undefined ? undefined : readBudget(text)
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  const values = (name: string) => args.flatMap((arg, i) => arg === name && args[i + 1] ? [args[i + 1]!] : [])
  const studio = resolve(import.meta.dir, "..")
  const contracts = resolve(values("--contracts")[0] ?? join(studio, "exact"))
  const scripts = resolve(values("--scripts")[0] ?? join(studio, "scripts"))
  const budgetPath = resolve(values("--budget")[0] ?? join(studio, "screen-states.budget.json"))
  const named = values("--bindings")[0]
  const bindings = resolve(named ?? join(scripts, "binding-admission.ts"))
  const declares = named !== undefined || existsSync(bindings)
  const specs = [resolve(studio, "../../.ael/ui.k"), ...values("--spec").map(path => resolve(path))]
  const modelPath = values("--model")[0]
  const model = modelPath ? readModel(resolve(modelPath)) : undefined
  const exempt = new Set([...specs.flatMap(specExemptions), ...declares ? localBindings(bindings) : []])
  const files = readdirSync(contracts, { recursive: true, encoding: "utf8" }).filter(name => name.endsWith(".contract") && !name.endsWith(".test.contract")).sort()
  if (!files.length) throw Error("No contracts in " + contracts)
  const findings = files.flatMap(name => contractFindings(readFileSync(join(contracts, name), "utf8"), name, exempt, model))
  const feeds = [...new Set([contracts, scripts])].flatMap(dir => readdirSync(dir).filter(name => name.endsWith(".ts") && !notAFeed.test(name)).sort().map(name => join(dir, name)))
  for (const path of feeds) findings.push(...scriptFindings(path, relative(dirname(contracts), path), model))
  findings.push(...model?.unlabelled ?? [])
  const actual = tally(findings, model ? rules : [...requestRules, ...textRules])
  const base = baseBudget(budgetPath, values("--base")[0])
  const write = args.includes("--write")
  if (!write && !existsSync(budgetPath)) throw Error("Missing " + budgetPath + ". Create it with --write")
  const recorded = existsSync(budgetPath) ? readBudget(readFileSync(budgetPath, "utf8")).counts : {}
  if (write && !model && modelRules.some(rule => recorded[rule])) throw Error("The budget has model rules, so pass --model with --write")
  const errors = compare(findings, actual, write ? actual : recorded, base?.counts)
  if (args.includes("--list")) for (const { rule, at } of findings) console.log(rule + " " + at)
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  if (write) writeFileSync(budgetPath, JSON.stringify({ format: "norn-screen-states/1", counts: actual } satisfies Budget, null, 2) + "\n")
  console.log(`screen states: ${files.length} contracts, ${feeds.length} scripts${model ? "" : ", no model"}${declares ? "" : ", no binding effects"}. ` +
    Object.entries(actual).map(([rule, counted]) => `${rule} ${sum(counted)}`).join(", "))
}
