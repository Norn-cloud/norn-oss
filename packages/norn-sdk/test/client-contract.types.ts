import type { ObjectFields } from "../src/legacy/index.ts"
import type { client, effect, part } from "./resources.types.ts"
import type { ml, tracking } from "../../../tools/norn-ts/fixtures/codegen/usage.ts"
import type { ActionMap as MlActions, ObjectMap as MlObjects } from "../../../tools/norn-ts/fixtures/codegen/ml.d.ts"
import type { ActionMap as TrackingActions, ObjectMap as TrackingObjects } from "../../../tools/norn-ts/fixtures/codegen/tracking.d.ts"

type Require<T extends true> = T
type Equal<A, B> = (<X>() => X extends A ? 1 : 2) extends <X>() => X extends B ? 1 : 2 ? true : false
type Every<T> = false extends T[keyof T] ? false : true
type Args<F> = F extends (...args: infer P) => unknown ? P : never
type Inputs<M extends { readonly [K in keyof M]: { readonly input: unknown; readonly output: object } }, Sent extends { readonly [K in keyof M]: unknown }> = Every<{ readonly [A in keyof M]:
  Equal<Sent[A], M[A]["input"]> extends true ? 42 extends Sent[A] ? false : "hi" extends Sent[A] ? false : true : false }>
type Text<T> = Exclude<T, null | undefined> extends string ? true : false
type Register = TrackingActions["tracking.parcel.register"]["input"]
type Parcel = ObjectFields<TrackingObjects, "tracking.Parcel">
type CrossBorder = ObjectFields<TrackingObjects, "tracking.CrossBorderParcel">
type Run = ObjectFields<MlObjects, "ml.TrainingRun">
type Condition<T extends keyof TrackingObjects> = NonNullable<NonNullable<Args<typeof client.objects.query<T>>[1]>["filter"]>["all"][number]
type Value<P extends Condition<"tracking.Parcel">["property"]> = Extract<Condition<"tracking.Parcel">, { readonly property: P }>["value"]
type Read<T extends keyof TrackingObjects> = Extract<Awaited<ReturnType<typeof client.objects.get<T>>>, { readonly kind: "document" }>["document"]
type Fields<D> = D extends { readonly withheld: false; readonly values: infer V } ? keyof V : never
type Part = Args<typeof client.put<typeof part>>[1]["path"]["index"]

export type ClientContract = [
  Require<Inputs<MlActions, { readonly [A in keyof MlActions]: Args<typeof ml.call<A>>[1] }>>,
  Require<Inputs<TrackingActions, { readonly [A in keyof TrackingActions]: Args<typeof tracking.call<A>>[1] }>>,
  Require<Inputs<TrackingActions, { readonly [A in keyof TrackingActions]: Args<typeof tracking.intent<A>>[1] }>>,
  Require<Inputs<TrackingActions, { readonly [A in keyof TrackingActions]: Args<typeof client.scenarios.call<A>>[2] }>>,
  Require<Inputs<TrackingActions, { readonly [A in keyof TrackingActions]: Args<typeof effect.scenarios.call<A>>[2] }>>,
  Require<Equal<Args<typeof ml.call>[0], keyof MlActions>>,
  Require<Equal<Args<typeof tracking.call>[0], keyof TrackingActions>>,
  Require<Equal<Args<typeof tracking.intent>[0], keyof TrackingActions>>,
  Require<Equal<Args<typeof client.scenarios.call>[1], keyof TrackingActions>>,
  Require<Equal<Args<typeof effect.scenarios.call>[1], keyof TrackingActions>>,
  Require<Record<never, never> extends Args<typeof tracking.call>[2] ? false : true>,
  Require<Equal<MlActions["ml.queue.claim" | "ml.scheduler.heartbeat"]["input"][string], never>>,
  Require<"registered_by" extends keyof Register ? false : true>,
  Require<Equal<Register["carrier"], "road" | "air" | "sea">>,
  Require<Text<Register["weight_kg"] | Parcel["weight_kg"] | CrossBorder["weight_kg"] | Run["accuracy"] | Run["learning_rate"]>>,
  Require<Text<MlActions["ml.run.record"]["input"]["accuracy"] | MlActions["ml.run.start"]["input"]["budget"]["max_cost"]>>,
  Require<Equal<MlActions["ml.run.start"]["input"]["tags"][number], string>>,
  Require<Equal<Exclude<keyof CrossBorder, keyof Parcel>, "customs_code">>,
  Require<CrossBorder extends Parcel ? true : false>,
  Require<string extends NonNullable<Run["window"]> ? false : true>,
  Require<Equal<Args<typeof client.objects.query>[0], keyof TrackingObjects>>,
  Require<Equal<Condition<"tracking.Parcel">["property"], keyof Parcel>>,
  Require<Equal<Condition<"tracking.CrossBorderParcel">["property"], keyof CrossBorder>>,
  Require<Equal<Extract<Value<"fragile">, boolean | string>, boolean>>,
  Require<Equal<Fields<Read<"tracking.Parcel">>, keyof Parcel>>,
  Require<{ readonly query: string } extends Args<typeof client.questions.evaluate>[0] ? false : true>,
  Require<{ readonly choice: "approve" } extends Args<typeof client.decisions.decide>[1] ? false : true>,
  Require<Equal<Part, number>>,
]
