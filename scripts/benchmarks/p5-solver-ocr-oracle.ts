#!/usr/bin/env bun
/** Pillar 5: Solver Cross-Oracle (INRC-II/Curtois Rostering + CVaR PO Allocation) & CORD OCR Quarantine. */
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type JsonRecord,
  SEED,
  type SeededRng,
  type ToolPaths,
  discoverTools,
  isRecord,
  runCmd,
  runJsonOracle,
  seededRng,
  sha256Hex,
  stringifySorted,
} from "./common.ts"

interface SolverVar {
  readonly name: string
  readonly kind: "binary" | "integer" | "continuous"
  readonly lower?: number | string
  readonly upper?: number | string
}

interface SolverConstraint {
  readonly name: string
  readonly terms: Readonly<Record<string, number>>
  readonly sense: "le" | "ge" | "eq"
  readonly rhs: number
}

interface CvarScenario {
  readonly scenarioId: string
  readonly probability: number
  readonly coefficients: Readonly<Record<string, number>>
  readonly rhs?: number
}

interface CvarConstraint {
  readonly name: string
  readonly alphaBps: number
  readonly maxTailLoss: number
  readonly scenarios: readonly CvarScenario[]
}

interface SolverProblem {
  readonly kind: string
  readonly variables: readonly SolverVar[]
  readonly constraints: readonly SolverConstraint[]
  readonly objective: {
    readonly sense: "minimize" | "maximize"
    readonly terms: Readonly<Record<string, number>>
    readonly constant?: number
  }
  readonly cvarConstraints?: readonly CvarConstraint[]
}

interface OracleSolution {
  readonly status: string
  readonly objectiveValue: number | null
  readonly solution: Readonly<Record<string, number>>
}

function expandCvarForOracle(
  problem: SolverProblem,
): readonly [readonly SolverVar[], readonly SolverConstraint[]] {
  const variables: SolverVar[] = problem.variables.map(v => ({ ...v }))
  const constraints: SolverConstraint[] = problem.constraints.map(c => ({
    name: c.name,
    terms: { ...c.terms },
    sense: c.sense,
    rhs: Number(c.rhs),
  }))
  for (const cvar of problem.cvarConstraints ?? []) {
    const cname = cvar.name
    const alpha = cvar.alphaBps / 10_000
    const tailMass = 1 - alpha
    const etaName = `__oracle_cvar_${cname}_eta`
    variables.push({ name: etaName, kind: "continuous", lower: "-inf", upper: "inf" })
    const tailTerms: Record<string, number> = { [etaName]: 1 }
    for (const draw of cvar.scenarios) {
      const sid = draw.scenarioId
      const zName = `__oracle_cvar_${cname}_z_${sid}`
      variables.push({ name: zName, kind: "continuous", lower: 0, upper: "inf" })
      const rowTerms: Record<string, number> = {}
      for (const [k, v] of Object.entries(draw.coefficients)) {
        rowTerms[k] = Number(v)
      }
      rowTerms[etaName] = (rowTerms[etaName] ?? 0) - 1
      rowTerms[zName] = (rowTerms[zName] ?? 0) - 1
      constraints.push({
        name: `__oracle_cvar_${cname}_s_${sid}`,
        terms: rowTerms,
        sense: "le",
        rhs: Number(draw.rhs ?? 0),
      })
      tailTerms[zName] = draw.probability / tailMass
    }
    constraints.push({
      name: `__oracle_cvar_${cname}_cap`,
      terms: tailTerms,
      sense: "le",
      rhs: Number(cvar.maxTailLoss),
    })
  }
  return [variables, constraints] as const
}

function parseBound(val: number | string | undefined, fallback: number): Effect.Effect<number, ScriptError> {
  if (val === undefined) return Effect.succeed(fallback)
  if (typeof val === "number") return Effect.succeed(val)
  if (val === "inf" || val === "+inf" || val === "Infinity") return Effect.succeed(Number.POSITIVE_INFINITY)
  if (val === "-inf" || val === "-Infinity") return Effect.succeed(Number.NEGATIVE_INFINITY)
  return Effect.fail(new ScriptError({ message: `Unsupported bound: ${val}` }))
}

