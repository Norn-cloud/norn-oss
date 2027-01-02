import type { Span } from "./span.ts"

export const MAX_VIEW_LIMIT = 10_000

export interface NornFile {
  readonly file: string
  readonly domain: DomainNode
  readonly declarations: readonly TopLevelDecl[]
  readonly span: Span
}

export interface DomainNode {
  readonly kind: "domain"
  readonly namespace: string
  readonly version: string
  readonly scope: readonly string[]
  readonly access: string
  readonly timezone?: string
  readonly span: Span
}

export type TopLevelDecl =
  | RefusalsNode
  | ObjectNode
  | ActionNode
  | ViewNode
  | GoalNode
  | PermissionsNode
  | LabelsNode

export type RefusalCategory = "precondition" | "permission" | "conflict" | "invalid" | "limit"

export interface RefusalEntry {
  readonly code: string
  readonly category?: RefusalCategory
  readonly span: Span
}

export interface RefusalsNode {
  readonly kind: "refusals"
  readonly entries: readonly RefusalEntry[]
  readonly span: Span
}

export type ConsumptionKind = "unrestricted" | "affine" | "linear"

export type LinkCardinality = "one" | "optional" | "many" | "oneOrMore"

export type AdditivityKind = "additive" | "semi_additive" | "non_additive"

export type NumericSign = "any" | "non_negative" | "positive"

export type UnitSpec =
  | { readonly kind: "simple"; readonly name: string }
  | { readonly kind: "qualified"; readonly system: string; readonly code: string }

export type TypeNode =
  | { readonly kind: "bool"; readonly span: Span }
  | { readonly kind: "date"; readonly span: Span }
  | { readonly kind: "instant"; readonly span: Span }
  | { readonly kind: "int"; readonly lo: string; readonly hi: string; readonly span: Span }
  | { readonly kind: "namedInt"; readonly sign: NumericSign; readonly span: Span }
  | {
      readonly kind: "decimal"
      readonly scale: number
      readonly lo: string
      readonly hi: string
      readonly unit?: UnitSpec
      readonly currencySource?: string
      readonly additivity?: AdditivityKind
      readonly span: Span
    }
  | {
      readonly kind: "namedDecimal"
      readonly sign: NumericSign
      readonly scale: number
      readonly isMoney: boolean
      readonly currencySource?: string
      readonly additivity?: AdditivityKind
      readonly span: Span
    }
  | { readonly kind: "text"; readonly maxBytes: number; readonly nonBlank?: boolean; readonly span: Span }
  | { readonly kind: "enum"; readonly values: readonly string[]; readonly span: Span }
  | { readonly kind: "option"; readonly inner: TypeNode; readonly span: Span }
  | { readonly kind: "link"; readonly target: string; readonly cardinality: LinkCardinality; readonly span: Span }
  | { readonly kind: "propRef"; readonly object: string; readonly property: string; readonly span: Span }
  | { readonly kind: "through"; readonly hops: readonly string[]; readonly property: string; readonly span: Span }
  | { readonly kind: "snapshot"; readonly hops: readonly string[]; readonly property: string; readonly span: Span }
  | {
      readonly kind: "derivedCount"
      readonly from: string
      readonly via: string
      readonly hi?: number
      readonly where?: ExprNode
      readonly span: Span
    }
  | {
      readonly kind: "derivedSum"
      readonly from: string
      readonly field: string
      readonly via: string
      readonly sumType: TypeNode
      readonly where?: ExprNode
      readonly negateWhen?: ExprNode
      readonly span: Span
    }

export interface PropertyNode {
  readonly name: string
  readonly ty: TypeNode
  readonly createOnly?: boolean
  readonly markings: readonly string[]
  readonly protectedBy?: string
  readonly span: Span
}

export interface LinkNode {
  readonly name: string
  readonly target: string
  readonly cardinality: LinkCardinality
  readonly span: Span
}

