/** `@norn/authoring/v2`: typed v2 authoring builders, nominal brands and the headless action hook contract. */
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
export type { AffineAction, Expr, LawDefinition, Operand, RuleDefinition, SliceEntry, TypeSpec } from "./builders.ts"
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
