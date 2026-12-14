#!/usr/bin/env bun
/** One-shot comparison of typed source spans in ExactSum's two compiler dumps. */
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  readFileText,
  runMain,
  writeLine,
} from "../../scripts/ci/lib/runtime.ts"

// Include the two Clone bodies that Verus checks for the derived Copy types.
const EXPECTED = new Set([
  "absolute",
  "plus",
  "minus",
  "add",
  "retract",
  "total",
  "magnitude",
  "is_zero",
  "{impl#4}::clone",
  "{impl#23}::clone",
])

const EXPR_HEADER =
  /^ *Expr \{\n\s*ty: (.+)\n\s*temp_scope_id: [^\n]+\n\s*span: ([^\n]+)\n\s*kind: *\n\s*([^\s({]+)(?: \{\n\s*ty: ([^\n]+))?/gm
const BINDING =
  /^ *Binding \{\n\s*name: "(\w+)"\n\s*mode: .*\n\s*var: .*\n\s*ty: (.*)$/gm

type SExpr = string | readonly SExpr[]

interface Inventory {
  readonly expressions: Set<string>
  readonly locals: Map<string, number>
  readonly calls: Map<string, number>
}

function makeInventory(): Inventory {
  // Both compilers introduce repeated, identically typed wrappers at a
  // source span. Calls and bindings keep their occurrence counts.
  return {
    expressions: new Set<string>(),
    locals: new Map<string, number>(),
    calls: new Map<string, number>(),
  }
}

function bump(map: Map<string, number>, key: string): void {
  map.set(key, (map.get(key) ?? 0) + 1)
}

function parseSpan(location: string): Effect.Effect<string, ScriptError> {
  const match = /exact_sum\.rs:(\d+:\d+: \d+:\d+)/.exec(location)
  if (!match || match[1] === undefined) {
    return Effect.fail(new ScriptError({ message: `missing exact_sum.rs span in ${location}` }))
  }
  return Effect.succeed(match[1])
}

/** Read the pinned VIR printer's S-expressions, respecting quoted spans. */
function parseForms(text: string): Effect.Effect<readonly SExpr[], ScriptError> {
  return Effect.suspend(() => {
    const stack: SExpr[][] = [[]]
    const tokenRe = /;;[^\n]*|"(?:\\.|[^"\\])*"|[()]|[^\s()"]+/g
    for (const match of text.matchAll(tokenRe)) {
      const token = match[0]
      if (token.startsWith(";;")) continue
      if (token === "(") {
        stack.push([])
      } else if (token === ")") {
        const node = stack.pop()
        const parent = stack[stack.length - 1]
        if (!node || !parent) {
          return Effect.fail(new ScriptError({ message: "incomplete VIR" }))
        }
        parent.push(node)
      } else {
        const parent = stack[stack.length - 1]
        if (!parent) {
          return Effect.fail(new ScriptError({ message: "incomplete VIR" }))
        }
        parent.push(token)
      }
    }
    if (stack.length !== 1) {
      return Effect.fail(new ScriptError({ message: "incomplete VIR" }))
    }
    return Effect.succeed(stack[0] ?? [])
  })
}

function isList(node: SExpr | undefined): node is readonly SExpr[] {
  return Array.isArray(node)
}

function field(node: readonly SExpr[], key: string): Effect.Effect<SExpr, ScriptError> {
  let foundIndex = -1
  let count = 0
  for (let i = 0; i < node.length; i++) {
    if (node[i] === key) {
      foundIndex = i
      count += 1
    }
  }
  const value = foundIndex >= 0 ? node[foundIndex + 1] : undefined
  if (count !== 1 || value === undefined) {
    return Effect.fail(new ScriptError({ message: `missing or duplicate VIR field ${key}` }))
  }
  return Effect.succeed(value)
}

function virType(node: SExpr): Effect.Effect<string, ScriptError> {
  return Effect.gen(function* () {
    if (!isList(node) || node[0] !== "Typ") {
      return yield* Effect.fail(new ScriptError({ message: `unsupported executable VIR type ${JSON.stringify(node)}` }))
    }
    if (node.length === 2 && node[1] === "Bool") {
      return "bool"
    }
    if (node.length === 3 && node[1] === "Int" && isList(node[2]) && node[2][0] === "IntRange") {
      const sign = node[2][1]
      const width = node[2][2]
      if ((sign === "I" || sign === "U") && typeof width === "string") {
        return sign.toLowerCase() + width
      }
    }
    if (
      node.length === 5 &&
      node[1] === "Datatype" &&
      isList(node[2]) &&
      node[2][0] === "Dt" &&
      isList(node[3]) &&
      isList(node[4]) &&
      node[4].length === 0
    ) {
      const dtKind = node[2][1]
      const renderedArgs: string[] = []
      for (const arg of node[3]) {
        renderedArgs.push(yield* virType(arg))
      }
      if (dtKind === "Tuple") {
        return `(${renderedArgs.join(", ")})`
      }
      if (dtKind === "Path" && typeof node[2][2] === "string") {
        const dtPath = node[2][2]
        const mapped: Record<string, string> = {
          "exact_sum::t%U160": "U160",
          "exact_sum::t%ExactSum": "ExactSum",
          "core::t%option::t%Option": "Option",
        }
        const name = mapped[dtPath]
        if (name !== undefined) {
          return renderedArgs.length > 0 ? `${name}<${renderedArgs.join(", ")}>` : name
        }
      }
    }
    if (
      node.length === 5 &&
      node[1] === "Decorate" &&
      isList(node[2]) &&
      node[2][0] === "TypDecoration" &&
      node[3] === "None"
    ) {
      if (node[2][1] === "Never") return "!"
      if (node[2][1] === "Ref" && node[4] !== undefined) {
        return `&${yield* virType(node[4])}`
      }
    }
    return yield* Effect.fail(new ScriptError({ message: `unsupported executable VIR type ${JSON.stringify(node)}` }))
  })
}

function recordBinding(
  out: Inventory,
  location: string,
  variable: string,
  ty: string,
): Effect.Effect<void, ScriptError> {
  return Effect.map(parseSpan(location), sp => {
    const start = sp.split(": ")[0] ?? sp
    const cleanedVar = variable.replace(/^"+|"+$/g, "")
    bump(out.locals, `${start}\0${cleanedVar}\0${ty}`)
  })
}

function sexprEquals(a: SExpr | undefined, b: SExpr | undefined): boolean {
  if (a === b) return true
  if (isList(a) && isList(b)) {
    return a.length === b.length && a.every((v, i) => sexprEquals(v, b[i]))
  }
  return false
}

function visitVir(node: SExpr, out: Inventory): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    if (!isList(node)) return
    if (node[0] === "Arm") {
      // Verus materializes true for an unguarded Rust match arm.
      const guard = yield* field(node, ":guard")
      const expectedGuardTail: readonly SExpr[] = [
        [">", "Const", ["Constant", "Bool", "true"]],
        ["Typ", "Bool"],
      ]
      if (!isList(guard) || !sexprEquals(guard.slice(2), expectedGuardTail)) {
        return yield* Effect.fail(new ScriptError({ message: "unexpected match guard" }))
      }
      yield* visitVir(yield* field(node, ":pattern"), out)
      yield* visitVir(yield* field(node, ":body"), out)
      return
    }
    if (node[0] === "@@" && node.length === 4) {
      const location = node[1]
      const body = node[2]
      const ty = node[3]
      if (typeof location !== "string" || !isList(body) || ty === undefined) {
        return yield* Effect.fail(new ScriptError({ message: "malformed @@ node in VIR" }))
      }
      if (body[0] === ">" && body[1] === "Ghost") return
      if (body[0] === ">" || body[0] === "Place") {
        const sp = yield* parseSpan(location)
        const renderedTy = yield* virType(ty)
        out.expressions.add(`${sp}\0${renderedTy}`)
      }
      if (body[0] === ">" && body[1] === "Call") {
        const targetNode = yield* field(body, ":target")
        if (!isList(targetNode) || !isList(targetNode[3])) {
          return yield* Effect.fail(new ScriptError({ message: "malformed Call target in VIR" }))
        }
        const rawPath = yield* field(targetNode[3], ":path")
        if (typeof rawPath !== "string") {
          return yield* Effect.fail(new ScriptError({ message: "non-string Call path in VIR" }))
        }
        const target = rawPath
          .replaceAll("::t%", "::")
          .replace(/::impl&%(\d+)/g, "::{impl#$1}")
        const sp = yield* parseSpan(location)
        bump(out.calls, `${sp}\0${target}`)
      }
      if (body[0] === "Pattern" && body[1] === "Var") {
        const binding = body[2]
        if (!isList(binding)) {
          return yield* Effect.fail(new ScriptError({ message: "malformed Pattern Var in VIR" }))
        }
        const nameNode = yield* field(binding, ":name")
        const typNode = yield* field(binding, ":typ")
        if (!isList(nameNode) || typeof nameNode[1] !== "string") {
          return yield* Effect.fail(new ScriptError({ message: "malformed Pattern Var name in VIR" }))
        }
        yield* recordBinding(out, location, nameNode[1], yield* virType(typNode))
      }
    }
    for (const child of node) {
      yield* visitVir(child, out)
    }
  })
}