export interface OwnedRowsNode {
  readonly name: string
  readonly of: string
  readonly max: number
  readonly cascade: boolean
  readonly span: Span
}

export interface NoOverlapNode {
  readonly id: string
  readonly start: string
  readonly end: string
  readonly groupBy: readonly string[]
  readonly span: Span
}

export interface TransitionNode {
  readonly from: string
  readonly to: string
  readonly by: string
  readonly span: Span
}

export interface StateEndingNode {
  readonly state: string
  readonly tags: readonly string[]
  readonly span: Span
}

export interface LifecycleNode {
  readonly initial: string
  readonly states: readonly string[]
  readonly immutable?: readonly string[]
  readonly transitions: readonly TransitionNode[]
  readonly endings: readonly StateEndingNode[]
  readonly span: Span
}

export type ReversibleNode =
  | { readonly order: "any"; readonly span: Span }
  | { readonly order: "latest_first"; readonly parent: string; readonly span: Span }

export interface LedgerClauseNode {
  readonly id: string
  readonly property: string
  readonly unit?: string
  readonly negative: boolean
  readonly span: Span
}

export interface ObjectLawNode {
  readonly name: string
  readonly alias: string
  readonly condition?: ExprNode
  readonly body: ExprNode
  readonly span: Span
}

export interface ObjectNode {
  readonly kind: "object"
  readonly name: string
  readonly implements: readonly string[]
  readonly extends?: string
  readonly consumption: ConsumptionKind
  readonly immutable?: boolean
  readonly reversible?: ReversibleNode
  readonly markings: readonly string[]
  readonly properties: readonly PropertyNode[]
  readonly links: readonly LinkNode[]
  readonly ownedRows: readonly OwnedRowsNode[]
  readonly unique: readonly (readonly string[])[]
  readonly lifecycle?: LifecycleNode
  readonly ledgers: readonly LedgerClauseNode[]
  readonly noOverlaps: readonly NoOverlapNode[]
  readonly laws: readonly ObjectLawNode[]
  readonly span: Span
}

export type BindingMode = "pins" | "consumes" | "creates"

export interface ActionBindingNode {
  readonly mode: BindingMode
  readonly name: string
  readonly objectType: string
  readonly span: Span
}

export interface ActionInputNode {
  readonly name: string
  readonly ty: TypeNode
  readonly span: Span
}

export interface ActionOwnedRowNode {
  readonly binding: string
  readonly collection: string
  readonly inputKey: string
  readonly span: Span
}

export interface GuardNode {
  readonly condition: ExprNode
  readonly refusal: string
  readonly span: Span
}

export interface WriteNode {
  readonly binding: string
  readonly property: string
  readonly value: ExprNode
  readonly span: Span
}

export interface TransferNode {
  readonly ledger: string
  readonly from: string
  readonly to: string
  readonly amount: ExprNode
  readonly span: Span
}

export interface TimerNode {
  readonly id: string
  readonly after: string
  readonly action: string
  readonly span: Span
}

export interface CommandNode {
  readonly connector: string
  readonly operation: string
  readonly doctype: string
  readonly fields: readonly { readonly key: string; readonly value: string; readonly span: Span }[]
  readonly span: Span
}

export interface ReceiptNode {
  readonly referenceField: string
  readonly manifestDigest: string
  readonly digestProperty: string
  readonly resultBindings: readonly { readonly key: string; readonly value: string; readonly span: Span }[]
  readonly span: Span
}

export interface ActionReversesNode {
  readonly target: string
  readonly produced: string
  readonly span: Span
}

export interface ActionNode {
  readonly kind: "action"
  readonly name: string
  readonly access?: string
  readonly confidentialOutcome: readonly string[]
  readonly bindings: readonly ActionBindingNode[]
  readonly reverses?: ActionReversesNode
  readonly ownedRows: readonly ActionOwnedRowNode[]
  readonly inputs: readonly ActionInputNode[]
  readonly requires: readonly GuardNode[]
  readonly sets: readonly WriteNode[]
  readonly transfers: readonly TransferNode[]
  readonly timers: readonly TimerNode[]
  readonly commands: readonly CommandNode[]
  readonly acceptReceipt?: ReceiptNode
  readonly span: Span
}