/** Standalone Two-Phase Simplex (min c^T x s.t. A_le x <= b_le, A_eq x = b_eq, x >= 0). */
function simplexMinimize(
  c: readonly number[],
  aLe: readonly (readonly number[])[],
  bLe: readonly number[],
  aEq: readonly (readonly number[])[],
  bEq: readonly number[],
  tol = 1e-9,
  maxIters = 20000,
): readonly [string, number | null, readonly number[]] {
  const n = c.length
  const rowsA: number[][] = []
  const rowsB: number[] = []
  const rowTypes: ("le" | "ge" | "eq")[] = []

  for (let i = 0; i < aLe.length; i++) {
    const row = aLe[i]!
    const rhs = bLe[i]!
    if (rhs >= -tol) {
      rowsA.push([...row])
      rowsB.push(Math.max(rhs, 0))
      rowTypes.push("le")
    } else {
      rowsA.push(row.map(v => -v))
      rowsB.push(-rhs)
      rowTypes.push("ge")
    }
  }
  for (let i = 0; i < aEq.length; i++) {
    const row = aEq[i]!
    const rhs = bEq[i]!
    if (rhs >= -tol) {
      rowsA.push([...row])
      rowsB.push(Math.max(rhs, 0))
      rowTypes.push("eq")
    } else {
      rowsA.push(row.map(v => -v))
      rowsB.push(-rhs)
      rowTypes.push("eq")
    }
  }

  const m = rowsA.length
  const nSlack = rowTypes.filter(t => t === "le" || t === "ge").length
  const nArt = rowTypes.filter(t => t === "ge" || t === "eq").length
  const totalCols = n + nSlack + nArt

  const tableau: Float64Array[] = Array.from({ length: m + 1 }, () => new Float64Array(totalCols + 1))
  const basis = new Int32Array(m).fill(-1)
  let slackCol = n
  let artCol = n + nSlack
  const artColSet = new Set<number>()

  for (let i = 0; i < m; i++) {
    const row = tableau[i]!
    const src = rowsA[i]!
    for (let j = 0; j < n; j++) {
      row[j] = src[j]!
    }
    row[totalCols] = rowsB[i]!
    if (rowTypes[i] === "le") {
      row[slackCol] = 1
      basis[i] = slackCol
      slackCol += 1
    } else if (rowTypes[i] === "ge") {
      row[slackCol] = -1
      slackCol += 1
      row[artCol] = 1
      basis[i] = artCol
      artColSet.add(artCol)
      artCol += 1
    } else {
      row[artCol] = 1
      basis[i] = artCol
      artColSet.add(artCol)
      artCol += 1
    }
  }

  const pivot = (pRow: number, pCol: number): void => {
    const rowP = tableau[pRow]!
    const invPv = 1 / rowP[pCol]!
    for (let j = 0; j <= totalCols; j++) {
      rowP[j] = rowP[j]! * invPv
    }
    for (let r = 0; r <= m; r++) {
      if (r === pRow) continue
      const rowR = tableau[r]!
      const factor = rowR[pCol]!
      if (Math.abs(factor) > 1e-15) {
        for (let j = 0; j <= totalCols; j++) {
          rowR[j] = rowR[j]! - factor * rowP[j]!
        }
      }
    }
    basis[pRow] = pCol
  }

  const runPhase = (activeCols: number): string => {
    const objRow = tableau[m]!
    for (let iter = 0; iter < maxIters; iter++) {
      let enter = -1
      for (let j = 0; j < activeCols; j++) {
        if (objRow[j]! < -tol) {
          enter = j
          break
        }
      }
      if (enter === -1) return "optimal"
      let leave = -1
      let bestRatio = Number.POSITIVE_INFINITY
      for (let i = 0; i < m; i++) {
        const aij = tableau[i]![enter]!
        if (aij > tol) {
          const ratio = tableau[i]![totalCols]! / aij
          if (
            ratio < bestRatio - 1e-12 ||
            (Math.abs(ratio - bestRatio) <= 1e-12 && (leave === -1 || basis[i]! < basis[leave]!))
          ) {
            bestRatio = ratio
            leave = i
          }
        }
      }
      if (leave === -1) return "unbounded"
      pivot(leave, enter)
    }
    return "budget"
  }

  if (artColSet.size > 0) {
    const objRow = tableau[m]!
    objRow.fill(0)
    for (const ac of artColSet) objRow[ac] = 1
    for (let i = 0; i < m; i++) {
      if (artColSet.has(basis[i]!)) {
        const rowI = tableau[i]!
        for (let j = 0; j <= totalCols; j++) {
          objRow[j] = objRow[j]! - rowI[j]!
        }
      }
    }
    const st1 = runPhase(totalCols)
    if (st1 !== "optimal" || -objRow[totalCols]! > 1e-6) {
      return ["infeasible", null, []] as const
    }
    for (let i = 0; i < m; i++) {
      if (artColSet.has(basis[i]!)) {
        const rowI = tableau[i]!
        for (let j = 0; j < n + nSlack; j++) {
          if (Math.abs(rowI[j]!) > tol) {
            pivot(i, j)
            break
          }
        }
      }
    }
  }

  const objRow = tableau[m]!
  objRow.fill(0)
  for (let j = 0; j < n; j++) objRow[j] = c[j]!
  for (let i = 0; i < m; i++) {
    const bi = basis[i]!
    const cb = bi < n ? c[bi]! : 0
    if (Math.abs(cb) > 1e-15) {
      const rowI = tableau[i]!
      for (let j = 0; j <= totalCols; j++) {
        objRow[j] = objRow[j]! - cb * rowI[j]!
      }
    }
  }

  const st2 = runPhase(n + nSlack)
  if (st2 !== "optimal") {
    return [st2, null, []] as const
  }

  const x = Array.from({ length: n }, () => 0)
  for (let i = 0; i < m; i++) {
    const bi = basis[i]!
    if (bi >= 0 && bi < n) {
      x[bi] = Math.max(0, tableau[i]![totalCols]!)
    }
  }
  let obj = 0
  for (let j = 0; j < n; j++) obj += c[j]! * x[j]!
  return ["optimal", obj, x] as const
}

