import type { machine, uiSdk } from "../src/builder/widget.ts"
import { Norn, T, type LifecycleEndings, type LifecycleOutcome, type ObjectDef } from "../src/v2/index.ts"

type Require<T extends true> = T
type Transition = Parameters<typeof machine<"idle" | "pending", "accepted">>[0]["transitions"][number]
type Dialog = NonNullable<Parameters<typeof uiSdk<"dialog">>[2]>
type Alert = NonNullable<Parameters<typeof uiSdk<"alert-dialog">>[2]>
const pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org"], access: "pay.ops" })
const Payout = Norn.object(pay, { name: "Payout", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled", "rejected"], initial: "pending", endings: { settled: "completed", rejected: "cancelled" } } })
const WirePayout = Norn.object(pay, { name: "WirePayout", extends: Payout, properties: { iban: T.text({ maxBytes: 34 }) } })
type PayoutStates = NonNullable<(typeof WirePayout)["lifecycle"]>["states"][number]
export type AuthoringContract = [
  Require<Transition["on"] extends "accepted" ? true : false>,
  Require<Transition["from" | "target"] extends "idle" | "pending" ? true : false>,
  Require<Extract<keyof NonNullable<Dialog["props"]>, "onOpenChange" | "open"> extends never ? true : false>,
  Require<"sideways" extends keyof NonNullable<Alert["props"]> ? false : true>,
  Require<"no-such-primitive" extends Parameters<typeof uiSdk>[1] ? false : true>,
  Require<typeof Payout extends ObjectDef ? true : false>,
  Require<PayoutStates extends "pending" | "settled" | "rejected" ? ("pending" | "settled" | "rejected" extends PayoutStates ? true : false) : false>,
  Require<keyof LifecycleEndings<"a" | "b"> extends "a" | "b" ? true : false>,
  Require<"done" extends LifecycleOutcome ? false : true>,
]
