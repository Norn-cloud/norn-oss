import { strict as assert } from "node:assert"
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import ts from "typescript"
import type { SourceRule, SourceTest } from "../exact/studio-schema.ts"
import { formulaKeys, parseFormula, type Measure } from "../exact/formula.ts"
import { nativeCli } from "./native-cli.ts"
import type { SourceModule } from "./source-modules.ts"
import { applySourceRules, readSourceRules, rowTest, sameTest, type SourceObject } from "./source-rules.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { form } from "./studio-form.ts"
import { projectOf } from "./studio-ontology.ts"
import { makeDesign } from "./studio-project.ts"
import { sourceRuleTable } from "./studio-source-rules.ts"

const basket: SourceModule = { path: "desk.norn.ts", source: `import { E, Norn, T } from "@norn/authoring/v2"

const Text = T.text({ maxBytes: 120 })
const Money = T.decimal({ scale: 2, lo: "0.00", hi: "1000000.00" })
const Percent = T.int({ lo: 0, hi: 100 })

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.reader" })
export const reader = Norn.access(desk, { id: "reader", roles: ["seller"] })
export const NotOpen = Norn.refusal(desk, { code: "not_open", status: "conflict", message: "This basket is not open." })
export const TooMuch = Norn.refusal(desk, { code: "too_much_off", status: "precondition", message: "That is more than half off." })
export const NotEnough = Norn.refusal(desk, { code: "not_enough", status: "precondition", message: "The money received is less than the price." })
export const Basket = Norn.object(desk, {
  name: "Basket",
  implements: ["core.Process"],
  properties: { id: Text, code: Text, label: Text, stage: Text, price: Money, off: Percent, due: Money, method: Text, received: Money },
})

export const open_basket = Norn.action(desk, {
  id: "open_basket",
  access: "desk.permissions",
  produces: { basket: Basket },
  input: { code: Text, price: Money },
  refusal: [NotEnough],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.price <= E.dec("0.00"), NotEnough)],
    write: { basket: { id: ctx.input.code, code: ctx.input.code, label: ctx.input.code, stage: "open", price: ctx.input.price, off: 0, due: ctx.input.price, method: "", received: E.dec("0.00") } },
  }),
})

export const give_discount = Norn.action(desk, {
  id: "give_discount",
  access: "desk.permissions",
  pins: { basket: Basket },
  input: { off: Percent },
  refusal: [NotOpen, TooMuch],
  decide: ctx => {
    const due = E.div(ctx.basket.price * (100 - ctx.input.off), 100, { scale: 2, rounding: "half_even" })
    return {
      refuse: [Norn.refuseIf(ctx.basket.stage !== "open", NotOpen), Norn.refuseIf(ctx.input.off > 50, TooMuch)],
      write: { basket: { off: ctx.input.off, due: due } },
    }
  },
})

export const take_payment = Norn.action(desk, {
  id: "take_payment",
  access: "desk.permissions",
  pins: { basket: Basket },
  input: { method: Text, received: Money },
  refusal: [NotOpen, NotEnough],
  decide: ctx => {
    const byCard = ctx.input.method === "card"
    const received = E.if(byCard, ctx.basket.due, ctx.input.received)
    return {
      refuse: [
        Norn.refuseIf(ctx.basket.stage !== "open", NotOpen),
        Norn.refuseIf(received < ctx.basket.due, NotEnough),
      ],
      write: { basket: { stage: "paid", method: ctx.input.method, received: received } },
    }
  },
})

export const correct_payment = Norn.action(desk, {
  id: "correct_payment",
  access: "desk.permissions",
  pins: { basket: Basket },
  input: { received: Money },
  refusal: [NotEnough],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.received < ctx.basket.due, NotEnough)],
    write: { basket: { received: ctx.input.received, price: ctx.basket.price + E.dec("0.00") } },
  }),
})
export const permissions = Norn.access(desk, { id: "permissions", grants: { seller: [open_basket, give_discount, take_payment, correct_payment] } })
` }