interface BnbNode {
  readonly obj: number
  readonly id: number
  readonly lb: readonly number[]
  readonly ub: readonly number[]
}

function heapPush(heap: BnbNode[], node: BnbNode): void {
  heap.push(node)
  let i = heap.length - 1
  while (i > 0) {
    const p = (i - 1) >> 1
    const parent = heap[p]!
    const cur = heap[i]!
    if (cur.obj < parent.obj || (cur.obj === parent.obj && cur.id < parent.id)) {
      heap[p] = cur
      heap[i] = parent
      i = p
    } else {
      break
    }
  }
}

function heapPop(heap: BnbNode[]): BnbNode | undefined {
  if (heap.length === 0) return undefined
  const top = heap[0]!
  const last = heap.pop()!
  if (heap.length > 0) {
    heap[0] = last
    let i = 0
    const len = heap.length
    while (true) {
      let smallest = i
      const l = 2 * i + 1
      const r = 2 * i + 2
      if (l < len) {
        const ln = heap[l]!
        const sn = heap[smallest]!
        if (ln.obj < sn.obj || (ln.obj === sn.obj && ln.id < sn.id)) smallest = l
      }
      if (r < len) {
        const rn = heap[r]!
        const sn = heap[smallest]!
        if (rn.obj < sn.obj || (rn.obj === sn.obj && rn.id < sn.id)) smallest = r
      }
      if (smallest === i) break
      const tmp = heap[i]!
      heap[i] = heap[smallest]!
      heap[smallest] = tmp
      i = smallest
    }
  }
  return top
}

/** Zero-dependency pure-TS LP/MILP oracle (Two-Phase Simplex + Branch-and-Bound). */
function solvePureTsMilp(problem: SolverProblem): Effect.Effect<OracleSolution, ScriptError> {
  return Effect.gen(function* () {
    const [variables, constraints] = expandCvarForOracle(problem)
    const nOrig = variables.length
    const varIdx = new Map(variables.map((v, i) => [v.name, i]))
    const sign = problem.objective.sense === "minimize" ? 1 : -1

    const baseLb: number[] = []
    const baseUb: number[] = []
    const intIndices: number[] = []
    for (let i = 0; i < nOrig; i++) {
      const v = variables[i]!
      baseLb.push(yield* parseBound(v.lower, 0))
      baseUb.push(yield* parseBound(v.upper, v.kind === "binary" ? 1 : Number.POSITIVE_INFINITY))
      if (v.kind === "binary" || v.kind === "integer") {
        intIndices.push(i)
      }
    }

    const solveLpBounds = (
      lb: readonly number[],
      ub: readonly number[],
    ): readonly [string, number | null, readonly number[]] => {
      const colMap: (readonly [number, number])[] = []
      const shift = Array.from({ length: nOrig }, () => 0)
      for (let i = 0; i < nOrig; i++) {
        if (lb[i]! > ub[i]! + 1e-9) {
          return ["infeasible", null, []] as const
        }
        if (Number.isFinite(lb[i]!)) {
          shift[i] = lb[i]!
          colMap.push([i, 1])
        } else {
          shift[i] = 0
          colMap.push([i, 1])
          colMap.push([i, -1])
        }
      }

      const nCols = colMap.length
      const cVec = Array.from({ length: nCols }, () => 0)
      let objConst = 0
      for (const [name, coeff] of Object.entries(problem.objective.terms)) {
        const idx = varIdx.get(name)!
        const sc = sign * Number(coeff)
        objConst += sc * shift[idx]!
        for (let colJ = 0; colJ < nCols; colJ++) {
          const [vi, sgn] = colMap[colJ]!
          if (vi === idx) cVec[colJ] = cVec[colJ]! + sc * sgn
        }
      }

      const aLe: number[][] = []
      const bLe: number[] = []
      const aEq: number[][] = []
      const bEq: number[] = []

      for (let i = 0; i < nOrig; i++) {
        if (Number.isFinite(ub[i]!)) {
          const row = Array.from({ length: nCols }, () => 0)
          for (let colJ = 0; colJ < nCols; colJ++) {
            const [vi, sgn] = colMap[colJ]!
            if (vi === i) row[colJ] = row[colJ]! + sgn
          }
          aLe.push(row)
          bLe.push(ub[i]! - shift[i]!)
        }
      }

      for (const con of constraints) {
        const row = Array.from({ length: nCols }, () => 0)
        let rhs = Number(con.rhs)
        for (const [name, coeff] of Object.entries(con.terms)) {
          const idx = varIdx.get(name)!
          const cf = Number(coeff)
          rhs -= cf * shift[idx]!
          for (let colJ = 0; colJ < nCols; colJ++) {
            const [vi, sgn] = colMap[colJ]!
            if (vi === idx) row[colJ] = row[colJ]! + cf * sgn
          }
        }
        if (con.sense === "le") {
          aLe.push(row)
          bLe.push(rhs)
        } else if (con.sense === "ge") {
          aLe.push(row.map(v => -v))
          bLe.push(-rhs)
        } else {
          aEq.push(row)
          bEq.push(rhs)
        }
      }

      const [st, lpObj, y] = simplexMinimize(cVec, aLe, bLe, aEq, bEq)
      if (st !== "optimal" || lpObj === null) {
        return [st, null, []] as const
      }
      const x = [...shift]
      for (let colJ = 0; colJ < nCols; colJ++) {
        const [vi, sgn] = colMap[colJ]!
        x[vi] = x[vi]! + sgn * y[colJ]!
      }
      return ["optimal", lpObj + objConst, x] as const
    }

    const constOff = Number(problem.objective.constant ?? 0)
    if (intIndices.length === 0) {
      const [st, obj, x] = solveLpBounds(baseLb, baseUb)
      if (st !== "optimal" || obj === null) {
        return { status: st, objectiveValue: null, solution: {} }
      }
      const solution: Record<string, number> = {}
      for (let i = 0; i < nOrig; i++) solution[variables[i]!.name] = x[i]!
      return { status: "optimal", objectiveValue: sign * obj + constOff, solution }
    }

    let bestObj = Number.POSITIVE_INFINITY
    let bestX: readonly number[] | null = null
    const heap: BnbNode[] = []
    let nodeId = 0
    const [st0, obj0] = solveLpBounds(baseLb, baseUb)
    if (st0 !== "optimal" || obj0 === null) {
      return { status: st0, objectiveValue: null, solution: {} }
    }
    heapPush(heap, { obj: obj0, id: nodeId, lb: baseLb, ub: baseUb })
    let nodes = 0
    while (heap.length > 0 && nodes < 5000) {
      const current = heapPop(heap)!
      if (current.obj >= bestObj - 1e-7) continue
      nodes += 1
      const [st, obj, x] = solveLpBounds(current.lb, current.ub)
      if (st !== "optimal" || obj === null || obj >= bestObj - 1e-7) continue

      let fracIdx = -1
      let bestDist = 0
      for (const idx of intIndices) {
        const dist = Math.abs(x[idx]! - Math.round(x[idx]!))
        if (dist > 1e-6 && dist > bestDist) {
          bestDist = dist
          fracIdx = idx
        }
      }
      if (fracIdx === -1) {
        bestObj = obj
        bestX = x
        continue
      }
      const val = x[fracIdx]!
      const leftUb = [...current.ub]
      leftUb[fracIdx] = Math.min(leftUb[fracIdx]!, Math.floor(val))
      const rightLb = [...current.lb]
      rightLb[fracIdx] = Math.max(rightLb[fracIdx]!, Math.ceil(val))
      nodeId += 1
      heapPush(heap, { obj, id: nodeId, lb: current.lb, ub: leftUb })
      nodeId += 1
      heapPush(heap, { obj, id: nodeId, lb: rightLb, ub: current.ub })
    }

    if (bestX === null) {
      return { status: "infeasible", objectiveValue: null, solution: {} }
    }
    const solution: Record<string, number> = {}
    for (let i = 0; i < nOrig; i++) solution[variables[i]!.name] = bestX[i]!
    return { status: "optimal", objectiveValue: sign * bestObj + constOff, solution }
  })
}

