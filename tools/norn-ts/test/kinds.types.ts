import { E, Norn, T, type CalendarDate, type Currency, type Decimal, type Expr, type ObjectId, type ObjectView, type Operand, type Timer, type WriteShape } from "../src/v2/index.ts"
import type { ActionCaller } from "../src/client/index.ts"
import type { closeLot } from "../templates/agent-v2/rejected.ts"

type Require<T extends true> = T
type Equal<A, B> = (<X>() => X extends A ? 1 : 2) extends <X>() => X extends B ? 1 : 2 ? true : false
type Args<F> = F extends (...args: infer P) => unknown ? P : never
type Accepted<Values, Slot> = { [K in keyof Values]: Values[K] extends Slot ? K : never }[keyof Values]

interface Built {
  readonly int: ReturnType<typeof E.int>
  readonly decimal: ReturnType<typeof E.dec>
  readonly text: ReturnType<typeof E.text>
  readonly bool: ReturnType<typeof E.bool>
  readonly date: ReturnType<typeof E.date>
}
interface Kinds { readonly int: number; readonly decimal: Decimal; readonly text: string; readonly bool: boolean; readonly date: CalendarDate }
type Same = { readonly [K in keyof Kinds]: K }
type Optional = { readonly [K in keyof Kinds]: Expr<Kinds[K] | null> }

const book = Norn.domain({ namespace: "book", version: "1.0.0", scope: ["org"], access: "book.ops" })
const Case = Norn.object(book, { name: "Case", properties: { id: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "closed"], initial: "pending" } })
const Twin = Norn.object(book, { name: "Twin", properties: { id: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "closed"], initial: "pending" } })
const Sub = Norn.object(book, { name: "Sub", extends: Case, properties: { note: T.text({ maxBytes: 32 }) } })
const Empty = Norn.object(book, { name: "Empty", properties: {} })
const Token = Norn.object(book, { name: "Token", consumption: "affine", properties: { code: T.text({ maxBytes: 16 }) } })
const Link = Norn.object(book, {
  name: "Link",
  properties: { id: T.text({ maxBytes: 32 }), amount: T.decimal({ scale: 2, lo: "0", hi: "10.00" }), tone: T.enum(["calm", "loud"]), due: T.date(), maybe: T.option(T.date()) },
  links: {
    case: T.link(Case, "one"), named: T.link("book.Case", "one"), optional: T.link(Case, "optional"), twin: T.link(Twin, "one"), sub: T.link(Sub, "one"), empty: T.link(Empty, "one"),
    external: T.link("book.External", "one"), misnamed: T.link("book.Misnamed", "one"), many: T.link(Case, "many"), some: T.link(Case, "oneOrMore"),
  },
})
declare module "../src/v2/index.ts" {
  interface ObjectBindings {
    readonly "book.Case": typeof Case
    readonly "book.Misnamed": typeof Case
  }
}
const write = Norn.action(book, {
  id: "write", consumes: { token: Token }, pins: { held: Case },
  produces: { case: Case, named: "book.Case", twin: Twin, sub: Sub, empty: Empty, external: "book.External", misnamed: "book.Misnamed", link: Link },
  decide: () => ({}),
})
type Ctx = Args<typeof write.decide>[0]
type Produced = Pick<Ctx, "case" | "named" | "twin" | "sub" | "empty" | "external" | "misnamed" | "link">
type Links = "case" | "named" | "optional" | "twin" | "sub" | "empty" | "external" | "misnamed" | "many" | "some"
type LinkShape = WriteShape<typeof Link>
type Fits = { readonly [L in Links]: L extends keyof LinkShape ? Accepted<Produced, NonNullable<LinkShape[L]>> : never }
type Held = { readonly token: Ctx["token"]; readonly raw: Ctx["input"]["raw"]; readonly held: Ctx["held"] }

type Deadlines = Extract<Timer<{ readonly pass: typeof Link; readonly held: typeof Case }>, { readonly at: object }>["at"]
type ActionTimer = Extract<Parameters<typeof Norn.action<"book", "x", { readonly spent: typeof Link }, Record<never, never>, { readonly made: typeof Link }>>[1]["timers"], object>[number]
interface At { readonly kind: "nextLocalDayStart"; readonly binding: "pass"; readonly property: "due" }
interface TimerHead { readonly id: string; readonly action: typeof write }

