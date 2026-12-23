import load from "highs"
import type { AssignProblem } from "../exact/assign-plan.ts"
import { assignSolver } from "./assign-solver.ts"

declare const self: Worker

const ready = load().then(highs => assignSolver(highs))
self.onmessage = async (event: MessageEvent<{ problem: AssignProblem; seconds: number }>) => {
  try { self.postMessage({ ok: true, result: (await ready)(event.data.problem, event.data.seconds) }) }
  catch (error) { self.postMessage({ ok: false, message: error instanceof Error ? error.message : "The solver stopped" }) }
}