function functionName(path: string): string {
  const parts = path.split("::")
  return parts[parts.length - 1] === "clone"
    ? parts.slice(-2).join("::")
    : (parts[parts.length - 1] ?? path)
}

function virFunctions(text: string): Effect.Effect<Map<string, Inventory>, ScriptError> {
  return Effect.gen(function* () {
    const result = new Map<string, Inventory>()
    const parsed = yield* parseForms(text)
    for (const form of parsed) {
      if (!isList(form) || form[0] !== "@" || !isList(form[2]) || form[2][0] !== "Function") {
        continue
      }
      const fnNode = form[2]
      const sigNode = fnNode[1]
      if (!isList(sigNode)) continue
      const pathVal = yield* field(sigNode, ":path")
      const modeVal = yield* field(fnNode, ":mode")
      if (typeof pathVal !== "string" || !pathVal.startsWith("exact_sum::") || modeVal !== "Exec") {
        continue
      }
      const name = functionName(pathVal.replace(/impl&%(\d+)/g, "{impl#$1}"))
      const bodyVal = yield* field(fnNode, ":body")
      if (result.has(name) || bodyVal === "None") {
        return yield* Effect.fail(
          new ScriptError({ message: `duplicate or missing executable body for ${pathVal}` }),
        )
      }
      const out = makeInventory()
      result.set(name, out)
      const paramsVal = yield* field(fnNode, ":params")
      if (!isList(paramsVal)) {
        return yield* Effect.fail(new ScriptError({ message: `malformed params for ${pathVal}` }))
      }
      for (const entry of paramsVal) {
        if (!isList(entry) || typeof entry[1] !== "string" || !isList(entry[2])) {
          return yield* Effect.fail(new ScriptError({ message: `malformed param entry for ${pathVal}` }))
        }
        const paramNameNode = yield* field(entry[2], ":name")
        const paramTypNode = yield* field(entry[2], ":typ")
        if (!isList(paramNameNode) || typeof paramNameNode[1] !== "string") {
          return yield* Effect.fail(new ScriptError({ message: `malformed param name for ${pathVal}` }))
        }
        yield* recordBinding(out, entry[1], paramNameNode[1], yield* virType(paramTypNode))
      }
      yield* visitVir(bodyVal, out)
    }
    return result
  })
}