export interface ViewSelectItem {
  readonly alias: string
  readonly expr: ViewSelectExpr
  readonly span: Span
}

export type ViewSelectExpr =
  | { readonly kind: "field"; readonly name: string; readonly span: Span }
  | { readonly kind: "agg"; readonly fn: "count" | "sum" | "min" | "max"; readonly field?: string; readonly span: Span }

export interface ViewOrderItem {
  readonly column: string
  readonly direction: "asc" | "desc"
  readonly span: Span
}

export interface ViewNode {
  readonly kind: "view"
  readonly name: string
  readonly from: string
  readonly access?: string
  readonly only?: ExprNode
  readonly groupBy: readonly string[]
  readonly show: readonly ViewSelectItem[]
  readonly sortBy: readonly ViewOrderItem[]
  readonly limitDefault?: number
  readonly limitMax?: number
  readonly span: Span
}

export interface GoalObjectiveNode {
  readonly name: string
  readonly view: string
  readonly column: string
  readonly unit: string
  readonly per: string
  readonly direction: "min" | "max"
  readonly weight: number
  readonly minWeight: number
  readonly maxWeight: number
  readonly span: Span
}

export interface GoalNode {
  readonly kind: "goal"
  readonly id: string
  readonly constraints: readonly string[]
  readonly objectives: readonly GoalObjectiveNode[]
  readonly span: Span
}

export interface RoleGrantNode {
  readonly role: string
  readonly runAll: boolean
  readonly run: readonly string[]
  readonly reveal: readonly string[]
  readonly declassify: readonly string[]
  readonly span: Span
}

export interface PermissionsNode {
  readonly kind: "permissions"
  readonly id: string
  readonly roles: readonly RoleGrantNode[]
  readonly span: Span
}

export interface LabelEntryNode {
  readonly targetKind: string
  readonly target: string
  readonly translations: readonly { readonly locale: string; readonly text: string; readonly span: Span }[]
  readonly span: Span
}

export interface LabelsNode {
  readonly kind: "labels"
  readonly id: string
  readonly layer: "base" | "industry" | "tenant"
  readonly requiredLocales: readonly string[]
  readonly entries: readonly LabelEntryNode[]
  readonly span: Span
}

export type UnaryOp = "not" | "neg"
export type BinaryOp = "and" | "or" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "+" | "-" | "*"

export type ExprNode =
  | { readonly kind: "bool"; readonly value: boolean; readonly span: Span }
  | { readonly kind: "none"; readonly span: Span }
  | { readonly kind: "int"; readonly value: string; readonly span: Span }
  | { readonly kind: "decimal"; readonly value: string; readonly span: Span }
  | { readonly kind: "string"; readonly value: string; readonly span: Span }
  | { readonly kind: "ident"; readonly name: string; readonly span: Span }
  | { readonly kind: "field"; readonly object: ExprNode; readonly property: string; readonly span: Span }
  | { readonly kind: "unary"; readonly op: UnaryOp; readonly arg: ExprNode; readonly span: Span }
  | { readonly kind: "binary"; readonly op: BinaryOp; readonly left: ExprNode; readonly right: ExprNode; readonly span: Span }
  | { readonly kind: "isVariant"; readonly target: ExprNode; readonly variant: string; readonly negated: boolean; readonly span: Span }
  | { readonly kind: "isPresent"; readonly target: ExprNode; readonly present: boolean; readonly span: Span }
  | { readonly kind: "declassify"; readonly value: ExprNode; readonly marking: string; readonly reason: string; readonly span: Span }
  | { readonly kind: "call"; readonly name: string; readonly args: readonly ExprNode[]; readonly span: Span }
