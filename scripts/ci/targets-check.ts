import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  readFileText,
  repoRoot,
  runMain,
  writeLine,
} from "./lib/runtime.ts"

export type Direction = "lower_is_better" | "higher_is_better"
export type GateMode = "exact" | "ratio" | "same_cpu_ratio" | "abs_max" | "observe" | "external"
export type TargetStatus = "target" | "measured" | "verified"
export type LoopStatus = "target" | "in_progress" | "verified"

export type Result<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error: string }

function ok<T>(value: T): Result<T> {
  return { ok: true, value }
}

function err<T = never>(error: string): Result<T> {
  return { ok: false, error }
}

export interface ParsedBigOBound {
  readonly id: string
  readonly currentComplexity: string
  readonly targetComplexity: string
  readonly scaleAxes: readonly string[]
  readonly scalingCriterion: string
  readonly workloadFixture: string
  readonly proofShield: string
  readonly verifier: string
  readonly status: TargetStatus
}

export interface ParsedPerfRoofline {
  readonly id: string
  readonly title: string
  readonly kpiGroup: string
  readonly gate: GateMode
  readonly tolerance: number
  readonly baselineRev: string
  readonly baselineNum: number
  readonly unit: string
  readonly targetValue: string
  readonly physicalFloor: string
  readonly reportPath: string
  readonly direction: Direction
  readonly expectedRefused: boolean
  readonly externalSource: string
  readonly proofShield: string
  readonly verifier: string
  readonly status: TargetStatus
}

export interface ParsedLoopClosure {
  readonly id: string
  readonly loops: readonly string[]
  readonly targetProperties: readonly string[]
  readonly sealedWitness: string
  readonly verusObligation: string
  readonly spockObligation: string
  readonly negativeControls: readonly string[]
  readonly wave: string
  readonly verifier: string
  readonly status: LoopStatus
}

export interface ParsedTargetsLedger {
  readonly bigO: readonly ParsedBigOBound[]
  readonly rooflines: readonly ParsedPerfRoofline[]
  readonly loops: readonly ParsedLoopClosure[]
}

export interface MetricDelta {
  readonly id: string
  readonly reportPath: string
  readonly gate: GateMode
  readonly direction: Direction
  readonly baseline: number | null
  readonly candidate: number | null
  readonly ratio: number | null
  readonly regressed: boolean
  readonly reason: string
}

export interface ComparisonSummary {
  readonly baselineRevision: string
  readonly metricRevisions: Readonly<Record<string, string>>
  readonly candidateRevision: string
  readonly baselineCpu: string
  readonly candidateCpu: string
  readonly sameCpu: boolean
  readonly deltas: readonly MetricDelta[]
  readonly regressions: readonly MetricDelta[]
}

const REQUIRED_LOOPS = [
  "L00",
  "L01",
  "L02",
  "L03",
  "L04",
  "L05",
  "L06",
  "L07",
  "L08",
  "L09",
  "L10",
  "L11",
  "L12",
] as const

const REQUIRED_KPI_GROUPS = [
  "latency",
  "throughput",
  "memory",
  "storage",
  "network_bandwidth",
  "bundle_size",
  "ui_render",
  "ci_speed",
] as const

const VALID_DIRECTIONS = new Set<string>(["lower_is_better", "higher_is_better"])
const VALID_GATES = new Set<string>(["exact", "ratio", "same_cpu_ratio", "abs_max", "observe", "external"])
const VALID_TARGET_STATUSES = new Set<string>(["target", "measured", "verified"])
const VALID_LOOP_STATUSES = new Set<string>(["target", "in_progress", "verified"])
const VALID_WAVES = new Set<string>(["wave_1", "wave_2", "wave_3"])
const VALID_KPI_GROUPS = new Set<string>(REQUIRED_KPI_GROUPS)
const SHA40_RE = /^[a-f0-9]{40}$/

type KclValue = string | number | boolean | KclValue[]

interface KclToken {
  readonly kind: "ident" | "string" | "number" | "punct"
  readonly value: string
  readonly line: number
}

