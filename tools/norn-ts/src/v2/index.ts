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
export { P, collaborative, marking } from "./define.ts"
export type {
  Abac,
  AccessDef,
  ActionCtx,
  Actor,
  ActionDef,
  Cardinality,
  Catalog,
  Collaborative,
  CollaborativeOptions,
  Command,
  Consumption,
  Decision,
  DomainDef,
  DomainLaw,
  InterfaceName,
  LedgerDef,
  LinkSpec,
  Marked,
  MatchArm,
  NamingSeries,
  NoOverlapDef,
  ObjectDef,
  ObjectView,
  OwnedRows,
  Pattern,
  ReceiptSpec,
  RefuseIf,
  RefusalDef,
  RowWrites,
  ScopeDimension,
  SemVer,
  SettingDef,
  SettingValue,
  Timer,
  Transfer,
  WriteShape,
} from "./define.ts"
export type { AffineAction, DerivationBound, Expr, LawDefinition, Native, Operand, RuleDefinition, SliceEntry, TypeSpec, UnknownPolicy } from "./builders.ts"
export { Agg } from "./view.ts"
export type { AggFn, Aggregate, OrderKey, ViewColumn, ViewDef, ViewLimit } from "./view.ts"
export type {
  GlossaryLock,
  GlossaryMode,
  LabelReviewStatus,
  LabelTarget,
  LexiconDef,
  LexiconEntry,
  LexiconLayer,
  LexiconSpec,
  LexiconUiString,
  LocaleText,
  PluralForms,
} from "./lexicon.ts"
export type {
  ActionHookState,
  ActionMsg,
  ActionRef,
  Masked,
  MaskedField,
  MaskMode,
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
export { isMasked, maskedValue, revealed } from "./hooks.ts"