interface BenchmarkInstance {
  readonly instanceId: string
  readonly family: string
  readonly expectedStatus: string
  readonly problem: SolverProblem
  readonly meta: JsonRecord
}

function makeRosteringInstance(
  idx: number,
  nurses: number,
  days: number,
  rng: SeededRng,
  infeasible = false,
): BenchmarkInstance {
  const shifts = ["M", "N"] as const
  const variables: SolverVar[] = []
  const objTerms: Record<string, number> = {}
  const constraints: SolverConstraint[] = []

  for (let n = 0; n < nurses; n++) {
    for (let d = 0; d < days; d++) {
      for (const s of shifts) {
        const vname = `x_n${n}_d${d}_${s}`
        variables.push({ name: vname, kind: "binary" })
        objTerms[vname] = rng.randint(10, 40) + (s === "N" ? 8 : 0)
      }
    }
  }

  for (let n = 0; n < nurses; n++) {
    for (let d = 0; d < days; d++) {
      constraints.push({
        name: `one_shift_n${n}_d${d}`,
        terms: { [`x_n${n}_d${d}_M`]: 1, [`x_n${n}_d${d}_N`]: 1 },
        sense: "le",
        rhs: 1,
      })
    }
  }

  for (let n = 0; n < nurses; n++) {
    for (let d = 0; d < days - 1; d++) {
      constraints.push({
        name: `rest_n${n}_d${d}`,
        terms: { [`x_n${n}_d${d}_N`]: 1, [`x_n${n}_d${d + 1}_M`]: 1 },
        sense: "le",
        rhs: 1,
      })
    }
  }

  const maxShifts = infeasible ? 1 : days
  for (let n = 0; n < nurses; n++) {
    const terms: Record<string, number> = {}
    for (let d = 0; d < days; d++) {
      for (const s of shifts) terms[`x_n${n}_d${d}_${s}`] = 1
    }
    constraints.push({ name: `max_shifts_n${n}`, terms, sense: "le", rhs: maxShifts })
  }

  for (let d = 0; d < days; d++) {
    for (const s of shifts) {
      const demand = infeasible ? nurses : 1
      const terms: Record<string, number> = {}
      for (let n = 0; n < nurses; n++) terms[`x_n${n}_d${d}_${s}`] = 1
      constraints.push({ name: `cover_d${d}_${s}`, terms, sense: "ge", rhs: demand })
    }
  }

  return {
    instanceId: `inrc_roster_${String(idx).padStart(2, "0")}${infeasible ? "_infeasible" : ""}`,
    family: "inrc_curtois_rostering",
    expectedStatus: infeasible ? "infeasible" : "optimal",
    problem: {
      kind: "milp",
      variables,
      constraints,
      objective: { sense: "minimize", terms: objTerms, constant: 0 },
    },
    meta: { nurses, days, shifts: [...shifts] },
  }
}