function tokenizeKcl(source: string): Result<KclToken[]> {
  const tokens: KclToken[] = []
  let i = 0
  let line = 1
  while (i < source.length) {
    const ch = source[i]!
    if (ch === "\n") {
      line += 1
      i += 1
      continue
    }
    if (ch === " " || ch === "\t" || ch === "\r") {
      i += 1
      continue
    }
    if (ch === "#") {
      while (i < source.length && source[i] !== "\n") i += 1
      continue
    }
    if (ch === '"' || ch === "'") {
      const quote = ch
      if (source.slice(i, i + 3) === quote.repeat(3)) {
        i += 3
        let out = ""
        let closed = false
        while (i < source.length) {
          if (source.slice(i, i + 3) === quote.repeat(3)) {
            i += 3
            closed = true
            break
          }
          if (source[i] === "\n") line += 1
          out += source[i]
          i += 1
        }
        if (!closed) {
          return err(`unterminated multiline string at line ${line}`)
        }
        tokens.push({ kind: "string", value: out, line })
        continue
      }
      i += 1
      let out = ""
      let closed = false
      while (i < source.length) {
        const cur = source[i]!
        if (cur === "\n") {
          return err(`unterminated string literal at line ${line}`)
        }
        if (cur === "\\") {
          if (i + 1 >= source.length) {
            return err(`unterminated escape sequence at line ${line}`)
          }
          const esc = source[i + 1]!
          if (esc === "n") out += "\n"
          else if (esc === "t") out += "\t"
          else if (esc === "r") out += "\r"
          else out += esc
          i += 2
          continue
        }
        if (cur === quote) {
          i += 1
          closed = true
          break
        }
        out += cur
        i += 1
      }
      if (!closed) {
        return err(`unterminated string literal at line ${line}`)
      }
      tokens.push({ kind: "string", value: out, line })
      continue
    }
    if (ch === "-" && i + 1 < source.length && /[0-9]/.test(source[i + 1]!)) {
      const start = i
      i += 1
      while (i < source.length && /[0-9.]/.test(source[i]!)) i += 1
      tokens.push({ kind: "number", value: source.slice(start, i), line })
      continue
    }
    if (/[0-9]/.test(ch)) {
      const start = i
      while (i < source.length && /[0-9.]/.test(source[i]!)) i += 1
      tokens.push({ kind: "number", value: source.slice(start, i), line })
      continue
    }
    if (/[A-Za-z_]/.test(ch)) {
      const start = i
      while (i < source.length && /[A-Za-z0-9_]/.test(source[i]!)) i += 1
      tokens.push({ kind: "ident", value: source.slice(start, i), line })
      continue
    }
    if ("{}[]().,=".includes(ch)) {
      tokens.push({ kind: "punct", value: ch, line })
      i += 1
      continue
    }
    return err(`unexpected character '${ch}' at line ${line}`)
  }
  return ok(tokens)
}

interface ParsedBlock {
  readonly schema: string
  readonly id: string
  readonly fields: Record<string, KclValue>
}

