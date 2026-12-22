import * as Schema from "effect/Schema"
import { actOnSchedule, blankSchedule, noRule, previewSchedule, type SchedulePlan, type ScheduleResult } from "./assign.ts"
import { actBudget, blankBudget, previewBudget, type BudgetResult, type BudgetView } from "./budget.ts"
import { actOnCounter, blankCounter, noCounter, previewCounter, type CounterResult, type CounterView } from "./counter.ts"
import { decodeStrict } from "./studio-schema.ts"

const none = Schema.Tuple([]), one = Schema.Tuple([Schema.Unknown])
const Asked = Schema.Union([
  Schema.Struct({ budget: one, schedule: none, counter: none }),
  Schema.Struct({ budget: none, schedule: one, counter: none }),
  Schema.Struct({ budget: none, schedule: none, counter: one }),
])

export type PlanningView = { budget: BudgetView; schedule: SchedulePlan; counter: CounterView }
export type PlanningResult = BudgetResult & ScheduleResult & CounterResult

export function previewPlanning(facts: string, raw: unknown): PlanningView {
  const { budget, schedule, counter } = decodeStrict(Asked, raw)
  return { budget: budget.length ? previewBudget(facts, budget[0]) : blankBudget(), schedule: schedule.length ? previewSchedule(facts, schedule[0]) : blankSchedule(),
    counter: counter.length ? previewCounter(facts, counter[0]) : blankCounter() }
}

export async function actPlanning(send: Parameters<typeof actBudget>[0], adapters: Parameters<typeof actBudget>[1], page: string, pin: string, facts: string, raw: unknown, step: string, text: string): Promise<PlanningResult> {
  const { budget, schedule, counter } = decodeStrict(Asked, raw), blank = { answer: "", cells: "", block: "", message: "", saved: 0, rule: noRule(), ...noCounter() }
  if (counter.length) return { ...blank, ...await actOnCounter(send, adapters, page, pin, facts, counter[0], step, text) }
  return budget.length ? { ...blank, ...await actBudget(send, adapters, page, pin, facts, budget[0], step, text) }
    : { ...blank, ...await actOnSchedule(send, adapters, page, pin, facts, schedule[0], step, text) }
}
