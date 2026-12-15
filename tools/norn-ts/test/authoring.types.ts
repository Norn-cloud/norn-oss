import { Norn, T, type LifecycleEndings, type LifecycleOutcome, type ObjectDef } from "../src/v2/index.ts"

type Require<T extends true> = T
const pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org"], access: "pay.ops" })
const Payout = Norn.object(pay, { name: "Payout", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled", "rejected"], initial: "pending", endings: { settled: "completed", rejected: "cancelled" } } })
const WirePayout = Norn.object(pay, { name: "WirePayout", extends: Payout, properties: { iban: T.text({ maxBytes: 34 }) } })
type PayoutStates = NonNullable<(typeof WirePayout)["lifecycle"]>["states"][number]
export type AuthoringContract = [
  Require<typeof Payout extends ObjectDef ? true : false>,
  Require<PayoutStates extends "pending" | "settled" | "rejected" ? ("pending" | "settled" | "rejected" extends PayoutStates ? true : false) : false>,
  Require<keyof LifecycleEndings<"a" | "b"> extends "a" | "b" ? true : false>,
  Require<"done" extends LifecycleOutcome ? false : true>,
]
