import * as Schema from "effect/Schema"
import { actOnSchedule, blankSchedule, noRule, previewSchedule, type SchedulePlan, type ScheduleResult } from "./assign.ts"
import { actBudget, blankBudget, previewBudget, type BudgetResult, type BudgetView } from "./budget.ts"
import { decodeStrict } from "./studio-schema.ts"

const Asked = Schema.Union([
  Schema.Struct({ budget: Schema.Tuple([Schema.Unknown]), schedule: Schema.Tuple([]) }),
  Schema.Struct({ budget: Schema.Tuple([]), schedule: Schema.Tuple([Schema.Unknown]) }),
])

export type PlanningView = { budget: BudgetView; schedule: SchedulePlan }
export type PlanningResult = BudgetResult & ScheduleResult

export function previewPlanning(facts: string, raw: unknown): PlanningView {
  const { budget, schedule } = decodeStrict(Asked, raw)
  return budget.length ? { budget: previewBudget(facts, budget[0]), schedule: blankSchedule() } : { budget: blankBudget(), schedule: previewSchedule(facts, schedule[0]) }
}

export async function actPlanning(send: Parameters<typeof actBudget>[0], adapters: Parameters<typeof actBudget>[1], page: string, pin: string, facts: string, raw: unknown, step: string, text: string, attempt: string): Promise<PlanningResult> {
  const { budget, schedule } = decodeStrict(Asked, raw)
  return budget.length ? { answer: "", cells: "", block: "", rule: noRule(), attempt: "", ...await actBudget(send, adapters, page, pin, facts, budget[0], step, text) }
    : { saved: 0, ...await actOnSchedule(send, adapters, page, pin, facts, schedule[0], step, text, attempt) }
}
