import { Schema } from "effect"

const Values = Schema.Record(Schema.String, Schema.Unknown)
const Count = Schema.NumberFromString

export const Finding = Schema.Struct({ id: Schema.String, message: Schema.String, words: Schema.String })
export type Finding = typeof Finding.Type

export const RuleRef = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("law"), artifactId: Schema.String, lawId: Schema.String, version: Schema.String }),
  Schema.Struct({
    kind: Schema.Literal("invariant"),
    invariantId: Schema.String,
    owner: Schema.Struct({ kind: Schema.Literals(["object", "interface"]), name: Schema.String }),
    version: Schema.String,
  }),
  Schema.Struct({ kind: Schema.Literal("builtin"), id: Schema.String, version: Schema.String }),
])
export type RuleRef = typeof RuleRef.Type

export const HeldRecord = Schema.Struct({
  id: Schema.String,
  objectType: Schema.String,
  target: Schema.String,
  values: Schema.optionalKey(Schema.NullOr(Values)),
  finding: Schema.optionalKey(Schema.NullOr(Finding)),
  otherFindings: Schema.optionalKey(Schema.Array(Finding)),
  suggestedFix: Schema.optionalKey(Schema.NullOr(Schema.Unknown)),
})
export type HeldRecord = typeof HeldRecord.Type

export const HeldGroup = Schema.Struct({
  kind: Schema.Literal("held_back"),
  approximate: Schema.Boolean,
  count: Count,
  objectType: Schema.String,
  rationale: Schema.optionalKey(Schema.NullOr(Schema.String)),
  records: Schema.Array(HeldRecord),
  ruleRef: RuleRef,
  target: Schema.String,
  title: Schema.String,
})
export type HeldGroup = typeof HeldGroup.Type

export const WaitingDecision = Schema.Struct({
  kind: Schema.Literal("decision"),
  target: Schema.String,
  decision: Schema.Struct({
    id: Schema.String,
    question: Schema.String,
    flow: Schema.Struct({ title: Schema.optionalKey(Schema.NullOr(Schema.String)) }),
    step: Schema.Struct({ label: Schema.optionalKey(Schema.NullOr(Schema.String)) }),
  }),
})
export type WaitingDecision = typeof WaitingDecision.Type

export const SourceError = Schema.Struct({
  kind: Schema.Literal("source_error"),
  id: Schema.String,
  target: Schema.String,
  values: Values,
})
export type SourceError = typeof SourceError.Type

export const InboxKind = Schema.Literals(["held_back", "decision", "source_error"])
export type InboxKind = typeof InboxKind.Type

export const InboxSection = Schema.Struct({
  kind: InboxKind,
  approximate: Schema.Boolean,
  count: Count,
  shown: Count,
})
export type InboxSection = typeof InboxSection.Type

export const Inbox = Schema.Struct({
  items: Schema.Array(Schema.Union([HeldGroup, WaitingDecision, SourceError])),
  scanLimit: Count,
  sections: Schema.Array(InboxSection),
})
export type Inbox = typeof Inbox.Type

export const heldGroups = (inbox: Inbox): readonly HeldGroup[] => inbox.items.filter((item) => item.kind === "held_back")
export const waitingDecisions = (inbox: Inbox): readonly WaitingDecision[] => inbox.items.filter((item) => item.kind === "decision")
export const sourceErrors = (inbox: Inbox): readonly SourceError[] => inbox.items.filter((item) => item.kind === "source_error")
export const sectionOf = (inbox: Inbox, kind: InboxKind): InboxSection | undefined => inbox.sections.find((section) => section.kind === kind)
export const textOf = (value: unknown): string | undefined => typeof value === "string" && value !== "" ? value : undefined