function shapes(module: SourceModule) {
  const file = ts.createSourceFile(module.path, module.source, ts.ScriptTarget.Latest, true), found = new Map<string, { front: string; checks: string[]; rest: string }>()
  const visit = (node: ts.Node) => {
    if (ts.isCallExpression(node) && node.expression.getText(file) === "Norn.action" && node.arguments[1] && ts.isObjectLiteralExpression(node.arguments[1])) {
      const parts = node.arguments[1].properties, named = (key: string) => parts.find(item => item.name?.getText(file) === key)?.getText(file) ?? ""
      const decide = parts.find(item => item.name?.getText(file) === "decide"), refuse = { at: undefined as ts.ArrayLiteralExpression | undefined }
      const seek = (inner: ts.Node): void => {
        if (!refuse.at && ts.isPropertyAssignment(inner) && inner.name.getText(file) === "refuse" && ts.isArrayLiteralExpression(inner.initializer)) refuse.at = inner.initializer
        else ts.forEachChild(inner, seek)
      }
      if (decide) seek(decide)
      const list = refuse.at, body = decide?.getText(file) ?? ""
      found.set(named("id"), { front: list ? module.source.slice(decide!.getStart(file), list.getStart(file)) : body, checks: list ? list.elements.map(item => item.getText(file)) : [], rest: (list ? module.source.slice(list.getEnd(), decide!.getEnd()) : "") + named("pins") + named("produces") + named("input") + named("access") })
    }
    ts.forEachChild(node, visit)
  }
  visit(file)
  return found
}

const sampleOf = (field: Measure) => field.kind === "bool" ? "true" : field.kind === "date" ? "2026-06-01" : field.kind === "text" ? field.values?.[0]?.id ?? "x" : field.formula || !field.lo ? "7" : (Number(field.lo) + Math.min(7, Math.floor((Number(field.hi) - Number(field.lo)) / 2))).toFixed(field.scale)
const ruleOf = (object: SourceObject, action: string, test: Omit<SourceTest, "on">, key = "new_rule"): SourceRule => ({ object: object.id, key, label: "New rule", on: [action], ...test, by: "sam", at: "2026-01-01T00:00:00.000Z" })

const editor = { id: "sam", publish: true, assign: true }, context = { dir: "", project: projectOf([makeDesign("records", "Desk requests", "People", "desk-requests")]), people: [], editor }
function opened(module: SourceModule, object: SourceObject, hides = false) {
  const panel: StudioPanel = { app: "object/" + object.id.replace(".", "-"), section: "rules", item: "", stamp: "rules", release: "", state: "Draft", stale: false, saved: false, apps: [], tools: [], title: "", caption: "", group: "", rows: [], heading: "", description: "", decisions: [], graphs: [], layouts: [], terms: [], vocabulary: [], fields: [], controls: [], notes: [], review: "", testing: "" }
  sourceRuleTable(form(panel), context, { object: object.id, modules: [module], waiting: [], live: [], readPast: () => { throw Error("Opening the page reads no past records.") }, hides: () => hides })
  const { rows, actions, locked, unruled } = panel.sheet!
  return [rows.map(row => row.key), actions.filter(action => !action.id.includes("+")).map(action => action.id), locked, unruled]
}
const listed = (object: SourceObject) => [object.rows.map(row => row.key), object.actions.map(action => action.id), object.locked.map(({ ids: _, ...item }) => item), object.unruled]

let edits = 0, declined = 0, actions = 0
function lawful(module: SourceModule) {
  const before = shapes(module)
  for (const object of readSourceRules([module])) {
    const kept = (after: SourceObject, but = "") => after.rows.filter(row => row.key !== but).map(row => [row.key, rowTest(row)])
    assert.deepEqual(opened(module, object), listed(object), object.id + ": the page opens with every rule and action")
    assert.deepEqual(object.locked.filter(item => JSON.stringify(opened(module, object, true)[2]).includes(JSON.stringify(item.label))), [], object.id + ": a check on closed records is not named")
    for (const action of object.actions) {
      actions++
      for (const field of object.fields) for (const operator of field.kind === "text" ? ["eq", "empty"] as const : field.kind === "bool" ? ["eq"] as const : ["gt", "le"] as const) {
        const edit = ruleOf(object, action.id, { conditions: [{ field: field.key, operator, value: operator === "empty" ? "" : sampleOf(field) }] })
        let changed: SourceModule
        try { changed = applySourceRules([module], [edit])[0]! }
        catch (error) {
          assert.match(String(error), /” does not ask for | itself, so a rule cannot check it there\.$/, action.id + " " + field.key)
          declined++
          continue
        }
        edits++
        const after = shapes(changed), read = readSourceRules([changed]).find(item => item.id === object.id)!, about = action.id + " " + field.key + " " + operator
        assert.deepEqual([...after.keys()], [...before.keys()])
        for (const [id, was] of before) {
          const now = after.get(id)!, own = id.includes('"' + action.id + '"')
          assert.deepEqual([now.front, now.rest], [was.front, was.rest], about + ": only the list of checks changes")
          assert.deepEqual(own ? now.checks.slice(0, -1) : now.checks, was.checks, about + ": the checks in the source stay")
        }
        const added = read.rows.find(row => row.key === "new_rule")
        assert.ok(added && sameTest(rowTest(added), { on: edit.on, conditions: edit.conditions }) || formulaKeys(parseFormula(field.key)).length > 1 || field.formula, about + ": the new rule reads back as written")
        assert.deepEqual([kept(read, "new_rule"), read.locked, read.actions], [kept(object), object.locked, object.actions], about + ": every other rule stays")
      }
    }
  }
}

