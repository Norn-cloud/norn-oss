type Rule = "async" | "promise" | "throw" | "try" | "console" | "environment"
type Wave2CoreWire = `tools/norn-ts/src/builder/${string}.ts` | "tools/norn-ts/src/client/wire.ts"
type CompilerProbe = "crates/norn-authoring/tests/fixtures/v2/dx/rejected.ts"
type Limits = Readonly<Partial<Record<Wave2CoreWire | CompilerProbe, Partial<Record<Rule, number>>>>>

export function limitsFor(path: string) {
  return Object.hasOwn(limits, path) ? limits[path as keyof Limits] : undefined
}

export const limits: Limits = {
  "crates/norn-authoring/tests/fixtures/v2/dx/rejected.ts": {"async": 1},
  "tools/norn-ts/src/builder/bi.ts": {"throw": 1},
  "tools/norn-ts/src/builder/budget.ts": {"throw": 11, "try": 2},
  "tools/norn-ts/src/builder/builtins.ts": {"throw": 9},
  "tools/norn-ts/src/builder/deontic.ts": {"throw": 1},
  "tools/norn-ts/src/builder/expr.ts": {"throw": 46, "try": 1},
  "tools/norn-ts/src/builder/goals.ts": {"throw": 2},
  "tools/norn-ts/src/builder/labels.ts": {"throw": 1},
  "tools/norn-ts/src/builder/law.ts": {"throw": 1},
  "tools/norn-ts/src/builder/lower-flow.ts": {"throw": 9, "try": 4},
  "tools/norn-ts/src/builder/message.ts": {"throw": 1},
  "tools/norn-ts/src/builder/optimize.ts": {"throw": 24},
  "tools/norn-ts/src/builder/question.ts": {"throw": 1},
  "tools/norn-ts/src/builder/widget.ts": {"throw": 1}
}