function parseKclBlocks(source: string): Result<ParsedBlock[]> {
  const tokRes = tokenizeKcl(source)
  if (!tokRes.ok) return tokRes
  const tokens = tokRes.value
  let pos = 0
  const blocks: ParsedBlock[] = []

  const peek = (): KclToken | undefined => tokens[pos]
  const next = (): Result<KclToken> => {
    const tok = tokens[pos]
    if (!tok) return err("unexpected end of file in .ael/targets.k")
    pos += 1
    return ok(tok)
  }
  const expectPunct = (p: string): Result<void> => {
    const tokRes = next()
    if (!tokRes.ok) return tokRes
    if (tokRes.value.kind !== "punct" || tokRes.value.value !== p) {
      return err(`expected '${p}' at line ${tokRes.value.line}, got '${tokRes.value.value}'`)
    }
    return ok(undefined)
  }

  const parseValue = (): Result<KclValue> => {
    const tokRes = next()
    if (!tokRes.ok) return tokRes
    const tok = tokRes.value
    if (tok.kind === "string") return ok(tok.value)
    if (tok.kind === "number") {
      const num = Number(tok.value)
      if (!Number.isFinite(num)) return err(`invalid number '${tok.value}' at line ${tok.line}`)
      return ok(num)
    }
    if (tok.kind === "ident") {
      if (tok.value === "True") return ok(true)
      if (tok.value === "False") return ok(false)
      if (peek()?.kind === "punct" && peek()?.value === ".") {
        let expr = tok.value
        while (peek()?.kind === "punct" && peek()?.value === ".") {
          next()
          const partRes = next()
          if (!partRes.ok) return partRes
          expr += "." + partRes.value.value
        }
        if (peek()?.kind === "punct" && peek()?.value === "(") {
          next()
          let depth = 1
          const args: string[] = []
          while (depth > 0) {
            const innerRes = next()
            if (!innerRes.ok) return innerRes
            const inner = innerRes.value
            if (inner.kind === "punct" && inner.value === "(") depth += 1
            else if (inner.kind === "punct" && inner.value === ")") depth -= 1
            else if (inner.kind === "string") args.push(inner.value)
          }
          return ok(`${expr}(${args.join(",")})`)
        }
        return ok(expr)
      }
      return err(`unexpected identifier '${tok.value}' at line ${tok.line}`)
    }
    if (tok.kind === "punct" && tok.value === "[") {
      const arr: KclValue[] = []
      while (peek() && !(peek()!.kind === "punct" && peek()!.value === "]")) {
        const valRes = parseValue()
        if (!valRes.ok) return valRes
        arr.push(valRes.value)
        if (peek()?.kind === "punct" && peek()?.value === ",") {
          next()
        } else if (!(peek()?.kind === "punct" && peek()?.value === "]")) {
          const bad = peek()
          return err(`expected ',' or ']' at line ${bad?.line ?? 0}, got '${bad?.value ?? "EOF"}'`)
        }
      }
      const closeRes = expectPunct("]")
      if (!closeRes.ok) return closeRes
      return ok(arr)
    }
    return err(`unexpected token '${tok.value}' at line ${tok.line}`)
  }

  while (pos < tokens.length) {
    const firstRes = next()
    if (!firstRes.ok) return firstRes
    const first = firstRes.value
    if (first.kind === "ident" && first.value === "import") {
      const modRes = next()
      if (!modRes.ok) return modRes
      while (peek()?.kind === "punct" && peek()?.value === ".") {
        next()
        const partRes = next()
        if (!partRes.ok) return partRes
      }
      continue
    }
    if (first.kind === "ident" && first.value === "style") {
      const dotRes = expectPunct(".")
      if (!dotRes.ok) return dotRes
      const schemaRes = next()
      if (!schemaRes.ok) return schemaRes
      const schemaTok = schemaRes.value
      if (schemaTok.kind !== "ident") {
        return err(`expected schema name after style. at line ${schemaTok.line}`)
      }
      const openParenRes = expectPunct("(")
      if (!openParenRes.ok) return openParenRes
      const idRes = next()
      if (!idRes.ok) return idRes
      const idTok = idRes.value
      if (idTok.kind !== "string") {
        return err(`expected string id for style.${schemaTok.value} at line ${idTok.line}`)
      }
      const closeParenRes = expectPunct(")")
      if (!closeParenRes.ok) return closeParenRes
      const openBraceRes = expectPunct("{")
      if (!openBraceRes.ok) return openBraceRes
      const fields: Record<string, KclValue> = {}
      while (peek() && !(peek()!.kind === "punct" && peek()!.value === "}")) {
        const keyRes = next()
        if (!keyRes.ok) return keyRes
        const keyTok = keyRes.value
        if (keyTok.kind !== "ident") {
          return err(`expected field name at line ${keyTok.line}, got '${keyTok.value}'`)
        }
        if (keyTok.value in fields) {
          return err(`duplicate field '${keyTok.value}' in ${idTok.value} at line ${keyTok.line}`)
        }
        const eqRes = expectPunct("=")
        if (!eqRes.ok) return eqRes
        const valRes = parseValue()
        if (!valRes.ok) return valRes
        fields[keyTok.value] = valRes.value
      }
      const closeBraceRes = expectPunct("}")
      if (!closeBraceRes.ok) return closeBraceRes
      blocks.push({ schema: schemaTok.value, id: idTok.value, fields })
      continue
    }
    return err(`unexpected top-level token '${first.value}' at line ${first.line}`)
  }

  return ok(blocks)
}

function requireString(fields: Record<string, KclValue>, key: string, id: string): Result<string> {
  const val = fields[key]
  if (typeof val !== "string") {
    return err(`${id}: missing or non-string field '${key}'`)
  }
  return ok(val)
}

function optionalString(fields: Record<string, KclValue>, key: string, id: string): Result<string> {
  if (!(key in fields)) return ok("")
  return requireString(fields, key, id)
}

function requireNumber(fields: Record<string, KclValue>, key: string, id: string): Result<number> {
  const val = fields[key]
  if (typeof val !== "number" || !Number.isFinite(val)) {
    return err(`${id}: missing or non-numeric field '${key}'`)
  }
  return ok(val)
}

function optionalBool(fields: Record<string, KclValue>, key: string, id: string): Result<boolean> {
  if (!(key in fields)) return ok(false)
  const val = fields[key]
  if (typeof val !== "boolean") {
    return err(`${id}: non-boolean field '${key}'`)
  }
  return ok(val)
}

function requireStringArray(fields: Record<string, KclValue>, key: string, id: string): Result<string[]> {
  const val = fields[key]
  if (!Array.isArray(val) || !val.every(item => typeof item === "string")) {
    return err(`${id}: missing or non-string-array field '${key}'`)
  }
  return ok(val as string[])
}

