import { readFileSync } from "node:fs"

export function nativeCli() {
  const binary = Bun.which("norn", { PATH: process.env.PATH ?? "" })
  if (!binary) throw Error("The native Norn CLI is unavailable.")
  return binary
}

export const cliEnv = () => ({ ...process.env, MALLOC_ARENA_MAX: undefined })

export function followsTableRules(binary: string) {
  try { return readFileSync(binary).includes("action.write.table_rule") }
  catch { return false }
}