function thirType(ty: string): string {
  return ty
    .replaceAll("std::option::", "")
    .replaceAll("exact_sum::", "")
    .replaceAll("&'{erased} ", "&")
}

function thirFunction(body: string): Effect.Effect<Inventory, ScriptError> {
  return Effect.gen(function* () {
    const out = makeInventory()
    const expressions = [...body.matchAll(EXPR_HEADER)]
    const rawExprHeaders = [...body.matchAll(/^ *Expr \{$/gm)]
    if (expressions.length !== rawExprHeaders.length) {
      return yield* Effect.fail(new ScriptError({ message: "unparsed THIR expression" }))
    }
    for (const expr of expressions) {
      const ty = expr[1] ?? ""
      let location = expr[2] ?? ""
      const kind = expr[3] ?? ""
      const callee = expr[4] ?? ""
      if (kind === "Scope" || (kind === "ZstLiteral" && ty.startsWith("FnDef("))) {
        continue
      }
      if (kind === "Cast") {
        // VIR anchors the cast's result type on its operand.
        const end = (expr.index ?? 0) + expr[0].length
        const operand = /^ \{\n\s*source:\s*Expr \{\n\s*ty: [^\n]+\n\s*temp_scope_id: [^\n]+\n\s*span: ([^\n]+)/.exec(
          body.slice(end),
        )
        if (!operand || operand[1] === undefined) {
          return yield* Effect.fail(new ScriptError({ message: "unparsed THIR Cast operand" }))
        }
        location = operand[1]
      }
      const sp = yield* parseSpan(location)
      out.expressions.add(`${sp}\0${thirType(ty)}`)
      if (kind === "Call") {
        const calleeMatch = /FnDef\(DefId\(\d+:\d+ ~ (.*?)\),/.exec(callee)
        if (!calleeMatch || calleeMatch[1] === undefined) {
          return yield* Effect.fail(new ScriptError({ message: `unparsed THIR Call callee: ${callee}` }))
        }
        const target = calleeMatch[1]
          .replace(/\[[a-f0-9]+\]/g, "")
          .replace(/^norn_(?:ir|graph)::exact_sum::/, "exact_sum::")
        bump(out.calls, `${sp}\0${target}`)
      }
    }
    const bindings = [...body.matchAll(BINDING)]
    const rawBindings = [...body.matchAll(/^ *Binding \{$/gm)]
    if (bindings.length !== rawBindings.length) {
      return yield* Effect.fail(new ScriptError({ message: "unparsed THIR binding" }))
    }
    for (const binding of bindings) {
      // Each Binding belongs to the immediately preceding Pat declaration.
      const start = binding.index ?? 0
      const patIdx = body.lastIndexOf("Pat {\n", start)
      if (patIdx === -1) {
        return yield* Effect.fail(new ScriptError({ message: "missing preceding Pat for THIR binding" }))
      }
      const patMatch = /Pat \{\n\s*ty: [^\n]+\n\s*span: ([^\n]+)/.exec(body.slice(patIdx))
      if (!patMatch || patMatch[1] === undefined) {
        return yield* Effect.fail(new ScriptError({ message: "unparsed THIR Pat span" }))
      }
      yield* recordBinding(out, patMatch[1], binding[1] ?? "", thirType(binding[2] ?? ""))
    }
    return out
  })
}

function thirFunctions(text: string): Effect.Effect<Map<string, Inventory>, ScriptError> {
  return Effect.gen(function* () {
    const result = new Map<string, Inventory>()
    const sections = text.split(/^DefId\(0:\d+ ~ ([^\n]+?)\):\n/m)
    const headerPattern = /^(?:norn_(?:ir|graph)\[[0-9a-f]+\]::)?exact_sum(?:\[[0-9a-f]+\])?::(?:\{impl#\d+\}::)?\w+$/
    for (let i = 1; i + 1 < sections.length; i += 2) {
      const header = sections[i] ?? ""
      const body = sections[i + 1] ?? ""
      if (!headerPattern.test(header)) continue
      const name = functionName(header)
      if (EXPECTED.has(name)) {
        if (result.has(name)) {
          return yield* Effect.fail(new ScriptError({ message: `duplicate THIR function ${header}` }))
        }
        result.set(name, yield* thirFunction(body))
      }
    }
    return result
  })
}

function setsEqual(left: ReadonlySet<string>, right: ReadonlySet<string>): boolean {
  if (left.size !== right.size) return false
  for (const item of left) {
    if (!right.has(item)) return false
  }
  return true
}

function setDiff(left: ReadonlySet<string>, right: ReadonlySet<string>): readonly string[] {
  const out: string[] = []
  for (const item of left) {
    if (!right.has(item)) out.push(item.replaceAll("\0", ", "))
  }
  return out
}

function countersEqual(left: ReadonlyMap<string, number>, right: ReadonlyMap<string, number>): boolean {
  if (left.size !== right.size) return false
  for (const [k, v] of left) {
    if (right.get(k) !== v) return false
  }
  return true
}

function counterDiff(
  left: ReadonlyMap<string, number>,
  right: ReadonlyMap<string, number>,
): Record<string, number> {
  const out: Record<string, number> = {}
  for (const [k, v] of left) {
    const diff = v - (right.get(k) ?? 0)
    if (diff > 0) out[k.replaceAll("\0", ", ")] = diff
  }
  return out
}

function counterTotal(map: ReadonlyMap<string, number>): number {
  let total = 0
  for (const v of map.values()) total += v
  return total
}

function keysMatchExpected(keys: Iterable<string>): boolean {
  const set = new Set(keys)
  return setsEqual(set, EXPECTED)
}

export function compareExactSumIr(virPath: string, thirPath: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const virText = yield* readFileText(virPath)
    const thirText = yield* readFileText(thirPath)
    const verified = yield* virFunctions(virText)
    const shipped = yield* thirFunctions(thirText)
    if (!keysMatchExpected(verified.keys()) || !keysMatchExpected(shipped.keys())) {
      return yield* Effect.fail(
        new ScriptError({
          message: `incomplete functions: VIR [${[...verified.keys()].join(", ")}], THIR [${[...shipped.keys()].join(", ")}]`,
        }),
      )
    }
    for (const name of [...EXPECTED].sort()) {
      const v = verified.get(name)
      const s = shipped.get(name)
      if (!v || !s) {
        return yield* Effect.fail(new ScriptError({ message: `missing function ${name}` }))
      }
      if (!setsEqual(v.expressions, s.expressions)) {
        return yield* Effect.fail(
          new ScriptError({
            message: `${name} expressions: VIR only ${JSON.stringify(setDiff(v.expressions, s.expressions))}, THIR only ${JSON.stringify(setDiff(s.expressions, v.expressions))}`,
          }),
        )
      }
      if (!countersEqual(v.locals, s.locals)) {
        return yield* Effect.fail(
          new ScriptError({
            message: `${name} locals: VIR only ${JSON.stringify(counterDiff(v.locals, s.locals))}, THIR only ${JSON.stringify(counterDiff(s.locals, v.locals))}`,
          }),
        )
      }
      if (!countersEqual(v.calls, s.calls)) {
        return yield* Effect.fail(
          new ScriptError({
            message: `${name} calls: VIR only ${JSON.stringify(counterDiff(v.calls, s.calls))}, THIR only ${JSON.stringify(counterDiff(s.calls, v.calls))}`,
          }),
        )
      }
      yield* writeLine(
        `${name} ${JSON.stringify({
          expressions: v.expressions.size,
          locals: counterTotal(v.locals),
          calls: counterTotal(v.calls),
        })}`,
      )
    }
  })
}

const main = Effect.gen(function* () {
  const args = currentProcess().argv.slice(2)
  const virPath = args[0]
  const thirPath = args[1]
  if (!virPath || !thirPath || args.length !== 2) {
    return yield* Effect.fail(
      new ScriptError({
        message: "usage: compare-exact-sum-ir.ts <vir-dump> <thir-dump>",
        exitCode: 2,
      }),
    )
  }
  yield* compareExactSumIr(virPath, thirPath)
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