function makeCvarPoInstance(idx: number, rng: SeededRng, infeasible = false): BenchmarkInstance {
  const nSuppliers = 3
  const integerMode = idx % 2 === 0
  const variables: SolverVar[] = []
  const objTerms: Record<string, number> = {}
  const caps: number[] = []

  for (let s = 0; s < nSuppliers; s++) {
    const cap = rng.randint(30, 60)
    caps.push(cap)
    const unitCost = rng.randint(12, 30)
    variables.push({
      name: `q_s${s}`,
      kind: integerMode ? "integer" : "continuous",
      lower: 0,
      upper: cap,
    })
    objTerms[`q_s${s}`] = unitCost
  }

  const demand = 40
  const allSupplierTerms: Record<string, number> = {}
  for (let s = 0; s < nSuppliers; s++) allSupplierTerms[`q_s${s}`] = 1
  const capSum = caps.reduce((a, b) => a + b, 0)
  const constraints: SolverConstraint[] = [
    { name: "meet_total_demand", terms: allSupplierTerms, sense: "ge", rhs: demand },
    { name: "cap_total_budget_units", terms: allSupplierTerms, sense: "le", rhs: capSum },
  ]

  const probs = [0.4, 0.25, 0.15, 0.1, 0.1] as const
  const scenarios: CvarScenario[] = probs.map((prob, scI) => {
    const coeffs: Record<string, number> = {}
    for (let s = 0; s < nSuppliers; s++) {
      coeffs[`q_s${s}`] = Math.round(rng.randint(1, 5 + scI * 2) * 0.5 * 100) / 100
    }
    return { scenarioId: `sc_${scI}`, probability: prob, coefficients: coeffs, rhs: 0 }
  })

  return {
    instanceId: `cvar_po_${String(idx).padStart(2, "0")}${infeasible ? "_infeasible" : ""}`,
    family: "cvar_po_allocation",
    expectedStatus: infeasible ? "infeasible" : "optimal",
    problem: {
      kind: "milp",
      variables,
      constraints,
      objective: { sense: "minimize", terms: objTerms, constant: 0 },
      cvarConstraints: [
        { name: "po_tail_risk", alphaBps: 9000, maxTailLoss: infeasible ? 5 : 450, scenarios },
      ],
    },
    meta: { demand, caps },
  }
}

function verifyOptimalPlanInLiveCell(
  tools: ToolPaths,
  rosterMeta: JsonRecord,
  rosterSol: Readonly<Record<string, number>>,
): Effect.Effect<readonly [boolean, readonly JsonRecord[]], AppError> {
  const packTs = `import { Schema } from "effect";
import { Norn } from "@norn/authoring";

const ShiftFields = Schema.Struct({
  id: Schema.String,
  nurse_id: Schema.String,
  day_index: Schema.Int,
  morning_assigned: Schema.Int,
  night_assigned: Schema.Int,
});

export const NurseDayPlan = Norn.type({
  name: "roster.NurseDayPlan",
  title: "Admitted nurse shift plan per day",
  version: "1.0.0",
  properties: ShiftFields,
  identity: [{ name: "primary", properties: ["id"] }],
});

export const AtMostOneShiftPerDay = Norn.law("at_most_one_shift_per_day", {
  on: NurseDayPlan,
  must: row =>
    row.morning_assigned >= 0 &&
    row.morning_assigned <= 1 &&
    row.night_assigned >= 0 &&
    row.night_assigned <= 1 &&
    row.morning_assigned + row.night_assigned <= 1,
  because: "A nurse cannot work both Morning and Night shifts on the same day",
});

export const CommitRosterDay = Norn.action({
  id: "roster.plan.commit",
  title: "Commit nurse day shift assignment",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: ShiftFields,
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: NurseDayPlan, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: NurseDayPlan,
    objectIdField: "id",
    writeMode: { kind: "create_only" },
  },
});
`
  return withTempDir("norn-p5-roster-", work =>
    Effect.gen(function* () {
      const bugs: JsonRecord[] = []
      yield* writeFileText(join(work, "roster.ts"), packTs)
      const planner = { userId: "planner", roles: ["member"] }
      const nurses = Number(rosterMeta.nurses ?? 0)
      const days = Number(rosterMeta.days ?? 0)
      const steps: JsonRecord[] = []
      for (let n = 0; n < nurses; n++) {
        for (let d = 0; d < days; d++) {
          const mVal = Math.round(rosterSol[`x_n${n}_d${d}_M`] ?? 0)
          const nVal = Math.round(rosterSol[`x_n${n}_d${d}_N`] ?? 0)
          steps.push({
            op: "action",
            actionId: "roster.plan.commit",
            idempotencyKey: `commit-n${n}-d${d}`,
            actor: planner,
            input: { id: `N${n}-D${d}`, nurse_id: `N${n}`, day_index: d, morning_assigned: mVal, night_assigned: nVal },
            expect: { ok: true, assertReceipt: true },
          })
        }
      }
      steps.push({
        op: "list_objects",
        type: "roster.NurseDayPlan",
        actor: planner,
        expect: { ok: true, count: nurses * days },
      })
      const scenarioPath = join(work, "roster_commit.scenario.json")
      yield* writeFileText(
        scenarioPath,
        JSON.stringify({
          name: "p5-optimal-roster-live-cell",
          org: "org_bench",
          env: "bench",
          clockMs: 1_796_000_000_000,
          pack: { source: "roster.ts" },
          steps,
        }),
      )
      const proc = yield* runCmd([tools.nornCli, "test", "--json", scenarioPath], { cwd: work })
      if (proc.exitCode !== 0) {
        bugs.push({
          pillar: 5,
          component: "optimal_roster_live_cell_commit",
          stdout: proc.stdout.trim(),
          stderr: proc.stderr.trim(),
        })
        return [false, bugs] as const
      }
      return [true, bugs] as const
    }),
  )
}