const folders = [join(import.meta.dir, "../packs"), join(import.meta.dir, "../../../packs"), ...process.argv.slice(2)]
const sources = (folder: string): SourceModule[] => readdirSync(folder, { recursive: true, encoding: "utf8" }).filter(path => path.endsWith(".ts") && !path.endsWith(".d.ts") && !path.includes("node_modules")).map(path => ({ path, source: readFileSync(join(folder, path), "utf8") }) as SourceModule).filter(module => module.source.includes("Norn.domain"))
lawful(basket)
for (const folder of folders) for (const module of sources(folder)) lawful(module)

const object = readSourceRules([basket])[0]!
assert.deepEqual(object.actions.map(action => action.id), ["open_basket", "give_discount", "take_payment", "correct_payment"], "an action with lines in front of its decision is listed")
assert.deepEqual(object.locked.map(item => [item.key, item.actions]), [["not_open", ["Give discount", "Take payment"]], ["not_enough", ["Take payment", "Correct payment"]]], "what cannot be edited is named with its action")
const write = (action: string, field: string, value: string, module = basket) => applySourceRules([module], [ruleOf(object, action, { conditions: [{ field, operator: "gt", value }] })])[0]!.source
assert.match(write("correct_payment", "received", "7.00"), /E\.gt\(ctx\.input\.received, E\.dec\("7\.00"\)\)/)
const itself = (action: string, field: string) => ({ message: "“" + action + "” works out " + field + " itself, so a rule cannot check it there." })
assert.throws(() => write("take_payment", "received", "7.00"), itself("Take payment", "received"))
assert.throws(() => write("correct_payment", "price", "7.00"), itself("Correct payment", "price"), "a value worked out in place counts too")
assert.throws(() => write("give_discount", "off", "7), E.int(0"), { message: /^Enter a whole number for Off/ })
const swapped = (from: string, to: string) => { assert.equal(basket.source.split(from).length, 2, from); return { ...basket, source: basket.source.replace(from, to) } }
const unread = [
  swapped("write: { basket: { off: ctx.input.off, due: due } }", "write: { basket: next }"), swapped("{ off: ctx.input.off, due: due }", "{ ...next, due: due }"), swapped("write: { basket: { off: ctx.input.off, due: due } }", "write: { ...next }"),
  swapped("      write: { basket: { off: ctx.input.off, due: due } },", "      ...next,"), swapped("      refuse: [Norn.refuseIf(ctx.basket.stage !== \"open\", NotOpen), Norn.refuseIf(ctx.input.off > 50, TooMuch)],", "      refuse: checks,"),
]
for (const module of unread) {
  const [seen] = readSourceRules([module])
  assert.ok(!seen!.actions.some(action => action.id === "give_discount"), "an action written another way is not offered")
  assert.throws(() => write("give_discount", "off", "7", module), /no longer has the action/)
}
const kept = swapped("write: { basket: { off: ctx.input.off, due: due } }", "write: { basket: next }"), named = readSourceRules([kept])[0]!.locked.find(item => item.key === "too_much_off")!
assert.deepEqual(named.actions, ["Give discount"])
const silent = readSourceRules([{ ...kept, source: kept.source.replace("refusal: [NotOpen, TooMuch]", "refusal: []") }])[0]!
assert.deepEqual(silent.unruled, ["Give discount"], "an action without checks is named too")
const free = swapped("      refuse: [Norn.refuseIf(ctx.basket.stage !== \"open\", NotOpen), Norn.refuseIf(ctx.input.off > 50, TooMuch)],\n", ""), [unchecked] = readSourceRules([{ ...free, source: free.source.replace("refusal: [NotOpen, TooMuch]", "refusal: []") }])
assert.ok(!unchecked!.actions.some(action => action.id === "give_discount"), "an action that takes no rule is not offered")
assert.deepEqual(unchecked!.unruled, ["Give discount"], "but it is named")
const bareList = swapped("Norn.refuseIf(ctx.input.price <= E.dec(\"0.00\"), NotEnough)", ""), first = { ...bareList, source: bareList.source.replace("  refusal: [NotEnough],\n  decide: ctx => ({\n    refuse: []", "  refusal: [],\n  decide: ctx => ({\n    refuse: []") }
assert.ok(first.source.includes("refusal: [],\n  decide: ctx => ({\n    refuse: []"))
assert.match(write("open_basket", "price", "7", first), /refuse: \[Norn\.refuseIf\(E\.gt\(ctx\.input\.price, E\.dec\("7\.00"\)\), Rule_desk_new_rule\)\]/, "a first rule goes into an empty list")
for (const [typed, written] of [["٧", "7"], ["07", "7"], [" 7 ", "7"]] as const) assert.ok(write("give_discount", "off", typed).includes("E.gt(ctx.input.off, E.int(" + written + "))"), "a number is written the way it was checked: " + typed)
const priced = "due: ctx.input.price, method: \"\"", doubled = swapped(priced, "due: ctx.input.price + ctx.input.price, method: \"\"").source.replace("write: { basket: { off: ctx.input.off, due: due } }", "write: { basket: { off: ctx.input.off } }").replace(", price: ctx.basket.price + E.dec(\"0.00\")", "")
const dueOf = (source: string) => readSourceRules([{ ...basket, source }])[0]!.fields.find(field => field.key === "due")
assert.equal(dueOf(doubled)?.formula, "price + price", "a value every action works out the same way can be checked")
assert.equal(dueOf(doubled.replace("write: { basket: { off: ctx.input.off } }", "write: { basket: { off: ctx.input.off, due: E.dec(\"0.00\") } }")), undefined, "a fixed value counts as another way of writing it")
assert.equal(dueOf(doubled.replace("write: { basket: { off: ctx.input.off } }", "write: { basket: { off: ctx.input.off, price: E.dec(\"1.00\") } }")), undefined, "so does changing a part of it alone")
const shut = swapped("export const permissions", `export const forgive = Norn.action(desk, {
  id: "forgive", access: "desk.permissions", consumes: { basket: Basket }, input: {}, refusal: [],
  decide: ctx => {
    let nothing = E.dec("0.00")
    return { refuse: [], write: { basket: { due: nothing } } }
  },
})
export const permissions`).source.slice(basket.source.indexOf("export const permissions"))
assert.equal(dueOf(doubled.replace(/export const permissions[^]*$/, () => shut)), undefined, "an action that cannot be read may change it another way")
const helped = { ...basket, source: basket.source.replace("decide: ctx => {\n    const byCard", "decide: ctx => {\n    let byCard").replace("Norn.refuseIf(received < ctx.basket.due, NotEnough),", "short(received, ctx.basket.due),") + "function short(received, due) { return Norn.refuseIf(received < due, NotEnough) }\n" }
assert.deepEqual(readSourceRules([helped])[0]!.locked.find(item => item.key === "not_enough")?.actions.sort(), ["Correct payment", "Take payment"], "a check made by a helper is named")
const only = { ...kept, source: kept.source.replaceAll(/  decide: ctx => \(\{([^]*?)\n  \}\),/g, "  decide: elsewhere,").replace("const byCard", "let byCard") }, alone = readSourceRules([only])[0]!
assert.deepEqual([alone.actions, alone.rows, [...new Set(alone.locked.flatMap(item => item.actions))].sort()], [[], [], ["Correct payment", "Give discount", "Open basket", "Take payment"]], "an object whose actions cannot be read still appears")
assert.deepEqual(opened(only, alone!), listed(alone!), "and its page opens")
assert.throws(() => applySourceRules([swapped("const byCard = ctx.input.method === \"card\"\n    const received = E.if(byCard,", "const Rule_desk_new_rule = ctx.input.method === \"card\"\n    const received = E.if(Rule_desk_new_rule,")], [ruleOf(object, "take_payment", { conditions: [{ field: "method", operator: "eq", value: "card" }] })]), /a different message/)
const closed = { ...basket, source: basket.source.replace("    const byCard", "    let byCard") }, hidden = readSourceRules([closed])[0]!
assert.deepEqual(hidden.actions.map(action => action.id), ["open_basket", "give_discount", "correct_payment"])
assert.deepEqual(hidden.locked.map(item => [item.key, item.actions]).sort(), [["not_enough", ["Correct payment", "Take payment"]], ["not_open", ["Give discount", "Take payment"]]], "an action Studio cannot read is still named")

