import { Clock, Data, Effect } from "effect"
import type { Expr, Scope } from "./expr.ts"

export interface ExpansionLimits {
  readonly maxWork: number
  readonly maxOutputBytes: number
  readonly deadline?: number
}

export class BudgetExceeded extends Data.TaggedError("BudgetExceeded")<{ readonly message: string }> {}
interface Cost { readonly work: number; readonly bytes: number; readonly lines: number; readonly height: number }
const UTF8_ENCODER = new TextEncoder()
const utf8 = (value: string): number => UTF8_ENCODER.encode(value).length
const exceeded = (message: string) => Effect.fail(new BudgetExceeded({ message }))
const NESTING = "expanded data exceeds nesting bound"
const EXPRESSION_NESTING = "inline expressions exceed expansion nesting bound"

export class ExpansionBudget {
  private readonly memo = new WeakMap<object, Cost>()
  private readonly active = new Set<object>()
  private readonly expressions = new WeakMap<Scope, WeakMap<Expr, Cost>>()
  private readonly activeExpressions = new WeakMap<Scope, Set<Expr>>()
  private work = 0
  private output = 0
  constructor(readonly limits: ExpansionLimits = { maxWork: 100_000, maxOutputBytes: 8_388_608 }) {}

  readonly checkDeadline: Effect.Effect<void, BudgetExceeded> = Effect.flatMap(Clock.currentTimeMillis, (now) =>
    this.limits.deadline !== undefined && now >= this.limits.deadline ? exceeded("cooperative expansion time bound exceeded") : Effect.void)
  private capWork(value: number): number { return Math.min(value, this.limits.maxWork + 1) }
  private capBytes(value: number): number { return Math.min(value, this.limits.maxOutputBytes + 1) }
  private charge(cost: Cost): Effect.Effect<void, BudgetExceeded> {
    return Effect.flatMap(this.checkDeadline, () => {
      this.work = this.capWork(this.work + cost.work)
      return this.work > this.limits.maxWork || cost.bytes > this.limits.maxOutputBytes - this.output
        ? exceeded("expanded data exceeds compiler work or output byte bound")
        : Effect.void
    })
  }

  private cost(value: unknown, depth = 0): Effect.Effect<Cost, BudgetExceeded> {
    const budget = this
    return Effect.gen(function* () {
      yield* budget.checkDeadline
      if (depth > 128) return yield* exceeded(NESTING)
      if (value === null || typeof value !== "object") {
        const text = JSON.stringify(value)
        return { work: 1, bytes: text === undefined ? 0 : utf8(text), lines: 0, height: 0 }
      }
      if (budget.active.has(value)) return yield* exceeded("cyclic expanded data")
      const known = budget.memo.get(value)
      if (known) return depth + known.height > 128 ? yield* exceeded(NESTING) : known
      budget.active.add(value)
      return yield* budget.childCost(value, depth).pipe(Effect.ensuring(Effect.sync(() => budget.active.delete(value))))
    })
  }

  private childCost(value: object, depth: number): Effect.Effect<Cost, BudgetExceeded> {
    const budget = this
    return Effect.gen(function* () {
      const entries: Array<readonly [string | undefined, unknown]> = Array.isArray(value)
        ? value.map((child) => [undefined, child] as const)
        : Object.entries(value).filter(([, child]) => child !== undefined)
      let work = 1, bytes = entries.length ? 3 : 2, lines = entries.length ? 1 : 0, height = 0
      for (let i = 0; i < entries.length; i++) {
        const [name, child] = entries[i]!, cost = yield* budget.cost(child, depth + 1)
        work = budget.capWork(work + cost.work)
        bytes = budget.capBytes(bytes + cost.bytes + 2 * (cost.lines + 1) + 1 + (i + 1 < entries.length ? 1 : 0) + (name === undefined ? 0 : utf8(JSON.stringify(name)) + 2))
        lines = budget.capBytes(lines + cost.lines + 1)
        height = Math.max(height, cost.height + 1)
      }
      if (depth + height > 128) return yield* exceeded(NESTING)
      const result = { work, bytes, lines, height }
      budget.memo.set(value, result)
      return result
    })
  }

  beginModule(): void { this.work = 0 }
  get workUsed(): number { return this.work }

