import * as Schema from "effect/Schema"
import type { ObjectDef, QualifiedId, ViewColumn, ViewDef } from "@norn/authoring/v2"

const Strict = { onExcessProperty: "error" as const }
const maxIdentifierLength = 64
const maxViewIdLength = 128
const maxMetricColumns = 12
const columnPattern = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/
const viewIdPattern = /^[A-Za-z][A-Za-z0-9_-]{0,63}\.[A-Za-z][A-Za-z0-9_-]{0,63}$/

const Column = Schema.String.check(Schema.isMaxLength(maxIdentifierLength), Schema.isPattern(columnPattern))
const ViewId = Schema.String.check(Schema.isMaxLength(maxViewIdLength), Schema.isPattern(viewIdPattern))
const MetricColumns = Schema.Array(Column).check(
  Schema.isMinLength(1),
  Schema.isMaxLength(maxMetricColumns),
  Schema.isUnique(),
)

const MetricsWidgetSchema = Schema.Struct({
  kind: Schema.Literal("metrics"),
  view: ViewId,
  columns: MetricColumns,
})

const ChartWidgetSchema = Schema.Struct({
  kind: Schema.Literal("chart"),
  view: ViewId,
  label: Column,
  value: Column,
  chartKind: Schema.optionalKey(Schema.Literals(["bar","line","waterfall"])),
})

const scheduleFields = {
  view: ViewId,
  title: Column,
  start: Column,
  end: Schema.optionalKey(Column),
  group: Schema.optionalKey(Column),
}

const GalleryWidgetSchema = Schema.Struct({
  kind: Schema.Literal("gallery"),
  view: ViewId,
  title: Column,
  image: Column,
  subtitle: Schema.optionalKey(Column),
})

export const ViewWidgetSchema = Schema.Union([
  MetricsWidgetSchema,
  ChartWidgetSchema,
  Schema.Struct({ kind: Schema.Literal("calendar"), ...scheduleFields }),
  Schema.Struct({ kind: Schema.Literal("roster"), ...scheduleFields }),
  Schema.Struct({ kind: Schema.Literal("timeline"), ...scheduleFields }),
  GalleryWidgetSchema,
])

export type ViewWidget = typeof ViewWidgetSchema.Type

export function isWidgetKind(kind:string):kind is ViewWidget["kind"] {
  return ViewWidgetSchema.members.some(member=>member.fields.kind.literal===kind)
}

const decodeWidget = Schema.decodeUnknownSync(ViewWidgetSchema, Strict)

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false
  const prototype = Object.getPrototypeOf(value)
  if (prototype !== Object.prototype && prototype !== null) return false
  return Reflect.ownKeys(value).every(key => {
    if (typeof key !== "string" || key === "__proto__") return false
    const descriptor = Object.getOwnPropertyDescriptor(value, key)
    return !!descriptor && descriptor.enumerable && Object.hasOwn(descriptor, "value")
  })
}

function isDenseArray(value: unknown): value is unknown[] {
  if (!Array.isArray(value) || Object.getPrototypeOf(value) !== Array.prototype) return false
  if (Reflect.ownKeys(value).length !== value.length + 1) return false
  for (let i = 0; i < value.length; i++) {
    const descriptor = Object.getOwnPropertyDescriptor(value, i)
    if (!descriptor || !descriptor.enumerable || !Object.hasOwn(descriptor, "value")) return false
  }
  return true
}

export function viewWidget(raw: unknown): ViewWidget {
  if (!isPlainObject(raw)) throw Error("Invalid view widget")
  if (raw.kind === "metrics" && !isDenseArray(raw.columns)) throw Error("Invalid view widget")
  const decoded = decodeWidget(raw)
  if (decoded.kind === "metrics") return { kind: "metrics", view: decoded.view, columns: [...decoded.columns] }
  return { ...decoded }
}

type Flat<T> = { readonly [K in keyof T]: T[K] } & {}

export type LiteralViewId<Id extends string> =
  0 extends 1 & Id
    ? never
    : string extends Id
      ? never
      : Id extends `${infer NS}.${infer Name}`
        ? "" extends NS
          ? never
          : "" extends Name
            ? never
            : string extends NS
              ? never
              : string extends Name
                ? never
                : Name extends `${string}.${string}`
                  ? never
                  : Id
        : never

export type ViewColumnKey<S> =
  0 extends 1 & S
    ? never
    : [S] extends [Readonly<Record<string, unknown>>]
      ? string extends keyof S
        ? never
        : keyof S & string
      : never

export type StrictView<
  Id extends QualifiedId,
  D extends ObjectDef,
  S extends Readonly<Record<string, ViewColumn<D>>>,
> = ViewDef<Id, D, S> & (
  [LiteralViewId<Id>] extends [never]
    ? never
    : [ViewColumnKey<S>] extends [never]
      ? never
      : unknown
)

type AnyKeys<O> = {
  [K in keyof O]: 0 extends 1 & O[K] ? K : never
}[keyof O]

export type ExactOptions<O, Shape> = O & {
  readonly [K in Exclude<keyof NoInfer<O>, keyof Shape> | AnyKeys<NoInfer<O>>]: never
}

type DistinctColumns<T extends readonly unknown[], Seen extends string = never> =
  0 extends 1 & T
    ? never
    : T extends readonly []
      ? unknown
      : T extends readonly [infer Head, ...infer Tail]
        ? 0 extends 1 & Head
          ? never
          : Head extends string
            ? string extends Head
              ? never
              : Head extends Seen
                ? never
                : DistinctColumns<Tail, Seen | Head>
            : never
        : never