export function parseTargetsLedger(source: string): Result<ParsedTargetsLedger> {
  const blocksRes = parseKclBlocks(source)
  if (!blocksRes.ok) return blocksRes
  const bigO: ParsedBigOBound[] = []
  const rooflines: ParsedPerfRoofline[] = []
  const loops: ParsedLoopClosure[] = []

  for (const { schema, id, fields } of blocksRes.value) {
    if (schema === "BigOBound") {
      const status = requireString(fields, "status", id)
      if (!status.ok) return status
      if (!VALID_TARGET_STATUSES.has(status.value)) {
        return err(`${id}: invalid BigOBound status '${status.value}'`)
      }
      const currentComplexity = requireString(fields, "current_complexity", id)
      if (!currentComplexity.ok) return currentComplexity
      const targetComplexity = requireString(fields, "target_complexity", id)
      if (!targetComplexity.ok) return targetComplexity
      const scaleAxes = requireStringArray(fields, "scale_axes", id)
      if (!scaleAxes.ok) return scaleAxes
      const scalingCriterion = requireString(fields, "scaling_criterion", id)
      if (!scalingCriterion.ok) return scalingCriterion
      const workloadFixture = requireString(fields, "workload_fixture", id)
      if (!workloadFixture.ok) return workloadFixture
      const proofShield = requireString(fields, "proof_shield", id)
      if (!proofShield.ok) return proofShield
      const verifier = optionalString(fields, "verifier", id)
      if (!verifier.ok) return verifier
      bigO.push({
        id,
        currentComplexity: currentComplexity.value,
        targetComplexity: targetComplexity.value,
        scaleAxes: scaleAxes.value,
        scalingCriterion: scalingCriterion.value,
        workloadFixture: workloadFixture.value,
        proofShield: proofShield.value,
        verifier: verifier.value,
        status: status.value as TargetStatus,
      })
    } else if (schema === "PerfRoofline") {
      const kpiGroup = requireString(fields, "kpi_group", id)
      if (!kpiGroup.ok) return kpiGroup
      if (!VALID_KPI_GROUPS.has(kpiGroup.value)) {
        return err(`${id}: invalid kpi_group '${kpiGroup.value}'`)
      }
      const gate = requireString(fields, "gate", id)
      if (!gate.ok) return gate
      if (!VALID_GATES.has(gate.value)) {
        return err(`${id}: invalid gate '${gate.value}'`)
      }
      const direction = requireString(fields, "direction", id)
      if (!direction.ok) return direction
      if (!VALID_DIRECTIONS.has(direction.value)) {
        return err(`${id}: invalid direction '${direction.value}'`)
      }
      const status = requireString(fields, "status", id)
      if (!status.ok) return status
      if (!VALID_TARGET_STATUSES.has(status.value)) {
        return err(`${id}: invalid PerfRoofline status '${status.value}'`)
      }
      const title = requireString(fields, "title", id)
      if (!title.ok) return title
      const tolerance = requireNumber(fields, "tolerance", id)
      if (!tolerance.ok) return tolerance
      const baselineRev = requireString(fields, "baseline_rev", id)
      if (!baselineRev.ok) return baselineRev
      const baselineNum = requireNumber(fields, "baseline_num", id)
      if (!baselineNum.ok) return baselineNum
      const unit = requireString(fields, "unit", id)
      if (!unit.ok) return unit
      const targetValue = requireString(fields, "target_value", id)
      if (!targetValue.ok) return targetValue
      const physicalFloor = requireString(fields, "physical_floor", id)
      if (!physicalFloor.ok) return physicalFloor
      const reportPath = requireString(fields, "report_path", id)
      if (!reportPath.ok) return reportPath
      const expectedRefused = optionalBool(fields, "expected_refused", id)
      if (!expectedRefused.ok) return expectedRefused
      const externalSource = optionalString(fields, "external_source", id)
      if (!externalSource.ok) return externalSource
      const proofShield = requireString(fields, "proof_shield", id)
      if (!proofShield.ok) return proofShield
      const verifier = optionalString(fields, "verifier", id)
      if (!verifier.ok) return verifier
      rooflines.push({
        id,
        title: title.value,
        kpiGroup: kpiGroup.value,
        gate: gate.value as GateMode,
        tolerance: tolerance.value,
        baselineRev: baselineRev.value,
        baselineNum: baselineNum.value,
        unit: unit.value,
        targetValue: targetValue.value,
        physicalFloor: physicalFloor.value,
        reportPath: reportPath.value,
        direction: direction.value as Direction,
        expectedRefused: expectedRefused.value,
        externalSource: externalSource.value,
        proofShield: proofShield.value,
        verifier: verifier.value,
        status: status.value as TargetStatus,
      })
    } else if (schema === "LoopClosure") {
      const status = requireString(fields, "status", id)
      if (!status.ok) return status
      if (!VALID_LOOP_STATUSES.has(status.value)) {
        return err(`${id}: invalid LoopClosure status '${status.value}'`)
      }
      const wave = requireString(fields, "wave", id)
      if (!wave.ok) return wave
      if (!VALID_WAVES.has(wave.value)) {
        return err(`${id}: invalid wave '${wave.value}'`)
      }
      const loopList = requireStringArray(fields, "loops", id)
      if (!loopList.ok) return loopList
      const targetProperties = requireStringArray(fields, "target_properties", id)
      if (!targetProperties.ok) return targetProperties
      const sealedWitness = requireString(fields, "sealed_witness", id)
      if (!sealedWitness.ok) return sealedWitness
      const verusObligation = requireString(fields, "verus_obligation", id)
      if (!verusObligation.ok) return verusObligation
      const spockObligation = requireString(fields, "spock_obligation", id)
      if (!spockObligation.ok) return spockObligation
      const negativeControls = requireStringArray(fields, "negative_controls", id)
      if (!negativeControls.ok) return negativeControls
      const verifier = optionalString(fields, "verifier", id)
      if (!verifier.ok) return verifier
      loops.push({
        id,
        loops: loopList.value,
        targetProperties: targetProperties.value,
        sealedWitness: sealedWitness.value,
        verusObligation: verusObligation.value,
        spockObligation: spockObligation.value,
        negativeControls: negativeControls.value,
        wave: wave.value,
        verifier: verifier.value,
        status: status.value as LoopStatus,
      })
    } else {
      return err(`unsupported target schema 'style.${schema}' for '${id}'`)
    }
  }

  return ok({ bigO, rooflines, loops })
}

