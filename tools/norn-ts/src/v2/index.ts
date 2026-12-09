/**
 * `@norn/authoring/v2`: typed v2 authoring builders (including the functional "define it once" domain builders), nominal
 * brands and the headless action hook contract.
 */
export type {
  BindingMode,
  CalendarDate,
  ClaimHandle,
  Currency,
  Decimal,
  DecimalString,
  IsoDate,
  ObjectId,
  ObjectTypeName,
  Proof,
  QualifiedId,
  Rounding,
} from "./brand.ts"
export { E, Norn, T } from "./builders.ts"
export { P, marking } from "./define.ts"
export type {
  AccessDef,
  ActionCtx,
  ActionDef,
  Cardinality,
  Consumption,
  Decision,
  DomainDef,
  DomainLaw,
  InterfaceName,
  LedgerDef,
  LinkSpec,
  Marked,
  MatchArm,
  ObjectDef,
  ObjectView,
  Pattern,
  RefuseIf,
  RefusalDef,
  SemVer,
  SettingDef,
  SettingValue,
  WriteShape,
} from "./define.ts"
export type { AffineAction, Expr, LawDefinition, Native, Operand, RuleDefinition, SliceEntry, TypeSpec } from "./builders.ts"
export type {
  ActionHookState,
  ActionMsg,
  ActionRef,
  MaskedField,
  OptimisticPreview,
  PreviewChange,
  Refusal,
  RefusalCategory,
  RefusalDiagnostic,
  RefusalReason,
  RevealPrompt,
  RunProof,
  SubmitActionCmd,
  SubmitResult,
  UseNornAction,
} from "./hooks.ts"