type Refused = { readonly code: "book.band"; readonly payload: { readonly band: "exact" | "major" } } | { readonly code: "book.closed" }
type Projected = NonNullable<ReturnType<ActionCaller<"book.write", unknown, unknown, Refused>["projectRefusal"]>>
type LotCall = Args<typeof closeLot.submit>[0]

export type KindContract = [
  Require<Equal<{ readonly [K in keyof Kinds]: Accepted<Built, Operand<Kinds[K]>> }, Same>>,
  Require<Equal<{ readonly [K in keyof Kinds]: Accepted<Optional, Operand<Kinds[K]>> }, { readonly [K in keyof Kinds]: never }>>,
  Require<Equal<Accepted<Built, Args<typeof E.trim>[0]>, "text">>,
  Require<Equal<Accepted<Built, Args<typeof E.add<Decimal>>[number]>, "decimal">>,
  Require<Equal<Accepted<Built, Args<typeof E.le<CalendarDate>>[number]>, "date">>,
  Require<Equal<Accepted<Built, Args<typeof E.lt<number>>[1]>, "int" | "decimal">>,
  Require<Equal<Accepted<{ readonly match: Currency<"USD">; readonly code: "USD"; readonly other: "EUR"; readonly text: Built["text"] }, Operand<Currency<"USD">>>, "match" | "code">>,
  Require<Equal<Accepted<{ readonly calm: "calm"; readonly other: "quiet"; readonly text: Built["text"]; readonly wide: Expr<"calm" | "quiet"> }, NonNullable<LinkShape["tone"]>>, "calm">>,
  Require<Equal<Args<typeof Norn.declassify>["length"], 3>>,
  Require<true extends Args<typeof Norn.declassify<true>>[0] ? false : true>,
  Require<Equal<ReturnType<typeof Norn.declassify<Decimal>>, ReturnType<typeof E.dec>>>,
  Require<Equal<ReturnType<typeof Norn.match<"x", "collect">>, ReturnType<typeof E.param<readonly "x"[]>>>>,
  Require<Record<never, never> extends Args<typeof Norn.match>[0][number] ? false : true>,
  Require<Equal<Args<typeof Norn.refusal>[1]["message"], string | undefined>>,
  Require<Equal<ObjectView<"book.Misnamed">, never>>,

  Require<Equal<Fits, {
    readonly case: "case" | "named"; readonly named: "case" | "named"; readonly optional: "case" | "named"; readonly twin: "twin"; readonly sub: "sub"
    readonly empty: "empty"; readonly external: "external"; readonly misnamed: never; readonly many: never; readonly some: never
  }>>,
  Require<Equal<Accepted<Held, NonNullable<LinkShape["case"]>>, "held">>,
  Require<Equal<Accepted<Produced, Operand<string>>, never>>,
  Require<Equal<Accepted<Produced, NonNullable<LinkShape["id"]>>, never>>,
  Require<Equal<{ readonly [K in keyof Produced]: [Exclude<keyof Produced[K], keyof WriteShape<typeof Case>>] extends [never] ? K : never }[keyof Produced], never>>,
  Require<Equal<{ readonly [K in keyof Produced]: Extract<keyof Produced[K], string> }[keyof Produced], never>>,

  Require<Equal<Deadlines["binding"] | Deadlines["property"], "pass" | "due">>,
  Require<Equal<Extract<ActionTimer, { readonly at: object }>["at"]["binding"], "made">>,
  Require<TimerHead & { readonly after: "PT1H" } extends Timer ? true : false>,
  Require<TimerHead & { readonly at: At } extends Timer<{ readonly pass: typeof Link }> ? true : false>,
  Require<TimerHead & { readonly after: "PT1H"; readonly at: At } extends Timer ? false : true>,
  Require<TimerHead & { readonly at: "2026-06-16T00:00:00Z" } extends Timer ? false : true>,

  Require<Equal<LotCall["lot"], ObjectId<"inventory.Lot">>>,
  Require<string extends LotCall["lot"] ? false : true>,
  Require<Equal<Projected["code"], Refused["code"]>>,
  Require<Equal<Extract<Projected, { readonly code: "book.band" }>["payload"], { readonly band: "exact" | "major" } | null>>,
  Require<Equal<Extract<Projected, { readonly code: "book.closed" }>["payload"], null>>,
]
