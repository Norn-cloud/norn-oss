type Rule = "async" | "promise" | "throw" | "try" | "console" | "environment"
type Limits = Readonly<Record<string, Partial<Record<Rule, number>>>>

export const limits: Limits = {
  "crates/norn-authoring/tests/fixtures/v2/dx/rejected.ts": {"async": 1}
}
