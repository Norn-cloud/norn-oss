/**
 * Typed `CoreProgram` structural bounds and `actor` read analysis for
 * TypeScript codegen.
 *
 * Replaces legacy ZEN lexing/parsing with direct inspection of typed
 * `CoreProgram` wire ASTs, mirroring `crates/norn-authoring/src/compiler/zen_reads.rs`:
 * malformed programs fail closed (`true`) so codegen never exposes a
 * potentially actor-derived field as caller input.
 */

const MAX_CORE_LETS = 4_096
const MAX_CORE_DEPTH = 128

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

function checkBlockBounds(block: unknown, depth: number, counter: { lets: number }): boolean {
  if (depth > MAX_CORE_DEPTH || !isObject(block)) return false
  if (!Array.isArray(block.lets) || typeof block.result !== "number" || !Number.isInteger(block.result)) return false
  for (const entry of block.lets) {
    counter.lets += 1
    if (counter.lets > MAX_CORE_LETS || !isObject(entry) || !isObject(entry.op)) return false
    const op = entry.op
    if (op.kind === "if") {
      if (!checkBlockBounds(op.then, depth + 1, counter) || !checkBlockBounds(op.otherwise, depth + 1, counter)) return false
    } else if (op.kind === "fold") {
      if (!checkBlockBounds(op.step, depth + 1, counter)) return false
    }
  }
  return true
}

/** Structural bounds check on a typed `CoreProgram` wire object. */
export function lexicalBounds(program: unknown): boolean {
  if (!isObject(program) || !Array.isArray(program.params)) return false
  if (program.tables !== undefined && !Array.isArray(program.tables)) return false
  const counter = { lets: 0 }
  if (!checkBlockBounds(program.body, 0, counter)) return false
  if (Array.isArray(program.tables)) {
    for (const table of program.tables) {
      if (!isObject(table) || !Array.isArray(table.arms)) return false
      for (const arm of table.arms) {
        if (!isObject(arm)) return false
        if (arm.guard !== undefined && !checkBlockBounds(arm.guard, 1, counter)) return false
        if (!checkBlockBounds(arm.body, 1, counter)) return false
      }
    }
  }
  return true
}

function pathReadsActor(path: unknown): boolean {
  if (!isObject(path) || typeof path.alias !== "string" || typeof path.property !== "string") return true
  if (path.alias === "actor") return true
  const hops = path.hops
  const noHops = hops === undefined || (Array.isArray(hops) && hops.length === 0)
  return path.alias === "self" && noHops && path.property === "actor"
}

function blockMayReadActor(block: unknown, depth: number): boolean {
  if (depth > MAX_CORE_DEPTH || !isObject(block) || !Array.isArray(block.lets)) return true
  for (const entry of block.lets) {
    if (!isObject(entry) || !isObject(entry.op)) return true
    const op = entry.op
    if ((op.kind === "read" || op.kind === "exists") && pathReadsActor(op.path)) return true
    if (op.kind === "if" && (blockMayReadActor(op.then, depth + 1) || blockMayReadActor(op.otherwise, depth + 1))) return true
    if (op.kind === "fold" && blockMayReadActor(op.step, depth + 1)) return true
  }
  return false
}

/**
 * Whether a typed `CoreProgram` derivation may read the verified `actor`
 * principal (either via `alias === "actor"` or the trusted action stamp path
 * `{ alias: "self", property: "actor" }`). Malformed programs fail closed.
 */
export function mayReadActor(program: unknown): boolean {
  if (!lexicalBounds(program) || !isObject(program)) return true
  if (blockMayReadActor(program.body, 0)) return true
  if (Array.isArray(program.tables)) {
    for (const table of program.tables) {
      if (!isObject(table) || !Array.isArray(table.arms)) return true
      for (const arm of table.arms) {
        if (!isObject(arm)) return true
        if (arm.guard !== undefined && blockMayReadActor(arm.guard, 1)) return true
        if (blockMayReadActor(arm.body, 1)) return true
      }
    }
  }
  return false
}