  assertTree(value: unknown): Effect.Effect<void, BudgetExceeded> { return Effect.flatMap(this.cost(value), (cost) => this.charge(cost)) }
  reserveWork(work: number): Effect.Effect<void, BudgetExceeded> { return this.charge({ work: this.capWork(work), bytes: 0, lines: 0, height: 0 }) }
  reserve(work: number): void { Effect.runSync(this.reserveWork(work)) }
  trackOutput(value: unknown): Effect.Effect<void, BudgetExceeded> {
    return this.cost(value).pipe(
      Effect.tap((cost) => this.charge(cost)),
      Effect.flatMap((cost) => {
        this.output = this.capBytes(this.output + cost.bytes + 1)
        return this.output > this.limits.maxOutputBytes ? exceeded("accumulated rows exceed compiler output byte bound") : Effect.void
      }),
    )
  }
  addOutput(value: unknown): void { Effect.runSync(this.trackOutput(value)) }

  assertExpression(expr: Expr, scope: Scope): Effect.Effect<void, BudgetExceeded> {
    return this.expressionCost(expr, scope).pipe(
      Effect.tap((cost) => this.charge(cost)),
      Effect.map((cost) => { this.output = this.capBytes(this.output + cost.bytes) }),
    )
  }
  private expressionCost(expr: Expr, scope: Scope, depth = 0): Effect.Effect<Cost, BudgetExceeded> {
    const budget = this
    return Effect.gen(function* () {
      yield* budget.checkDeadline
      if (depth > 128) return yield* exceeded(EXPRESSION_NESTING)
      let memo = budget.expressions.get(scope)
      if (!memo) { memo = new WeakMap(); budget.expressions.set(scope, memo) }
      let active = budget.activeExpressions.get(scope)
      if (!active) { active = new Set(); budget.activeExpressions.set(scope, active) }
      if (active.has(expr)) return yield* exceeded("cyclic inline expression")
      const known = memo.get(expr)
      if (known) return depth + known.height > 128 ? yield* exceeded(EXPRESSION_NESTING) : known
      active.add(expr)
      const done = active
      const result = yield* budget.expressionChildren(expr, scope, depth).pipe(Effect.ensuring(Effect.sync(() => done.delete(expr))))
      memo.set(expr, result)
      return result
    })
  }

  private expressionChildren(expr: Expr, scope: Scope, depth: number): Effect.Effect<Cost, BudgetExceeded> {
    const budget = this
    return Effect.gen(function* () {
      let work = 1, bytes = 64, height = 0
      const children: Array<readonly [Expr, Scope]> = []
      switch (expr._tag) {
        case "Literal": bytes = budget.capBytes(bytes + utf8(JSON.stringify(expr.value))); break
        case "Input": {
          const binding = scope.get(expr.name)
          if (!binding) break
          if ("zen" in binding) { bytes = budget.capBytes(bytes + utf8(binding.zen) + expr.path.reduce((n, part) => n + utf8(part) + 1, 0)); break }
          let value = binding.inline
          for (const [index, segment] of expr.path.entries()) {
            if (value._tag === "Record") {
              const field = value.fields.find(([name]) => name === segment)
              if (!field) break
              value = field[1]
            } else if (value._tag === "Input") {
              value = { _tag: "Input", name: value.name, path: [...value.path, ...expr.path.slice(index)] }; break
            } else break
          }
          children.push([value, binding.scope])
          break
        }
        case "Binary": case "Compare": case "Logical": children.push([expr.left, scope], [expr.right, scope]); break
        case "Bound": bytes = budget.capBytes(bytes + expr.path.reduce((n, part) => n + utf8(part) + 1, 0)); break
        case "Call": for (const arg of expr.args) children.push([arg, scope]); break
        case "Closure": bytes = budget.capBytes(bytes + utf8(expr.fn)); children.push([expr.list, scope], [expr.body, scope]); break
        case "Conditional": children.push([expr.condition, scope], [expr.yes, scope], [expr.no, scope]); break
        case "Coalesce": children.push([expr.value, scope], [expr.fallback, scope]); break
        case "Not": children.push([expr.operand, scope]); break
        case "List": for (const item of expr.items) children.push([item, scope]); break
        case "Record": break
      }
      if (expr._tag === "Record") {
        for (const [name, value] of expr.fields) {
          bytes = budget.capBytes(bytes + utf8(name))
          const cost = yield* budget.expressionCost(value, scope, depth + 1)
          work = budget.capWork(work + cost.work); bytes = budget.capBytes(bytes + cost.bytes)
          height = Math.max(height, cost.height + 1)
        }
      }
      for (const [value, where] of children) {
        const cost = yield* budget.expressionCost(value, where, depth + 1)
        work = budget.capWork(work + cost.work); bytes = budget.capBytes(bytes + cost.bytes)
        height = Math.max(height, cost.height + 1)
      }
      if (depth + height > 128) return yield* exceeded(EXPRESSION_NESTING)
      return { work, bytes, lines: 0, height }
    })
  }
}