function runCordOcrQuarantine(tools: ToolPaths): Effect.Effect<readonly [JsonRecord, readonly JsonRecord[]], AppError> {
  const rng = seededRng(505)
  const cordPackTs = `import { Schema } from "effect";
import { Norn } from "@norn/authoring";

export const IdentifiedReceipt = Norn.interfaceType({
  name: "cord.IdentifiedReceipt",
  title: "Identified OCR receipt",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String }),
});

export const OcrReceipt = Norn.type({
  name: "cord.OcrReceipt",
  title: "CORD-shaped scanned receipt",
  version: "1.0.0",
  implements: [IdentifiedReceipt],
  properties: Schema.Struct({
    id: Schema.String,
    merchant: Schema.String,
    line_sum_cents: Schema.Int,
    subtotal_cents: Schema.Int,
    tax_cents: Schema.Int,
    grand_total_cents: Schema.Int,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
});

export const LineSumMatchesSubtotal = Norn.law("line_sum_matches_subtotal", {
  on: OcrReceipt,
  must: r => r.line_sum_cents === r.subtotal_cents,
  because: "OCR sum of extracted line totals must equal extracted subtotal",
});

export const ArithmeticGrandTotal = Norn.law("arithmetic_grand_total", {
  on: OcrReceipt,
  must: r => r.subtotal_cents + r.tax_cents === r.grand_total_cents,
  because: "OCR subtotal plus tax must exactly equal printed grand total",
});

export const NonNegativeTaxAndPositiveTotal = Norn.law("non_negative_tax_and_positive_total", {
  on: OcrReceipt,
  must: r => r.tax_cents >= 0 && r.grand_total_cents > 0 && r.subtotal_cents > 0,
  because: "OCR tax cannot be negative and receipt totals must be strictly positive",
});

export const Source = Norn.sourceSchema({
  id: "cord.ocr.source",
  title: "Synthetic CORD OCR extractor feed",
  version: "1.0.0",
  source: { system: "cord-ocr", instance: "v1" },
  observedAt: "2026-11-05T00:00:00Z",
  adapter: { name: "ocr-csv", version: "1.0.0" },
  rawMetadata: {
    uri: "evidence://cord/ocr-batch",
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
  },
  datasets: [{ id: "Receipts", nativeName: "Receipts", kind: "table" }],
  fields: [
    { dataset: "Receipts", name: "id", ordinal: 0, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "merchant", ordinal: 1, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "line_sum_cents", ordinal: 2, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "subtotal_cents", ordinal: 3, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "tax_cents", ordinal: 4, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "grand_total_cents", ordinal: 5, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
  ],
});

const RowInput = Schema.Struct({
  id: Schema.String,
  merchant: Schema.String,
  line_sum_cents: Schema.Int,
  subtotal_cents: Schema.Int,
  tax_cents: Schema.Int,
  grand_total_cents: Schema.Int,
});

export const ReceiptMapping = Norn.mapping({
  id: "cord.receipt.mapping",
  title: "CORD OCR receipt mapping",
  version: "1.0.0",
  source: Source,
  interfaces: [IdentifiedReceipt],
  maps: [
    {
      id: "receipt",
      source: { dataset: "Receipts" },
      target: { type: OcrReceipt, interface: IdentifiedReceipt },
      subject: Norn.expression(RowInput, input => input.id),
      sourceRecord: Norn.expression(RowInput, input => input.id),
      properties: [
        { property: "id", value: Norn.expression(RowInput, input => input.id) },
        { property: "merchant", value: Norn.expression(RowInput, input => input.merchant) },
        { property: "line_sum_cents", value: Norn.expression(RowInput, input => input.line_sum_cents) },
        { property: "subtotal_cents", value: Norn.expression(RowInput, input => input.subtotal_cents) },
        { property: "tax_cents", value: Norn.expression(RowInput, input => input.tax_cents) },
        { property: "grand_total_cents", value: Norn.expression(RowInput, input => input.grand_total_cents) },
      ],
    },
  ],
});
`
  const cleanRows: (readonly [string, string, number, number, number, number])[] = []
  for (let i = 1; i <= 16; i++) {
    const sub = rng.randint(500, 15000)
    const tax = Math.floor((sub * 8) / 100)
    cleanRows.push([`CORD-OK-${String(i).padStart(2, "0")}`, `Cafe-${String(i).padStart(2, "0")}`, sub, sub, tax, sub + tax])
  }
  const corruptedRows: readonly (readonly [string, string, number, number, number, number, number])[] = [
    ["CORD-BAD-01", "OCR-LineDrift-1", 2500, 2400, 200, 2600, 1],
    ["CORD-BAD-02", "OCR-TotalDrift-2", 3000, 3000, 240, 3940, 1],
    ["CORD-BAD-03", "OCR-NegTax-3", 4000, 4000, -150, 3850, 1],
    ["CORD-BAD-04", "OCR-NegTaxAndSum-4", 4000, 4000, -100, 4100, 2],
    ["CORD-BAD-05", "OCR-DigitDrop-5", 12500, 1250, 100, 1350, 1],
    ["CORD-BAD-06", "OCR-ZeroTotal-6", 0, 0, 0, 0, 1],
    ["CORD-BAD-07", "OCR-AllBroken-7", 9999, 5000, -50, 1234, 3],
    ["CORD-BAD-08", "OCR-ExtraZero-8", 1800, 1800, 144, 19440, 1],
  ]

  const csvText = [
    "id,merchant,line_sum_cents,subtotal_cents,tax_cents,grand_total_cents",
    ...cleanRows.map(r => r.join(",")),
    ...corruptedRows.map(([rid, merch, ls, sub, tax, gt]) => `${rid},${merch},${ls},${sub},${tax},${gt}`),
  ].join("\n") + "\n"
  const csvSha = sha256Hex(csvText)

  const owner = { userId: "owner", roles: ["owner"] }
  const reader = { userId: "reader", roles: ["member"] }
  const reviewer = { userId: "reviewer", roles: ["admin"] }

  const steps: JsonRecord[] = [
    {
      op: "upload",
      actor: owner,
      fileName: "cord_ocr_batch.csv",
      contentType: "text/csv",
      text: csvText,
      sha256: csvSha,
      mapping: "cord.receipt.mapping",
      dataset: "Receipts",
      expect: { ok: true, outputContains: { rows: cleanRows.length + corruptedRows.length } },
    },
    { op: "list_objects", type: "cord.OcrReceipt", actor: reader, expect: { ok: true, count: cleanRows.length } },
  ]
  for (const [rid, , , , , , findings] of corruptedRows) {
    steps.push({ op: "assert_quarantine", type: "cord.OcrReceipt", id: rid, actor: reviewer, quarantined: true, findingCount: findings })
    steps.push({ op: "get_object", type: "cord.OcrReceipt", id: rid, actor: reader, expect: { ok: false, refusalCode: "object.not_found" } })
  }

  return withTempDir("norn-p5-cord-", work =>
    Effect.gen(function* () {
      const bugs: JsonRecord[] = []
      yield* writeFileText(join(work, "cord.ts"), cordPackTs)
      const scenarioPath = join(work, "cord_ocr.scenario.json")
      yield* writeFileText(
        scenarioPath,
        JSON.stringify({
          name: "p5-cord-ocr-quarantine",
          org: "org_bench",
          env: "bench",
          clockMs: 1_796_000_000_000,
          pack: { source: "cord.ts" },
          steps,
        }),
      )
      const proc = yield* runCmd([tools.nornCli, "test", "--json", scenarioPath], { cwd: work })
      const ocrOk = proc.exitCode === 0
      if (!ocrOk) {
        bugs.push({ pillar: 5, component: "cord_ocr_quarantine", stdout: proc.stdout.trim(), stderr: proc.stderr.trim() })
      }
      const metrics: JsonRecord = {
        cord_total_rows: cleanRows.length + corruptedRows.length,
        cord_clean_rows_admitted: ocrOk ? cleanRows.length : 0,
        cord_corrupted_rows_quarantined: ocrOk ? corruptedRows.length : 0,
        cord_silent_bad_promotion_rate: ocrOk ? 0 : 1,
      }
      return [metrics, bugs] as const
    }),
  )
}

