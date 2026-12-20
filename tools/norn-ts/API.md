# @norn/authoring API

Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.

## `@norn/authoring`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Abac`](src/v2/define.ts#L478) | Interface | Optional fields: `makerChecker`, `rules`. |
| [`AccessDef`](src/v2/define.ts#L434) | Interface | Required fields: `kind`, `policyId`, `roles`, `grants`, `reveal`, `declassify`, `abac`, `separationOfDuties`. |
| [`ActionCtx`](src/v2/define.ts#L228) | TypeAlias | — |
| [`ActionDef`](src/v2/define.ts#L360) | Interface | Required fields: `kind`, `actionId`, `consumes`, `pins`, `produces`, `input`, `refusal`, `access`, `decide`, `commands`, `timers`, `acceptReceipt`, `ownedRows`, `confidentialOutcome`. Optional fields: `decisionBasis`, `review`. |
| [`ActionHookState`](src/v2/hooks.ts#L135) | TypeAlias | — |
| [`ActionMsg`](src/v2/hooks.ts#L152) | TypeAlias | — |
| [`ActionRef`](src/v2/hooks.ts#L123) | Interface | Required fields: `actionId`. Optional fields: `io`. |
| [`Actor`](src/v2/define.ts#L223) | Interface | Required fields: `id`, `roles`. |
| [`AffineAction`](src/v2/builders.ts#L206) | Interface | Required fields: `kind`, `actionId`, `consumes`, `produces`, `pins`. |
| [`Agg`](src/v2/view.ts#L14) | Variable | — |
| [`AggFn`](src/v2/view.ts#L5) | TypeAlias | `` "count" \| "sum" \| "min" \| "max" `` |
| [`Aggregate`](src/v2/view.ts#L8) | Interface | Required fields: `kind`, `fun`, `column`. |
| [`BindingMode`](src/v2/brand.ts#L21) | TypeAlias | `` "consume" \| "produce" \| "pin" `` |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`Cardinality`](src/v2/define.ts#L10) | TypeAlias | `` "one" \| "optional" \| "many" \| "oneOrMore" `` |
| [`Catalog`](src/v2/define.ts#L113) | Interface | Required fields: `tier`, `action`, `rows`. |
| [`ClaimHandle`](src/v2/brand.ts#L23) | TypeAlias | `` { readonly name: string readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T } } `` |
| [`Collaborative`](src/v2/define.ts#L29) | Interface | Required fields: `kind`, `spec`, `driver`, `checkpointAction`, `presence`. |
| [`CollaborativeOptions`](src/v2/define.ts#L22) | Interface | Optional fields: `driver`, `checkpointAction`, `presence`. |
| [`Command`](src/v2/define.ts#L310) | Interface | Required fields: `connector`, `operation`, `doctype`. Optional fields: `name`, `fields`, `sessionKind`. |
| [`ConstraintDef`](src/v2/intent.ts#L20) | Interface | Required fields: `kind`, `id`, `name`, `goal`, `law`, `priorityTier`, `rationale`. |
| [`Consumption`](src/v2/define.ts#L12) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`Currency`](src/v2/brand.ts#L13) | TypeAlias | `` C & { readonly [currencyBrand]: C } `` |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecimalString`](src/v2/brand.ts#L28) | TypeAlias | `` `${number}` `` |
| [`Decision`](src/v2/define.ts#L295) | Interface | Optional fields: `refuse`, `write`, `transfers`. |
| [`DerivationBound`](src/v2/builders.ts#L180) | TypeAlias | `` { readonly kind: "bounded"; readonly lo: number; readonly hi: number } \| { readonly kind: "non_negative" } `` |
| [`DomainDef`](src/v2/define.ts#L61) | Interface | Required fields: `kind`, `namespace`, `version`, `scope`, `access`. Optional fields: `timezone`. |
| [`DomainLaw`](src/v2/define.ts#L403) | Interface | Required fields: `kind`, `id`, `on`, `invariant`. Optional fields: `onUnknown`. |
| [`E`](src/v2/builders.ts#L102) | Variable | — |
| [`Expr`](src/v2/builders.ts#L30) | TypeAlias | `` { readonly op: string; readonly args: ReadonlyArray<unknown>; readonly [valueType]?: V } `` |
| [`GlossaryLock`](src/v2/lexicon.ts#L37) | Interface | Required fields: `term`, `mode`. Optional fields: `caseSensitive`. |
| [`GlossaryMode`](src/v2/lexicon.ts#L32) | TypeAlias | `` \| { readonly kind: "do_not_translate" \| "DoNotTranslate" } \| { readonly kind: "fixed" \| "Fixed"; readonly byLocale: LocaleText } `` |
| [`GoalDef`](src/v2/intent.ts#L8) | Interface | Required fields: `kind`, `id`, `name`, `scopeOwner`, `priorityTier`. Optional fields: `parent`. |
| [`HardTier`](src/v2/intent.ts#L4) | TypeAlias | `` "constitutional_hard" \| "safety_harm_floor" \| "legal_normative" `` |
| [`InterfaceName`](src/v2/define.ts#L6) | TypeAlias | `` ObjectTypeName `` |
| [`IsoDate`](src/v2/brand.ts#L30) | TypeAlias | `` `${number}-${number}-${number}` `` |
| [`LabelReviewStatus`](src/v2/lexicon.ts#L10) | TypeAlias | `` "needs_review" \| "reviewed" `` |
| [`LabelTarget`](src/v2/lexicon.ts#L12) | TypeAlias | — |
| [`LawDefinition`](src/v2/builders.ts#L196) | Interface | Required fields: `kind`, `id`, `params`, `holds`. Optional fields: `slice`, `onUnknown`. |
| [`LedgerDef`](src/v2/define.ts#L424) | Interface | Required fields: `kind`, `id`, `on`, `quantity`, `unit`, `negative`. |
| [`LexiconDef`](src/v2/lexicon.ts#L81) | Interface | Required fields: `kind`, `id`, `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconEntry`](src/v2/lexicon.ts#L44) | Interface | Required fields: `target`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`LexiconLayer`](src/v2/lexicon.ts#L8) | TypeAlias | `` "base" \| "industry" \| "tenant" `` |
| [`LexiconSpec`](src/v2/lexicon.ts#L67) | Interface | Required fields: `id`. Optional fields: `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconUiString`](src/v2/lexicon.ts#L55) | Interface | Required fields: `namespace`, `contentHash`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`Lifecycle`](src/v2/define.ts#L100) | Interface | Required fields: `states`, `initial`. Optional fields: `endings`. |
| [`LifecycleEndings`](src/v2/define.ts#L95) | TypeAlias | `` { readonly [S in State]?: LifecycleOutcome } `` |
| [`LifecycleOutcome`](src/v2/define.ts#L93) | TypeAlias | `` "completed" \| "compensated" \| "cancelled" \| "breached_visible" \| "resting" `` |
| [`LinkSpec`](src/v2/define.ts#L38) | Interface | Required fields: `kind`, `target`, `cardinality`. |
| [`LocaleText`](src/v2/lexicon.ts#L6) | TypeAlias | `` Readonly<Record<string, string>> `` |
| [`Marked`](src/v2/define.ts#L15) | Interface | Required fields: `kind`, `marking`, `spec`. |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`MatchArm`](src/v2/define.ts#L503) | Interface | Required fields: `when`, `value`. |
| [`NamingSeries`](src/v2/define.ts#L73) | Interface | Required fields: `prefix`. Optional fields: `pad`, `reset`, `property`. |
| [`Native`](src/v2/builders.ts#L31) | TypeAlias | — |
| [`NoOverlapDef`](src/v2/define.ts#L488) | Interface | Required fields: `kind`, `id`, `on`, `partitionBy`, `start`, `end`. |
| [`Norn`](src/v2/builders.ts#L253) | Variable | — |
| [`ObjectBindings`](src/v2/define.ts#L148) | Interface | — |
| [`ObjectDef`](src/v2/define.ts#L120) | Interface | Required fields: `kind`, `objectType`, `implements`, `consumption`, `properties`, `links`, `lifecycle`, `markings`, `extends`, `unique`, `namingSeries`, `ownedRows`. Optional fields: `catalog`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectTypeName`](src/v2/brand.ts#L34) | TypeAlias | `` `${string}.${TypeInitial}${string}` `` |
| [`ObjectView`](src/v2/define.ts#L161) | TypeAlias | `` ReadFields<Bound<D>> `` |
| [`ObjectiveDef`](src/v2/intent.ts#L45) | TypeAlias | `` ObjectiveSpec<Id, G, V> & { readonly kind: "goals.Objective" } `` |
| [`Operand`](src/v2/builders.ts#L54) | TypeAlias | `` Expr<V> \| Literal<V> \| (null extends V ? null : never) `` |
| [`OptimisticPreview`](src/v2/hooks.ts#L91) | Interface | Required fields: `status`, `output`, `changes`, `checkerReceipt`. |
| [`OrderKey`](src/v2/view.ts#L54) | Interface | Required fields: `column`. Optional fields: `direction`. |
| [`OwnedRows`](src/v2/define.ts#L81) | Interface | Required fields: `of`. Optional fields: `max`, `rowId`, `order`, `cascade`. |
| [`P`](src/v2/define.ts#L512) | Variable | — |
| [`Pattern`](src/v2/define.ts#L500) | TypeAlias | `` { readonly pat: string; readonly args: ReadonlyArray<unknown> } \| boolean \| number \| string `` |
| [`PluralForms`](src/v2/lexicon.ts#L23) | Interface | Optional fields: `zero`, `one`, `two`, `few`, `many`, `other`. |
| [`PreviewChange`](src/v2/hooks.ts#L82) | Interface | Required fields: `objectType`, `objectId`, `property`, `before`, `after`. |
| [`PriorityTier`](src/v2/intent.ts#L5) | TypeAlias | `` HardTier \| "strategic_mission" \| "operational_target" `` |
| [`Proof`](src/v2/brand.ts#L19) | TypeAlias | `` { readonly [proofBrand]: Tag } `` |
| [`QualifiedId`](src/v2/brand.ts#L36) | TypeAlias | `` `${string}.${string}` `` |
| [`ReceiptSpec`](src/v2/define.ts#L351) | Interface | Required fields: `referenceField`, `manifestDigest`, `digestProperty`. Optional fields: `binding`, `resultBindings`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RefusalDef`](src/v2/define.ts#L200) | Interface | Required fields: `kind`, `code`, `status`, `payload`. |
| [`RefusalDiagnostic`](src/v2/hooks.ts#L15) | Interface | Required fields: `code`, `severity`, `message`, `span`. Optional fields: `law`, `witness`. |
| [`RefusalReason`](src/v2/hooks.ts#L7) | Interface | Required fields: `law`, `subject`, `values`. Optional fields: `pin`. |
| [`RefuseIf`](src/v2/define.ts#L208) | Interface | Required fields: `kind`, `when`, `refusal`, `payload`. |
| [`RevealPrompt`](src/v2/hooks.ts#L75) | Interface | Required fields: `pointer`, `marking`, `purposes`. |
| [`ReviewSpec`](src/v2/define.ts#L278) | TypeAlias | — |
| [`Rounding`](src/v2/brand.ts#L38) | TypeAlias | `` "refuse" \| "toward_zero" \| "half_even" \| "half_away_from_zero" \| "floor" `` |
| [`RowWrites`](src/v2/define.ts#L379) | TypeAlias | `` { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> } `` |
| [`RuleDefinition`](src/v2/builders.ts#L183) | Interface | Required fields: `kind`, `id`, `params`, `output`, `body`. Optional fields: `slice`, `bound`. |
| [`RunProof`](src/v2/hooks.ts#L120) | TypeAlias | `` Proof<`run:${Id}`> `` |
| [`ScopeDimension`](src/v2/define.ts#L70) | TypeAlias | `` "org" \| "tenant" \| "workspace" \| "environment" \| "business_unit" `` |
| [`SemVer`](src/v2/define.ts#L8) | TypeAlias | `` `${number}.${number}.${number}` `` |
| [`SeparationOfDutiesSpec`](src/v2/define.ts#L445) | TypeAlias | — |
| [`SettingDef`](src/v2/define.ts#L412) | Interface | Required fields: `kind`, `key`, `type`, `value`, `effectiveFrom`, `effectiveTo`. |
| [`SettingValue`](src/v2/define.ts#L421) | TypeAlias | `` V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string `` |
| [`SliceEntry`](src/v2/builders.ts#L170) | TypeAlias | — |
| [`SubmitActionCmd`](src/v2/hooks.ts#L157) | Interface | Required fields: `_tag`, `actionId`, `input`, `proof`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`T`](src/v2/builders.ts#L73) | Variable | — |
| [`Timer`](src/v2/define.ts#L336) | TypeAlias | — |
| [`TimerDeadline`](src/v2/define.ts#L331) | TypeAlias | `` { readonly kind: "nextLocalDayStart" readonly timezone?: string } & NextLocalDayStartTarget<B> `` |
| [`Transfer`](src/v2/define.ts#L287) | Interface | Required fields: `ledger`, `from`, `to`, `amount`. |
| [`TypeSpec`](src/v2/builders.ts#L24) | TypeAlias | `` { readonly kind: string readonly spec?: unknown readonly [valueType]?: V readonly [unitCode]?: Unit } `` |
| [`UnknownPolicy`](src/v2/builders.ts#L193) | TypeAlias | `` "refuse" \| "require_approval" `` |
| [`UseNornAction`](src/v2/hooks.ts#L150) | TypeAlias | `` <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id> `` |
| [`ViewColumn`](src/v2/view.ts#L47) | TypeAlias | — |
| [`ViewDef`](src/v2/view.ts#L66) | Interface | Required fields: `kind`, `viewId`, `from`, `where`, `groupBy`, `select`, `orderBy`, `limit`, `access`. |
| [`ViewLimit`](src/v2/view.ts#L60) | Interface | Required fields: `default`, `max`. |
| [`WriteShape`](src/v2/define.ts#L193) | TypeAlias | `` WriteFields<Bound<D>> `` |
| [`collaborative`](src/v2/define.ts#L527) | Variable | — |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`marking`](src/v2/define.ts#L521) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |

## `@norn/authoring/v2`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Abac`](src/v2/define.ts#L478) | Interface | Optional fields: `makerChecker`, `rules`. |
| [`AccessDef`](src/v2/define.ts#L434) | Interface | Required fields: `kind`, `policyId`, `roles`, `grants`, `reveal`, `declassify`, `abac`, `separationOfDuties`. |
| [`ActionCtx`](src/v2/define.ts#L228) | TypeAlias | — |
| [`ActionDef`](src/v2/define.ts#L360) | Interface | Required fields: `kind`, `actionId`, `consumes`, `pins`, `produces`, `input`, `refusal`, `access`, `decide`, `commands`, `timers`, `acceptReceipt`, `ownedRows`, `confidentialOutcome`. Optional fields: `decisionBasis`, `review`. |
| [`ActionHookState`](src/v2/hooks.ts#L135) | TypeAlias | — |
| [`ActionMsg`](src/v2/hooks.ts#L152) | TypeAlias | — |
| [`ActionRef`](src/v2/hooks.ts#L123) | Interface | Required fields: `actionId`. Optional fields: `io`. |
| [`Actor`](src/v2/define.ts#L223) | Interface | Required fields: `id`, `roles`. |
| [`AffineAction`](src/v2/builders.ts#L206) | Interface | Required fields: `kind`, `actionId`, `consumes`, `produces`, `pins`. |
| [`Agg`](src/v2/view.ts#L14) | Variable | — |
| [`AggFn`](src/v2/view.ts#L5) | TypeAlias | `` "count" \| "sum" \| "min" \| "max" `` |
| [`Aggregate`](src/v2/view.ts#L8) | Interface | Required fields: `kind`, `fun`, `column`. |
| [`BindingMode`](src/v2/brand.ts#L21) | TypeAlias | `` "consume" \| "produce" \| "pin" `` |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`Cardinality`](src/v2/define.ts#L10) | TypeAlias | `` "one" \| "optional" \| "many" \| "oneOrMore" `` |
| [`Catalog`](src/v2/define.ts#L113) | Interface | Required fields: `tier`, `action`, `rows`. |
| [`ClaimHandle`](src/v2/brand.ts#L23) | TypeAlias | `` { readonly name: string readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T } } `` |
| [`Collaborative`](src/v2/define.ts#L29) | Interface | Required fields: `kind`, `spec`, `driver`, `checkpointAction`, `presence`. |
| [`CollaborativeOptions`](src/v2/define.ts#L22) | Interface | Optional fields: `driver`, `checkpointAction`, `presence`. |
| [`Command`](src/v2/define.ts#L310) | Interface | Required fields: `connector`, `operation`, `doctype`. Optional fields: `name`, `fields`, `sessionKind`. |
| [`ConstraintDef`](src/v2/intent.ts#L20) | Interface | Required fields: `kind`, `id`, `name`, `goal`, `law`, `priorityTier`, `rationale`. |
| [`Consumption`](src/v2/define.ts#L12) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`Currency`](src/v2/brand.ts#L13) | TypeAlias | `` C & { readonly [currencyBrand]: C } `` |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecimalString`](src/v2/brand.ts#L28) | TypeAlias | `` `${number}` `` |
| [`Decision`](src/v2/define.ts#L295) | Interface | Optional fields: `refuse`, `write`, `transfers`. |
| [`DerivationBound`](src/v2/builders.ts#L180) | TypeAlias | `` { readonly kind: "bounded"; readonly lo: number; readonly hi: number } \| { readonly kind: "non_negative" } `` |
| [`DomainDef`](src/v2/define.ts#L61) | Interface | Required fields: `kind`, `namespace`, `version`, `scope`, `access`. Optional fields: `timezone`. |
| [`DomainLaw`](src/v2/define.ts#L403) | Interface | Required fields: `kind`, `id`, `on`, `invariant`. Optional fields: `onUnknown`. |
| [`E`](src/v2/builders.ts#L102) | Variable | — |
| [`Expr`](src/v2/builders.ts#L30) | TypeAlias | `` { readonly op: string; readonly args: ReadonlyArray<unknown>; readonly [valueType]?: V } `` |
| [`GlossaryLock`](src/v2/lexicon.ts#L37) | Interface | Required fields: `term`, `mode`. Optional fields: `caseSensitive`. |
| [`GlossaryMode`](src/v2/lexicon.ts#L32) | TypeAlias | `` \| { readonly kind: "do_not_translate" \| "DoNotTranslate" } \| { readonly kind: "fixed" \| "Fixed"; readonly byLocale: LocaleText } `` |
| [`GoalDef`](src/v2/intent.ts#L8) | Interface | Required fields: `kind`, `id`, `name`, `scopeOwner`, `priorityTier`. Optional fields: `parent`. |
| [`HardTier`](src/v2/intent.ts#L4) | TypeAlias | `` "constitutional_hard" \| "safety_harm_floor" \| "legal_normative" `` |
| [`InterfaceName`](src/v2/define.ts#L6) | TypeAlias | `` ObjectTypeName `` |
| [`IsoDate`](src/v2/brand.ts#L30) | TypeAlias | `` `${number}-${number}-${number}` `` |
| [`LabelReviewStatus`](src/v2/lexicon.ts#L10) | TypeAlias | `` "needs_review" \| "reviewed" `` |
| [`LabelTarget`](src/v2/lexicon.ts#L12) | TypeAlias | — |
| [`LawDefinition`](src/v2/builders.ts#L196) | Interface | Required fields: `kind`, `id`, `params`, `holds`. Optional fields: `slice`, `onUnknown`. |
| [`LedgerDef`](src/v2/define.ts#L424) | Interface | Required fields: `kind`, `id`, `on`, `quantity`, `unit`, `negative`. |
| [`LexiconDef`](src/v2/lexicon.ts#L81) | Interface | Required fields: `kind`, `id`, `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconEntry`](src/v2/lexicon.ts#L44) | Interface | Required fields: `target`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`LexiconLayer`](src/v2/lexicon.ts#L8) | TypeAlias | `` "base" \| "industry" \| "tenant" `` |
| [`LexiconSpec`](src/v2/lexicon.ts#L67) | Interface | Required fields: `id`. Optional fields: `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconUiString`](src/v2/lexicon.ts#L55) | Interface | Required fields: `namespace`, `contentHash`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`Lifecycle`](src/v2/define.ts#L100) | Interface | Required fields: `states`, `initial`. Optional fields: `endings`. |
| [`LifecycleEndings`](src/v2/define.ts#L95) | TypeAlias | `` { readonly [S in State]?: LifecycleOutcome } `` |
| [`LifecycleOutcome`](src/v2/define.ts#L93) | TypeAlias | `` "completed" \| "compensated" \| "cancelled" \| "breached_visible" \| "resting" `` |
| [`LinkSpec`](src/v2/define.ts#L38) | Interface | Required fields: `kind`, `target`, `cardinality`. |
| [`LocaleText`](src/v2/lexicon.ts#L6) | TypeAlias | `` Readonly<Record<string, string>> `` |
| [`Marked`](src/v2/define.ts#L15) | Interface | Required fields: `kind`, `marking`, `spec`. |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`MatchArm`](src/v2/define.ts#L503) | Interface | Required fields: `when`, `value`. |
| [`NamingSeries`](src/v2/define.ts#L73) | Interface | Required fields: `prefix`. Optional fields: `pad`, `reset`, `property`. |
| [`Native`](src/v2/builders.ts#L31) | TypeAlias | — |
| [`NoOverlapDef`](src/v2/define.ts#L488) | Interface | Required fields: `kind`, `id`, `on`, `partitionBy`, `start`, `end`. |
| [`Norn`](src/v2/builders.ts#L253) | Variable | — |
| [`ObjectBindings`](src/v2/define.ts#L148) | Interface | — |
| [`ObjectDef`](src/v2/define.ts#L120) | Interface | Required fields: `kind`, `objectType`, `implements`, `consumption`, `properties`, `links`, `lifecycle`, `markings`, `extends`, `unique`, `namingSeries`, `ownedRows`. Optional fields: `catalog`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectTypeName`](src/v2/brand.ts#L34) | TypeAlias | `` `${string}.${TypeInitial}${string}` `` |
| [`ObjectView`](src/v2/define.ts#L161) | TypeAlias | `` ReadFields<Bound<D>> `` |
| [`ObjectiveDef`](src/v2/intent.ts#L45) | TypeAlias | `` ObjectiveSpec<Id, G, V> & { readonly kind: "goals.Objective" } `` |
| [`Operand`](src/v2/builders.ts#L54) | TypeAlias | `` Expr<V> \| Literal<V> \| (null extends V ? null : never) `` |
| [`OptimisticPreview`](src/v2/hooks.ts#L91) | Interface | Required fields: `status`, `output`, `changes`, `checkerReceipt`. |
| [`OrderKey`](src/v2/view.ts#L54) | Interface | Required fields: `column`. Optional fields: `direction`. |
| [`OwnedRows`](src/v2/define.ts#L81) | Interface | Required fields: `of`. Optional fields: `max`, `rowId`, `order`, `cascade`. |
| [`P`](src/v2/define.ts#L512) | Variable | — |
| [`Pattern`](src/v2/define.ts#L500) | TypeAlias | `` { readonly pat: string; readonly args: ReadonlyArray<unknown> } \| boolean \| number \| string `` |
| [`PluralForms`](src/v2/lexicon.ts#L23) | Interface | Optional fields: `zero`, `one`, `two`, `few`, `many`, `other`. |
| [`PreviewChange`](src/v2/hooks.ts#L82) | Interface | Required fields: `objectType`, `objectId`, `property`, `before`, `after`. |
| [`PriorityTier`](src/v2/intent.ts#L5) | TypeAlias | `` HardTier \| "strategic_mission" \| "operational_target" `` |
| [`Proof`](src/v2/brand.ts#L19) | TypeAlias | `` { readonly [proofBrand]: Tag } `` |
| [`QualifiedId`](src/v2/brand.ts#L36) | TypeAlias | `` `${string}.${string}` `` |
| [`ReceiptSpec`](src/v2/define.ts#L351) | Interface | Required fields: `referenceField`, `manifestDigest`, `digestProperty`. Optional fields: `binding`, `resultBindings`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RefusalDef`](src/v2/define.ts#L200) | Interface | Required fields: `kind`, `code`, `status`, `payload`. |
| [`RefusalDiagnostic`](src/v2/hooks.ts#L15) | Interface | Required fields: `code`, `severity`, `message`, `span`. Optional fields: `law`, `witness`. |
| [`RefusalReason`](src/v2/hooks.ts#L7) | Interface | Required fields: `law`, `subject`, `values`. Optional fields: `pin`. |
| [`RefuseIf`](src/v2/define.ts#L208) | Interface | Required fields: `kind`, `when`, `refusal`, `payload`. |
| [`RevealPrompt`](src/v2/hooks.ts#L75) | Interface | Required fields: `pointer`, `marking`, `purposes`. |
| [`ReviewSpec`](src/v2/define.ts#L278) | TypeAlias | — |
| [`Rounding`](src/v2/brand.ts#L38) | TypeAlias | `` "refuse" \| "toward_zero" \| "half_even" \| "half_away_from_zero" \| "floor" `` |
| [`RowWrites`](src/v2/define.ts#L379) | TypeAlias | `` { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> } `` |
| [`RuleDefinition`](src/v2/builders.ts#L183) | Interface | Required fields: `kind`, `id`, `params`, `output`, `body`. Optional fields: `slice`, `bound`. |
| [`RunProof`](src/v2/hooks.ts#L120) | TypeAlias | `` Proof<`run:${Id}`> `` |
| [`ScopeDimension`](src/v2/define.ts#L70) | TypeAlias | `` "org" \| "tenant" \| "workspace" \| "environment" \| "business_unit" `` |
| [`SemVer`](src/v2/define.ts#L8) | TypeAlias | `` `${number}.${number}.${number}` `` |
| [`SeparationOfDutiesSpec`](src/v2/define.ts#L445) | TypeAlias | — |
| [`SettingDef`](src/v2/define.ts#L412) | Interface | Required fields: `kind`, `key`, `type`, `value`, `effectiveFrom`, `effectiveTo`. |
| [`SettingValue`](src/v2/define.ts#L421) | TypeAlias | `` V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string `` |
| [`SliceEntry`](src/v2/builders.ts#L170) | TypeAlias | — |
| [`SubmitActionCmd`](src/v2/hooks.ts#L157) | Interface | Required fields: `_tag`, `actionId`, `input`, `proof`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`T`](src/v2/builders.ts#L73) | Variable | — |
| [`Timer`](src/v2/define.ts#L336) | TypeAlias | — |
| [`TimerDeadline`](src/v2/define.ts#L331) | TypeAlias | `` { readonly kind: "nextLocalDayStart" readonly timezone?: string } & NextLocalDayStartTarget<B> `` |
| [`Transfer`](src/v2/define.ts#L287) | Interface | Required fields: `ledger`, `from`, `to`, `amount`. |
| [`TypeSpec`](src/v2/builders.ts#L24) | TypeAlias | `` { readonly kind: string readonly spec?: unknown readonly [valueType]?: V readonly [unitCode]?: Unit } `` |
| [`UnknownPolicy`](src/v2/builders.ts#L193) | TypeAlias | `` "refuse" \| "require_approval" `` |
| [`UseNornAction`](src/v2/hooks.ts#L150) | TypeAlias | `` <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id> `` |
| [`ViewColumn`](src/v2/view.ts#L47) | TypeAlias | — |
| [`ViewDef`](src/v2/view.ts#L66) | Interface | Required fields: `kind`, `viewId`, `from`, `where`, `groupBy`, `select`, `orderBy`, `limit`, `access`. |
| [`ViewLimit`](src/v2/view.ts#L60) | Interface | Required fields: `default`, `max`. |
| [`WriteShape`](src/v2/define.ts#L193) | TypeAlias | `` WriteFields<Bound<D>> `` |
| [`collaborative`](src/v2/define.ts#L527) | Variable | — |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`marking`](src/v2/define.ts#L521) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |

## `@norn/authoring/client`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionCaller`](src/client/index.ts#L258) | Interface | Required fields: `ids`, `input`, `refusals`, `consumption`, `requiredConfirmation`, `refusalCodes`, `encode`, `refused`. Optional fields: `reviewSubject`. |
| [`ActionMeta`](src/client/index.ts#L251) | Interface | Optional fields: `reviewSubject`, `consumption`, `requiredConfirmation`. |
| [`ActionReceipt`](src/client/wire.ts#L131) | Interface | Required fields: `outcome`, `objectType`, `objectId`, `version`, `receiptHash`, `commitSeq`, `recordedAtMs`. |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`CapabilityToken`](src/client/local-cell.ts#L13) | Interface | Required fields: `claims`, `signature`. |
| [`CapacityDecisionPanelOptions`](src/client/decision-panel.ts#L7) | TypeAlias | — |
| [`CapacityGoal`](src/client/decision.ts#L11) | TypeAlias | — |
| [`CellWasm`](src/client/local-cell.ts#L58) | Interface | Required fields: `loadSnapshot`, `preflight`, `explain`. |
| [`ClientOptions`](src/client/index.ts#L444) | TypeAlias | `` NornClientOptions `` |
| [`Comparable`](src/client/index.ts#L345) | TypeAlias | `` [V] extends [Masked<infer T>] ? T : V `` |
| [`Consumption`](src/v2/define.ts#L12) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`CoreTypeJson`](src/client/index.ts#L24) | TypeAlias | — |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecisionCertificate`](src/client/decision.ts#L88) | TypeAlias | `` typeof Certificate.Type `` |
| [`DecisionResult`](src/client/decision.ts#L89) | TypeAlias | `` { readonly ok: true; readonly certificate: DecisionCertificate } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`Decoded`](src/client/index.ts#L35) | TypeAlias | `` { readonly ok: true; readonly value: V } \| { readonly ok: false; readonly pointer: string; readonly expected: string } `` |
| [`EncryptedHistoryRecord`](src/client/forecast-history.ts#L50) | Interface | Required fields: `namespace`, `id`, `sequence`, `iv`, `ciphertext`. |
| [`EncryptedIndexedDbForecastHistory`](src/client/forecast-history.ts#L263) | Class | — |
| [`EnvelopePage`](src/client/wire.ts#L211) | Interface | Required fields: `records`, `next`, `total`, `quarantineCount`. |
| [`Explanation`](src/client/local-cell.ts#L40) | Interface | Required fields: `code`, `category`, `summary`, `fix`, `law`, `subject`, `retryable`. |
| [`FetchLike`](src/client/http.ts#L14) | TypeAlias | — |
| [`FieldSchema`](src/client/index.ts#L37) | TypeAlias | `` CoreTypeJson \| { readonly kind: "link" \| "links"; readonly target: string } `` |
| [`FilterClause`](src/client/index.ts#L347) | TypeAlias | — |
| [`ForecastHistory`](src/client/forecast-history.ts#L319) | Class | — |
| [`ForecastHistoryBackend`](src/client/forecast-history.ts#L59) | Interface | Required fields: `read`, `append`. |
| [`ForecastHistoryEvent`](src/client/forecast-history.ts#L40) | TypeAlias | — |
| [`ForecastHistoryIdentity`](src/client/forecast-history.ts#L45) | Interface | Required fields: `encryptionKey`. |
| [`ForecastHistoryReport`](src/client/forecast-history.ts#L103) | Interface | Required fields: `forecasts`, `outcomes`, `corrections`, `duplicateEvents`, `stale`, `horizons`. |
| [`ForecastHistoryScope`](src/client/forecast-history.ts#L2) | Interface | Required fields: `cellScope`, `orgId`, `environmentId`, `actor`, `purpose`, `clearanceDigest`. |
| [`ForecastStep`](src/client/forecast-history.ts#L12) | Interface | Required fields: `targetAt`, `horizon`, `p10`, `p50`, `p90`. |
| [`HorizonScore`](src/client/forecast-history.ts#L93) | Interface | Required fields: `horizon`, `count`, `missing`, `pending`, `meanAbsoluteError`, `intervalCoverage`. |
| [`HttpTransportOptions`](src/client/http.ts#L67) | Interface | Required fields: `baseUrl`, `orgId`, `environmentId`. Optional fields: `live`, `headers`, `fetch`, `newIdempotencyKey`. |
| [`ImpactCapability`](src/client/impact.ts#L187) | Interface | Required fields: `role`, `capability`. |
| [`ImpactEvidence`](src/client/impact.ts#L59) | TypeAlias | — |
| [`ImpactFields`](src/client/impact.ts#L1) | TypeAlias | `` Readonly<Record<string, string \| boolean \| number>> `` |
| [`ImpactInput`](src/client/impact.ts#L24) | TypeAlias | — |
| [`ImpactObservation`](src/client/impact.ts#L9) | TypeAlias | — |
| [`ImpactPatch`](src/client/impact.ts#L35) | Interface | Required fields: `destination`, `updateMask`, `patch`. |
| [`ImpactProjection`](src/client/impact.ts#L4) | Interface | Required fields: `destination`, `fields`. |
| [`ImpactRow`](src/client/impact.ts#L42) | Interface | Required fields: `key`, `change`, `fields`. Optional fields: `current`, `candidate`, `proposed`. |
| [`ImpactRun`](src/client/impact.ts#L19) | Interface | Required fields: `observations`. Optional fields: `projection`. |
| [`ImpactTotal`](src/client/impact.ts#L52) | Interface | Required fields: `field`, `current`, `candidate`, `difference`. |
| [`IntentId`](src/client/index.ts#L392) | TypeAlias | `` string & { readonly [intentBrand]: true } `` |
| [`InvalidateScope`](src/client/index.ts#L384) | Interface | Optional fields: `actionId`, `objectType`, `id`. |
| [`IssuedForecast`](src/client/forecast-history.ts#L21) | Interface | Required fields: `id`, `model`, `modelVersion`, `evidenceDigest`, `issuedAt`, `steps`. |
| [`ListQuery`](src/client/index.ts#L362) | Interface | Optional fields: `filter`, `sort`, `limit`, `after`. |
| [`ListedObject`](src/client/index.ts#L370) | Interface | Required fields: `id`, `state`. |
| [`LiveSource`](src/client/http.ts#L44) | Interface | Required fields: `subscribe`. |
| [`LoadedState`](src/client/index.ts#L343) | TypeAlias | `` Exclude<ObjectState<Row>, { readonly status: "loading" }> `` |
| [`LocalActionMsg`](src/client/local-cell.ts#L5) | Interface | Required fields: `actionId`, `ids`, `input`, `idempotencyKey`. |
| [`LocalCell`](src/client/local-cell.ts#L51) | Interface | Required fields: `preflight`, `explain`, `apply`. |
| [`LocalPreflight`](src/client/local-cell.ts#L31) | Interface | Required fields: `canRun`, `refusal`, `maskedFields`, `revealPrompt`, `optimisticPreview`. |
| [`Markings`](src/client/index.ts#L151) | TypeAlias | `` Readonly<Record<string, ReadonlyArray<string>>> `` |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`NornClient`](src/client/index.ts#L403) | Interface | Required fields: `planCapacity`, `watchCapacity`, `checkCapacity`, `review`, `accept`, `watchObject`, `prepare`, `submit`, `useNornAction`, `check`, `retry`, `useNornObject`, `list`, `lookupView`, `view`, `invalidate`, `subscribe`. |
| [`NornClientOptions`](src/client/index.ts#L437) | Interface | Optional fields: `newIdempotencyKey`, `local`, `nextTurn`, `now`. |
| [`NornRequestError`](src/client/http.ts#L57) | Class | — |
| [`NornTransport`](src/client/http.ts#L28) | Interface | Required fields: `preflight`, `submit`, `load`. Optional fields: `applyCapacity`, `decision`, `watchView`, `watch`, `review`, `authorize`, `query`, `queryView`, `lookupView`. |
| [`ObjectDecoder`](src/client/index.ts#L203) | Interface | Required fields: `objectType`, `fields`, `markings`, `decode`. |
| [`ObjectEnvelope`](src/client/wire.ts#L162) | Interface | Required fields: `objectType`, `id`, `version`, `values`, `withheld`, `withheldProperties`, `maskedFields`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectIdCodec`](src/client/index.ts#L45) | Interface | Required fields: `objectType`, `parse`. |
| [`ObjectPage`](src/client/index.ts#L376) | Interface | Required fields: `items`, `next`, `total`, `quarantineCount`. |
| [`ObjectQueryWire`](src/client/http.ts#L20) | Interface | Optional fields: `limit`, `sort`, `filter`, `after`. |
| [`ObjectState`](src/client/index.ts#L330) | TypeAlias | — |
| [`PendingDecision`](src/v2/hooks.ts#L99) | Interface | Required fields: `id`, `expiresAtMs`. |
| [`PreparedIntent`](src/client/index.ts#L395) | Interface | Required fields: `intentId`, `actionId`, `idempotencyKey`, `body`. |
| [`QueryTotal`](src/client/wire.ts#L205) | Interface | Required fields: `count`, `approximate`. |
| [`RealizedOutcome`](src/client/forecast-history.ts#L31) | Interface | Required fields: `id`, `forecastId`, `targetAt`, `recordedAt`, `value`. Optional fields: `supersedes`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RequiredConfirmation`](src/client/index.ts#L248) | TypeAlias | `` "none" \| "click" \| "typed" `` |
| [`ReviewAnswer`](src/client/review.ts#L41) | TypeAlias | `` typeof Answer.Type \| { readonly ok: false; readonly finding: typeof Finding.Type } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`ReviewCommit`](src/client/review.ts#L106) | TypeAlias | `` { readonly ok: true; readonly receiptHash: string } \| Extract<ReviewAnswer, { readonly ok: false }> `` |
| [`ReviewedClaim`](src/client/review.ts#L43) | TypeAlias | `` typeof Claim.Type `` |
| [`RowCount`](src/v2/brand.ts#L2) | TypeAlias | `` number & { readonly [rowCountBrand]: T } `` |
| [`Send`](src/client/index.ts#L305) | TypeAlias | `` (url: string, init?: RequestInit) => Promise<Response> `` |
| [`Settlement`](src/v2/hooks.ts#L114) | TypeAlias | — |
| [`SortKey`](src/client/index.ts#L356) | Interface | Required fields: `property`. Optional fields: `direction`. |
| [`SubmitOptions`](src/v2/hooks.ts#L110) | Interface | Optional fields: `idempotencyKey`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`ViewKey`](src/client/index.ts#L231) | TypeAlias | `` { [K in TextColumn<Row>]: Readonly<Pick<Row, K> & Partial<Pick<Row, TextColumn<Row>>>> }[TextColumn<Row>] `` |
| [`ViewRead`](src/client/index.ts#L222) | Interface | Required fields: `viewId`, `rowCounts`, `limit`, `decode`. |
| [`acceptReview`](src/client/review.ts#L108) | Function | `` Promise<ReviewCommit> `` |
| [`actionCaller`](src/client/index.ts#L270) | Variable | — |
| [`appendForecastHistory`](src/client/forecast-history.ts#L164) | Function | `` ReadonlyArray<ForecastHistoryEvent> `` |
| [`capacitySchedules`](src/client/decision.ts#L32) | Function | `` ReadonlyArray<ReadonlyArray<number>> `` |
| [`clientRefusal`](src/client/wire.ts#L79) | Variable | — |
| [`compareCapabilities`](src/client/impact.ts#L192) | Function | — |
| [`compareImpact`](src/client/impact.ts#L151) | Function | `` ImpactEvidence `` |
| [`confirmedFacts`](src/client/review.ts#L50) | Function | — |
| [`createHttpTransport`](src/client/http.ts#L80) | Function | `` NornTransport `` |
| [`createNornClient`](src/client/index.ts#L494) | Function | `` NornClient `` |
| [`decodeEnvelope`](src/client/wire.ts#L185) | Function | `` ObjectEnvelope \| null `` |
| [`decodeField`](src/client/index.ts#L86) | Function | `` Decoded<unknown> `` |
| [`decodePage`](src/client/wire.ts#L218) | Function | `` EnvelopePage \| null `` |
| [`decodePending`](src/client/wire.ts#L155) | Function | `` PendingDecision \| null `` |
| [`decodeReceipt`](src/client/wire.ts#L147) | Function | `` ActionReceipt \| null `` |
| [`decodeRecord`](src/client/index.ts#L139) | Function | `` Decoded<unknown> `` |
| [`decodeRefusal`](src/client/wire.ts#L111) | Function | `` Refusal `` |
| [`evaluateForecastHistory`](src/client/forecast-history.ts#L196) | Function | `` ForecastHistoryReport `` |
| [`historyFor`](src/client/review.ts#L46) | Function | `` readonly ReviewedClaim[] `` |
| [`hostedTransport`](src/client/index.ts#L309) | Function | `` NornTransport `` |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`mountCapacityDecisionPanel`](src/client/decision-panel.ts#L190) | Function | `` () => void `` |
| [`objectDecoder`](src/client/index.ts#L210) | Variable | — |
| [`objectIdOf`](src/client/index.ts#L50) | Variable | — |
| [`parseDate`](src/client/index.ts#L60) | Variable | — |
| [`parseDecimal`](src/client/index.ts#L58) | Variable | — |
| [`recordCapacity`](src/client/live-forecast.ts#L19) | Function | `` Promise<ForecastHistoryReport> `` |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |
| [`reviewEvidence`](src/client/review.ts#L69) | Function | `` Promise<ReviewAnswer> `` |
| [`trackCapacity`](src/client/live-forecast.ts#L72) | Function | `` () => void `` |
| [`validImpactProjection`](src/client/impact.ts#L71) | Function | `` boolean `` |
| [`viewQuery`](src/client/index.ts#L238) | Variable | — |
| [`wasmLocalCell`](src/client/local-cell.ts#L67) | Function | `` LocalCell `` |

## `@norn/authoring/testing`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`SignedCell`](src/testing.ts#L28) | Interface | Required fields: `baseUrl`, `authorization`, `transport`, `restart`. |
| [`SignedCellOptions`](src/testing.ts#L11) | Interface | Required fields: `project`, `orgId`, `environmentId`. Optional fields: `source`, `executable`, `startupTimeoutMs`. |
| [`TestPrincipal`](src/testing.ts#L21) | Interface | Required fields: `subject`, `role`. Optional fields: `domainRoles`. |
| [`withSignedCell`](src/testing.ts#L248) | Function | `` Promise<A> `` |

## `@norn/authoring/client/effect`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`NornActions`](src/client/effect.ts#L5) | Class | — |
| [`actionStates`](src/client/effect.ts#L32) | Variable | — |
| [`checkAction`](src/client/effect.ts#L47) | Variable | — |
| [`nornActionsLayer`](src/client/effect.ts#L7) | Variable | — |
| [`objectStates`](src/client/effect.ts#L9) | Variable | — |
| [`submitAction`](src/client/effect.ts#L50) | Variable | — |

## `@norn/authoring/codegen`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`CodegenError`](src/codegen/v2.ts#L8) | Class | — |
| [`GenerateOptions`](src/codegen/v2.ts#L596) | Interface | Optional fields: `base`. |
| [`codegenCli`](src/codegen/v2.ts#L673) | Function | `` Promise<number> `` |
| [`generateTypes`](src/codegen/v2.ts#L600) | Function | `` string `` |
| [`readArtifactSet`](src/codegen/v2.ts#L650) | Function | `` unknown[] `` |