export function validateTargetsLedger(ledger: ParsedTargetsLedger): string[] {
  const errors: string[] = []
  if (ledger.bigO.length < 10) {
    errors.push(`expected at least 10 BigOBound entries, found ${ledger.bigO.length}`)
  }
  const seenIds = new Set<string>()
  for (const entry of [...ledger.bigO, ...ledger.rooflines, ...ledger.loops]) {
    if (seenIds.has(entry.id)) {
      errors.push(`duplicate target id: ${entry.id}`)
    }
    seenIds.add(entry.id)
  }
  for (const entry of ledger.bigO) {
    if (
      !entry.currentComplexity ||
      !entry.targetComplexity ||
      entry.scaleAxes.length === 0 ||
      !entry.scalingCriterion ||
      !entry.workloadFixture ||
      !entry.proofShield
    ) {
      errors.push(`incomplete BigOBound entry: ${entry.id}`)
    }
    if (entry.status === "verified" && !entry.verifier) {
      errors.push(`verified BigOBound entry missing verifier: ${entry.id}`)
    }
  }
  const presentGroups = new Set(ledger.rooflines.map(r => r.kpiGroup))
  for (const group of REQUIRED_KPI_GROUPS) {
    if (!presentGroups.has(group)) {
      errors.push(`missing PerfRoofline KPI group: ${group}`)
    }
  }
  const reportBacked = ledger.rooflines.filter(r => r.gate !== "external")
  if (reportBacked.length < 30) {
    errors.push(`expected at least 30 report-backed PerfRoofline entries, found ${reportBacked.length}`)
  }
  const seenPaths = new Set<string>()
  for (const entry of ledger.rooflines) {
    if (!entry.unit || !entry.targetValue || !entry.physicalFloor || !entry.proofShield) {
      errors.push(`incomplete PerfRoofline entry: ${entry.id}`)
    }
    if (entry.tolerance < 0) {
      errors.push(`negative tolerance on ${entry.id}`)
    }
    if (entry.gate === "external") {
      if (!entry.externalSource) {
        errors.push(`external PerfRoofline missing external_source: ${entry.id}`)
      }
    } else {
      if (!entry.reportPath) {
        errors.push(`report-backed PerfRoofline missing report_path: ${entry.id}`)
      } else if (seenPaths.has(entry.reportPath)) {
        errors.push(`duplicate report_path '${entry.reportPath}' on ${entry.id}`)
      } else {
        seenPaths.add(entry.reportPath)
      }
    }
    if (entry.status === "verified" && !entry.verifier) {
      errors.push(`verified PerfRoofline entry missing verifier: ${entry.id}`)
    }
  }
  const coveredLoops = new Set<string>()
  for (const entry of ledger.loops) {
    for (const loop of entry.loops) coveredLoops.add(loop)
    if (
      entry.targetProperties.length === 0 ||
      !entry.sealedWitness ||
      !entry.verusObligation ||
      !entry.spockObligation ||
      entry.negativeControls.length === 0
    ) {
      errors.push(`incomplete LoopClosure entry: ${entry.id}`)
    }
    if (entry.status === "verified" && !entry.verifier) {
      errors.push(`verified LoopClosure entry missing verifier: ${entry.id}`)
    }
  }
  for (const loop of REQUIRED_LOOPS) {
    if (!coveredLoops.has(loop)) {
      errors.push(`uncovered connected loop: ${loop}`)
    }
  }
  return errors
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function resolvePathUnknown(report: Record<string, unknown>, path: string): unknown {
  let cursor: unknown = report
  for (const segment of path.split(".")) {
    if (cursor === null || cursor === undefined) return undefined
    if (Array.isArray(cursor)) {
      const index = Number(segment)
      if (!Number.isInteger(index) || index < 0 || index >= cursor.length) return undefined
      cursor = cursor[index]
    } else if (typeof cursor === "object") {
      cursor = (cursor as Record<string, unknown>)[segment]
    } else {
      return undefined
    }
  }
  return cursor
}

export function resolveMetricPath(report: Record<string, unknown>, path: string): number | null {
  const val = resolvePathUnknown(report, path)
  return typeof val === "number" && Number.isFinite(val) ? val : null
}

function resolveRefusedCode(report: Record<string, unknown>, path: string): number | null {
  const parts = path.split(".")
  if (parts.length < 2) return null
  const parentPath = parts.slice(0, -2).join(".")
  const parent = parentPath ? resolvePathUnknown(report, parentPath) : report
  if (!isPlainObject(parent)) return null
  const code = parent.refused
  return typeof code === "number" && Number.isInteger(code) ? code : null
}

function validatePerformanceReport(report: unknown, label: string): Result<Record<string, unknown>> {
  if (!isPlainObject(report)) {
    return err(`${label}: report root must be a JSON object`)
  }
  if (report.schema !== "norn.performance/2") {
    return err(`${label}: unsupported schema '${String(report.schema ?? "")}' (expected norn.performance/2)`)
  }
  if (typeof report.revision !== "string" || !SHA40_RE.test(report.revision)) {
    return err(`${label}: revision must be a 40-char lowercase hex SHA`)
  }
  const machine = report.machine
  if (!isPlainObject(machine) || typeof machine.cpu !== "string" || machine.cpu.trim().length === 0) {
    return err(`${label}: missing machine.cpu`)
  }
  const live = report.live
  if (!isPlainObject(live)) {
    return err(`${label}: missing live section`)
  }
  if (typeof live.modelSha256 !== "string" || live.modelSha256.length < 16) {
    return err(`${label}: missing live.modelSha256`)
  }
  if (typeof live.n !== "number" || !Number.isInteger(live.n) || live.n <= 0) {
    return err(`${label}: invalid live.n`)
  }
  const nonstop3 = resolvePathUnknown(report, "fanout.nonstopSaves.3")
  if (
    !isPlainObject(nonstop3) ||
    nonstop3.records !== 30000 ||
    nonstop3.writers !== 4
  ) {
    return err(`${label}: fanout.nonstopSaves.3 must represent records=30000, writers=4`)
  }
  return ok(report)
}

const NATIVE_EXAMPLE_PREFIXES = ["core.", "checker.", "cell.", "totals."] as const

function isNativeExampleMetric(reportPath: string): boolean {
  return NATIVE_EXAMPLE_PREFIXES.some(prefix => reportPath.startsWith(prefix))
}

function hasCoreMedian(core: unknown): boolean {
  if (!isPlainObject(core) || core.simple_rule_evaluations !== 20_000) return false
  const rates = core.simple_rule_rates
  if (!Array.isArray(rates) || rates.length !== 31) return false
  if (!rates.every(rate => typeof rate === "number" && Number.isFinite(rate) && rate > 0)) return false
  return [...rates].sort((a, b) => a - b)[15] === core.simple_rule_evaluations_per_second
}

export interface CompareOptions {
  readonly toleranceOverride?: number
  readonly releaseBuild?: boolean
}

export function comparePerformanceReports(
  ledger: ParsedTargetsLedger,
  rawBaseline: unknown,
  rawCandidate: unknown,
  options?: number | CompareOptions,
): Result<ComparisonSummary> {
  const toleranceOverride = typeof options === "number" ? options : options?.toleranceOverride
  const releaseBuild = typeof options === "object" && options !== null ? Boolean(options.releaseBuild) : false
  if (toleranceOverride !== undefined) {
    if (!Number.isFinite(toleranceOverride) || toleranceOverride < 0 || toleranceOverride > 100) {
      return err(`tolerance override must be between 0 and 100, got ${toleranceOverride}`)
    }
  }
  const baseRes = validatePerformanceReport(rawBaseline, "baseline")
  if (!baseRes.ok) return baseRes
  const candRes = validatePerformanceReport(rawCandidate, "candidate")
  if (!candRes.ok) return candRes
  const baseline = baseRes.value
  const candidate = candRes.value
  const baseLive = baseline.live as Record<string, unknown>
  const candLive = candidate.live as Record<string, unknown>
  if (baseLive.modelSha256 !== candLive.modelSha256) {
    return err("baseline and candidate live.modelSha256 differ")
  }
  if (baseLive.n !== candLive.n) {
    return err(`baseline live.n (${String(baseLive.n)}) != candidate live.n (${String(candLive.n)})`)
  }

  const baseCpu = String((baseline.machine as Record<string, unknown>).cpu)
  const candCpu = String((candidate.machine as Record<string, unknown>).cpu)
  const sameCpu = baseCpu === candCpu

  const metricRevisions: Record<string, string> = {}
  if (baseline.metricRevisions !== undefined) {
    if (!isPlainObject(baseline.metricRevisions)) return err("invalid baseline metric revisions")
    for (const [path, revision] of Object.entries(baseline.metricRevisions)) {
      if (typeof revision !== "string" || !SHA40_RE.test(revision) || !ledger.rooflines.some(t => t.reportPath === path && path !== "")) {
        return err(`invalid baseline revision for ${path}`)
      }
      metricRevisions[path] = revision.slice(0, 10)
    }
  }
  const deltas: MetricDelta[] = []

  for (const target of ledger.rooflines) {
    if (target.gate === "external") continue
    if (releaseBuild && isNativeExampleMetric(target.reportPath)) continue
    const baseVal = resolveMetricPath(baseline, target.reportPath)
    const candVal = resolveMetricPath(candidate, target.reportPath)
    const baseRefused = resolveRefusedCode(baseline, target.reportPath)
    const candRefused = resolveRefusedCode(candidate, target.reportPath)

    if (target.expectedRefused && baseVal === null && baseRefused !== null) {
      if (candVal !== null) {
        if (candVal <= 0) {
          deltas.push({
            id: target.id,
            reportPath: target.reportPath,
            gate: target.gate,
            direction: target.direction,
            baseline: null,
            candidate: candVal,
            ratio: null,
            regressed: true,
            reason: `invalid non-positive candidate value (${candVal})`,
          })
        } else {
          deltas.push({
            id: target.id,
            reportPath: target.reportPath,
            gate: target.gate,
            direction: target.direction,
            baseline: null,
            candidate: candVal,
            ratio: null,
            regressed: false,
            reason: "newly measured (previously refused)",
          })
        }
        continue
      }
      if (candRefused === baseRefused) {
        deltas.push({
          id: target.id,
          reportPath: target.reportPath,
          gate: target.gate,
          direction: target.direction,
          baseline: null,
          candidate: null,
          ratio: null,
          regressed: false,
          reason: `still refused (${candRefused})`,
        })
        continue
      }
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: null,
        candidate: null,
        ratio: null,
        regressed: true,
        reason: `expected refused(${baseRefused}) or measured latency, got refused(${String(candRefused)})`,
      })
      continue
    }

    if (baseVal === null || candVal === null) {
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: baseVal,
        candidate: candVal,
        ratio: null,
        regressed: true,
        reason: baseVal === null
          ? "missing or non-finite baseline metric"
          : candRefused !== null
            ? `regressed to HTTP ${candRefused} refusal`
            : "missing or non-finite candidate metric",
      })
      continue
    }

    if (target.id === "kpi_core_rule_eval") {
      if (!hasCoreMedian(baseline.core)) return err("baseline Core rate must be the median of 31 runs of 20,000 evaluations")
      if (!hasCoreMedian(candidate.core)) return err("candidate Core rate must be the median of 31 runs of 20,000 evaluations")
    }

    if (target.gate === "abs_max") {
      const cap = target.tolerance
      const regressed = candVal > cap
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: baseVal,
        candidate: candVal,
        ratio: null,
        regressed,
        reason: regressed
          ? `exceeded absolute limit ${cap} ${target.unit} (${candVal.toPrecision(4)})`
          : `within absolute limit <= ${cap} ${target.unit}`,
      })
      continue
    }

    if (baseVal <= 0 || candVal <= 0) {
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: baseVal,
        candidate: candVal,
        ratio: null,
        regressed: true,
        reason: `invalid non-positive metric value (baseline=${baseVal}, candidate=${candVal})`,
      })
      continue
    }

    const ratio = candVal / baseVal
    if (target.gate === "observe") {
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: baseVal,
        candidate: candVal,
        ratio,
        regressed: false,
        reason: "observe",
      })
      continue
    }

    if (target.gate === "same_cpu_ratio" && !sameCpu) {
      deltas.push({
        id: target.id,
        reportPath: target.reportPath,
        gate: target.gate,
        direction: target.direction,
        baseline: baseVal,
        candidate: candVal,
        ratio,
        regressed: false,
        reason: "observe (different CPU model)",
      })
      continue
    }

    const tol = toleranceOverride !== undefined ? toleranceOverride / 100 : target.tolerance
    const factor = 1 + tol
    const regressed =
      target.direction === "lower_is_better" ? candVal > baseVal * factor : candVal < baseVal / factor
    const pct = (tol * 100).toFixed(1)
    deltas.push({
      id: target.id,
      reportPath: target.reportPath,
      gate: target.gate,
      direction: target.direction,
      baseline: baseVal,
      candidate: candVal,
      ratio,
      regressed,
      reason: regressed
        ? `regressed beyond ${pct}% (${baseVal.toPrecision(4)} -> ${candVal.toPrecision(4)})`
        : `ok (${target.gate} <= ${pct}%)`,
    })
  }

  return ok({
    baselineRevision: String(baseline.revision).slice(0, 10),
    metricRevisions,
    candidateRevision: String(candidate.revision).slice(0, 10),
    baselineCpu: baseCpu,
    candidateCpu: candCpu,
    sameCpu,
    deltas,
    regressions: deltas.filter(d => d.regressed),
  })
}