const tooMuch = object.rows.find(row => row.key === "too_much_off")!
type Trial = { off: number; method: string; received: string; expect: [string, string]; due: string; got: string }
const plain: Trial[] = [
  { off: 10, method: "cash", received: "90.00", expect: ["", ""], due: "90.00", got: "90.00" }, { off: 10, method: "cash", received: "89.99", expect: ["", "not_enough"], due: "90.00", got: "0.00" },
  { off: 30, method: "card", received: "0.00", expect: ["", ""], due: "70.00", got: "70.00" }, { off: 60, method: "card", received: "0.00", expect: ["too_much_off", ""], due: "100.00", got: "100.00" },
]
const cases: { name: string; edits: SourceRule[]; trials: Trial[] }[] = [
  { name: "original", edits: [], trials: plain },
  { name: "added", edits: [ruleOf(object, "give_discount", { conditions: [{ field: "off", operator: "gt", value: "20" }] }), ruleOf(object, "take_payment", { conditions: [{ field: "method", operator: "eq", value: "card" }] }, "no_cards")], trials: [
    plain[0]!, plain[1]!, { ...plain[2]!, expect: ["new_rule", "no_cards"], due: "100.00", got: "0.00" }, { ...plain[3]!, expect: ["too_much_off", "no_cards"], got: "0.00" } ] },
  { name: "limit", edits: [{ ...ruleOf(object, "give_discount", { conditions: [{ field: "off", operator: "gt", value: "5" }] }, tooMuch.key), label: tooMuch.label, source: tooMuch.source! }], trials: [
    { ...plain[0]!, expect: ["too_much_off", "not_enough"], due: "100.00", got: "0.00" }, { ...plain[2]!, expect: ["too_much_off", ""], due: "100.00", got: "100.00" }, { ...plain[2]!, off: 5, expect: ["", ""], due: "95.00", got: "95.00" } ] },
]
const staging = mkdtempSync(join(tmpdir(), "norn-lines-"))
try {
  const files = cases.map(({ name, edits, trials }) => {
    writeFileSync(join(staging, name + ".ts"), edits.length ? applySourceRules([basket], edits)[0]!.source : basket.source)
    const steps = trials.flatMap(({ off, method, received, expect: [discount, payment], due, got }, at) => {
      const id = "b" + at, actor = { userId: "sam", roles: ["seller"] }
      const run = (action: string, input: object, code: string) => ({ op: "action", actionId: "desk." + action, idempotencyKey: id + action, actor, input: { ids: { basket: id }, input }, expect: code ? { refusalCode: "desk." + code } : { ok: true, assertReceipt: true } })
      return [run("open_basket", { code: id, price: "100.00" }, ""), run("give_discount", { off }, discount), run("take_payment", { method, received }, payment),
        { op: "get_object", type: "desk.Basket", id, actor, expect: { fields: { due: Number(due), received: Number(got), stage: payment ? "open" : "paid" } } }]
    })
    const file = join(staging, name + ".json")
    writeFileSync(file, JSON.stringify({ name, org: "org_demo", env: "dev", pack: { source: "./" + name + ".ts" }, steps }))
    return file
  })
  const run = Bun.spawn([nativeCli(), "test", "--foundation", "--json", ...files], { cwd: staging, timeout: 50_000, stdout: "pipe", stderr: "pipe" })
  const [output, problem] = await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text(), run.exited])
  const report = JSON.parse(output || JSON.stringify({ problem })) as { scenarios?: { name: string; startupError?: string; steps: { passed: boolean; error?: string }[] }[] }
  for (const { name, trials } of cases) {
    const found = report.scenarios?.find(item => item.name === name)
    assert.deepEqual(found?.steps.map(step => step.error ?? step.passed), Array(trials.length * 4).fill(true), name + " " + (found?.startupError ?? problem).slice(0, 600))
  }
} finally { rmSync(staging, { recursive: true, force: true }) }
console.log("Rules on actions with lines in front: " + edits + " edits to " + actions + " actions leave everything else as written, " + declined + " declined with a reason, " + cases.length + " versions behave as asked in the engine.")