export function runPillar5(tools: ToolPaths): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const rng = seededRng(500)
    const bugs: JsonRecord[] = []

    const instances: readonly BenchmarkInstance[] = [
      makeRosteringInstance(1, 3, 2, rng, false),
      makeRosteringInstance(2, 3, 3, rng, false),
      makeRosteringInstance(3, 4, 2, rng, false),
      makeRosteringInstance(4, 4, 3, rng, false),
      makeRosteringInstance(5, 3, 3, rng, false),
      makeRosteringInstance(6, 2, 2, rng, true),
      makeCvarPoInstance(1, rng, false),
      makeCvarPoInstance(2, rng, false),
      makeCvarPoInstance(3, rng, false),
      makeCvarPoInstance(4, rng, false),
      makeCvarPoInstance(5, rng, false),
      makeCvarPoInstance(6, rng, true),
    ]

    let parityMatches = 0
    let maxObjDiff = 0
    let maxConstraintResidual = 0
    let cvarCertsChecked = 0
    let cvarCertsSatisfied = 0
    let firstOptimalRoster: readonly [JsonRecord, Readonly<Record<string, number>>] | undefined
    const instanceResults: JsonRecord[] = []

    for (const inst of instances) {
      const iid = inst.instanceId
      const nornRes = yield* runJsonOracle(tools.solverOracleCli, inst.problem as unknown as JsonRecord)
      const oracleRes = yield* solvePureTsMilp(inst.problem)

      const nornStatus = String(nornRes.status ?? "")
      const oracleStatus = oracleRes.status
      const statusMatch = nornStatus === oracleStatus && nornStatus === inst.expectedStatus

      let objDiff: number | null = null
      let objMatch = true
      if (nornStatus === "optimal" && oracleStatus === "optimal" && oracleRes.objectiveValue !== null) {
        const nObj = Number(nornRes.objectiveValue)
        const oObj = oracleRes.objectiveValue
        objDiff = Math.abs(nObj - oObj)
        maxObjDiff = Math.max(maxObjDiff, objDiff)
        objMatch = objDiff <= 1e-6
        const residual = Number(nornRes.maxConstraintViolation ?? 0)
        maxConstraintResidual = Math.max(maxConstraintResidual, residual)
        if (residual > 1e-6) objMatch = false
        if (inst.family === "inrc_curtois_rostering" && firstOptimalRoster === undefined && isRecord(nornRes.solution)) {
          const sol: Record<string, number> = {}
          for (const [k, v] of Object.entries(nornRes.solution)) {
            sol[k] = Number(v)
          }
          firstOptimalRoster = [inst.meta, sol]
        }
      }

      const certs = Array.isArray(nornRes.cvarCertificates) ? nornRes.cvarCertificates.filter(isRecord) : []
      for (const cert of certs) {
        cvarCertsChecked += 1
        if (cert.satisfied === true) {
          cvarCertsSatisfied += 1
        } else {
          objMatch = false
          bugs.push({ pillar: 5, component: `cvar_cert_${iid}`, certificate: cert })
        }
      }

      const ok = statusMatch && objMatch
      if (ok) {
        parityMatches += 1
      } else {
        bugs.push({
          pillar: 5,
          component: `solver_parity_${iid}`,
          expectedStatus: inst.expectedStatus,
          nornStatus,
          oracleStatus,
          nornObj: nornRes.objectiveValue ?? null,
          oracleObj: oracleRes.objectiveValue,
          objDiff,
        })
      }

      instanceResults.push({
        id: iid,
        family: inst.family,
        norn_status: nornStatus,
        oracle_status: oracleStatus,
        norn_obj: nornRes.objectiveValue ?? null,
        oracle_obj: oracleRes.objectiveValue,
        obj_diff: objDiff,
        passed: ok,
      })
    }

    let liveCellOk = false
    if (firstOptimalRoster !== undefined) {
      const [ok, liveBugs] = yield* verifyOptimalPlanInLiveCell(tools, firstOptimalRoster[0], firstOptimalRoster[1])
      liveCellOk = ok
      bugs.push(...liveBugs)
    } else {
      bugs.push({ pillar: 5, component: "live_cell_roster", detail: "No optimal roster found" })
    }

    const [ocrMetrics, ocrBugs] = yield* runCordOcrQuarantine(tools)
    bugs.push(...ocrBugs)

    const passed =
      parityMatches === instances.length &&
      cvarCertsChecked === cvarCertsSatisfied &&
      cvarCertsChecked >= 5 &&
      liveCellOk &&
      ocrMetrics.cord_silent_bad_promotion_rate === 0 &&
      bugs.length === 0

    return {
      pillar: 5,
      name: "solver_cross_oracle_and_cord_ocr_quarantine",
      seed: SEED,
      passed,
      metrics: {
        oracle_backend: "pure_ts_exact_simplex_bnb",
        solver_instances_total: instances.length,
        solver_instances_parity_passed: parityMatches,
        solver_max_objective_diff: maxObjDiff,
        solver_max_constraint_residual: maxConstraintResidual,
        cvar_certificates_verified: cvarCertsChecked,
        cvar_certificates_satisfied: cvarCertsSatisfied,
        optimal_roster_live_cell_law_conformance: liveCellOk,
        ...ocrMetrics,
      },
      instances: instanceResults,
      bugs,
    }
  })
}

const main = Effect.gen(function* () {
  const tools = yield* discoverTools()
  const result = yield* runPillar5(tools)
  yield* writeLine(stringifySorted(result))
  return result.passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