type OptionalKeyField<O, K extends keyof O> =
  {} extends Pick<O, K>
    ? { readonly [P in K]?: Exclude<O[P], undefined> }
    : { readonly [P in K]: Exclude<O[P], undefined> }

export type MetricsOptions<Col extends string> = {
  readonly columns: readonly [Col, ...Col[]]
}

export type ExactMetricsOptions<O extends MetricsOptions<Col>, Col extends string> =
  ExactOptions<O, MetricsOptions<Col>> & (
    [DistinctColumns<NoInfer<O>["columns"]>] extends [never]
      ? { readonly columns: never }
      : unknown
  )

export type ChartOptions<Col extends string> = {
  readonly label: Col
  readonly value: Col
  readonly kind?: "bar" | "line" | "waterfall"
}

export type ScheduleOptions<Col extends string> = {
  readonly title: Col
  readonly start: Col
  readonly end?: Col
  readonly group?: Col
}

export type GalleryOptions<Col extends string> = {
  readonly title: Col
  readonly image: Col
  readonly subtitle?: Col
}

export type MetricsWidget<View extends string, Columns extends readonly [string, ...string[]]> = {
  readonly kind: "metrics"
  readonly view: View
  readonly columns: readonly [...Columns]
}

export type ChartWidget<View extends string, O extends ChartOptions<string>> = {
  readonly kind: "chart"
  readonly view: View
  readonly label: O["label"]
  readonly value: O["value"]
} & (O extends { readonly kind: infer K } ? { readonly chartKind: K } : {})

export type ScheduleWidget<
  Kind extends "calendar" | "roster" | "timeline",
  View extends string,
  O extends ScheduleOptions<string>,
> = Flat<
  {
    readonly kind: Kind
    readonly view: View
    readonly title: O["title"]
    readonly start: O["start"]
  } & ("end" extends keyof O ? OptionalKeyField<O, "end"> : unknown)
    & ("group" extends keyof O ? OptionalKeyField<O, "group"> : unknown)
>

export type GalleryWidget<View extends string, O extends GalleryOptions<string>> = Flat<
  {
    readonly kind: "gallery"
    readonly view: View
    readonly title: O["title"]
    readonly image: O["image"]
  } & ("subtitle" extends keyof O ? OptionalKeyField<O, "subtitle"> : unknown)
>

function readView(raw: unknown): { readonly viewId: string; readonly select: Readonly<Record<string, unknown>> } {
  if (!isPlainObject(raw)) throw Error("Invalid view definition")
  const kind = Object.getOwnPropertyDescriptor(raw, "kind")
  const viewId = Object.getOwnPropertyDescriptor(raw, "viewId")
  const select = Object.getOwnPropertyDescriptor(raw, "select")
  if (!kind || !Object.hasOwn(kind, "value") || kind.value !== "view" ||
      !viewId || !Object.hasOwn(viewId, "value") || typeof viewId.value !== "string" ||
      !select || !Object.hasOwn(select, "value") || !isPlainObject(select.value))
    throw Error("Invalid view definition")
  return { viewId: viewId.value, select: select.value }
}

export function widgetDefinition(kind:ViewWidget["kind"],view:string,options:unknown): ViewWidget {
  if (!isPlainObject(options)) throw Error("Invalid view widget options")
  const raw:Record<string,unknown> = {kind,view}
  for (const [key,value] of Object.entries(options)) {
    if (key==="view" || key==="chartKind" || (key==="kind" && kind!=="chart") || value===undefined)
      throw Error("Unexpected view widget option: "+key)
    raw[key==="kind" ? "chartKind" : key]=value
  }
  return viewWidget(raw)
}

export function boundWidget(kind:ViewWidget["kind"],view:unknown,options:unknown): ViewWidget {
  const {viewId,select}=readView(view)
  const widget=widgetDefinition(kind,viewId,options)
  for (const [key,field] of Object.entries(widget)) {
    if (key==="kind" || key==="view" || key==="chartKind") continue
    for (const column of Array.isArray(field) ? field : [field]) {
      if (!Object.hasOwn(select,column)) throw Error("Unknown view column: "+column)
    }
  }
  return widget
}

function schedule<const Kind extends "calendar" | "roster" | "timeline">(kind:Kind) {
  function create<
    const Id extends QualifiedId,
    D extends ObjectDef,
    S extends Readonly<Record<string, ViewColumn<D>>>,
    const O extends ScheduleOptions<ViewColumnKey<NoInfer<S>>>,
  >(
    view: StrictView<Id, D, S>,
    options: ExactOptions<O, ScheduleOptions<ViewColumnKey<NoInfer<S>>>>,
  ): ScheduleWidget<Kind, LiteralViewId<Id>, O>
  function create(view:unknown,options:unknown) {
    const widget=boundWidget(kind,view,options)
    if (!("start" in widget)) throw Error("Expected a schedule widget")
    return {...widget,kind}
  }
  return create
}

export const calendar=schedule("calendar")
export const roster=schedule("roster")
export const timeline=schedule("timeline")

export function gallery<
  const Id extends QualifiedId,
  D extends ObjectDef,
  S extends Readonly<Record<string, ViewColumn<D>>>,
  const O extends GalleryOptions<ViewColumnKey<NoInfer<S>>>,
>(
  view: StrictView<Id, D, S>,
  options: ExactOptions<O, GalleryOptions<ViewColumnKey<NoInfer<S>>>>,
): GalleryWidget<LiteralViewId<Id>, O>
export function gallery(view:unknown,options:unknown): ViewWidget {
  return boundWidget("gallery",view,options)
}
