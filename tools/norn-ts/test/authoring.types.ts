import type { machine, uiSdk } from "../src/builder/widget.ts"

type Require<T extends true> = T
type Transition = Parameters<typeof machine<"idle" | "pending", "accepted">>[0]["transitions"][number]
type Dialog = NonNullable<Parameters<typeof uiSdk<"dialog">>[2]>
type Alert = NonNullable<Parameters<typeof uiSdk<"alert-dialog">>[2]>
export type AuthoringContract = [
  Require<Transition["on"] extends "accepted" ? true : false>,
  Require<Transition["from" | "target"] extends "idle" | "pending" ? true : false>,
  Require<Extract<keyof NonNullable<Dialog["props"]>, "onOpenChange" | "open"> extends never ? true : false>,
  Require<"sideways" extends keyof NonNullable<Alert["props"]> ? false : true>,
  Require<"no-such-primitive" extends Parameters<typeof uiSdk>[1] ? false : true>,
]