export function formatComparisonMarkdown(summary: ComparisonSummary): string {
  const lines = [
    `# Norn Roofline Revalidation for ${summary.candidateRevision}`,
    `CPU match: ${summary.sameCpu ? `yes (${summary.candidateCpu})` : `no (${summary.baselineCpu} vs ${summary.candidateCpu})`}`,
    "",
    "| KPI | Gate | Baseline revision | Baseline | Candidate | Ratio | Status |",
    "| --- | --- | --- | ---: | ---: | ---: | --- |",
  ]
  for (const d of summary.deltas) {
    const b = d.baseline === null ? "n/a" : d.baseline.toPrecision(5)
    const c = d.candidate === null ? "n/a" : d.candidate.toPrecision(5)
    const r = d.ratio === null ? "—" : `${d.ratio.toFixed(3)}x`
    const st = d.regressed ? `REGRESSED: ${d.reason}` : d.reason
    const revision = summary.metricRevisions[d.reportPath] ?? summary.baselineRevision
    lines.push(`| ${d.id} | ${d.gate} | ${revision} | ${b} | ${c} | ${r} | ${st} |`)
  }
  return lines.join("\n")
}

function parseJsonObject(text: string, label: string): Effect.Effect<unknown, ScriptError> {
  return Effect.try({
    try: () => JSON.parse(text) as unknown,
    catch: cause =>
      new ScriptError({
        message: `${label}: invalid JSON (${cause instanceof Error ? cause.message : String(cause)})`,
        exitCode: 2,
      }),
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = yield* repoRoot()
    const source = yield* readFileText(join(root, ".ael/targets.k"))
    const parsed = parseTargetsLedger(source)
    if (!parsed.ok) {
      return yield* Effect.fail(
        new ScriptError({ message: `failed to parse .ael/targets.k: ${parsed.error}`, exitCode: 2 }),
      )
    }
    const ledger = parsed.value
    const errors = validateTargetsLedger(ledger)
    if (errors.length > 0) {
      for (const errLine of errors) {
        yield* writeLine(`error: ${errLine}`)
      }
      return 1
    }

    const mode = argv[0] ?? "check"
    if (mode === "check") {
      yield* writeLine(
        `targets ledger ok: ${ledger.bigO.length} Big-O bounds, ${ledger.rooflines.length} roofline KPIs, ${ledger.loops.length} loop closures (L00-L12)`,
      )
      return 0
    }

    if (mode === "compare") {
      const basePath = argv[1]
      const candPath = argv[2]
      if (!basePath || !candPath) {
        return yield* Effect.fail(
          new ScriptError({
            message: "usage: targets-check.ts compare <baseline.json> <candidate.json> [--tolerance-override N]",
            exitCode: 2,
          }),
        )
      }
      let toleranceOverride: number | undefined
      const flagIdx = argv.indexOf("--tolerance-override")
      if (flagIdx !== -1) {
        const raw = argv[flagIdx + 1]
        const parsedTol = Number(raw)
        if (!raw || !Number.isFinite(parsedTol) || parsedTol < 0 || parsedTol > 100) {
          return yield* Effect.fail(
            new ScriptError({
              message: `invalid --tolerance-override (expected 0..100): ${raw ?? ""}`,
              exitCode: 2,
            }),
          )
        }
        toleranceOverride = parsedTol
      }
      const releaseBuild = argv.includes("--release-build")
      const baseText = yield* readFileText(basePath)
      const candText = yield* readFileText(candPath)
      const baseJson = yield* parseJsonObject(baseText, basePath)
      const candJson = yield* parseJsonObject(candText, candPath)
      const summaryRes = comparePerformanceReports(ledger, baseJson, candJson, {
        toleranceOverride,
        releaseBuild,
      })
      if (!summaryRes.ok) {
        return yield* Effect.fail(new ScriptError({ message: summaryRes.error, exitCode: 2 }))
      }
      yield* writeLine(formatComparisonMarkdown(summaryRes.value))
      return summaryRes.value.regressions.length === 0 ? 0 : 1
    }

    return yield* Effect.fail(
      new ScriptError({ message: `unknown mode: ${mode} (expected check or compare)`, exitCode: 2 }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
