# @norn/authoring API

Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.

## `@norn/authoring`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Abac`](src/v2/define.ts#L476) | Interface | Optional fields: `makerChecker`, `rules`. |
| [`AccessDef`](src/v2/define.ts#L432) | Interface | Required fields: `kind`, `policyId`, `roles`, `grants`, `reveal`, `declassify`, `abac`, `separationOfDuties`. |
| [`ActionCtx`](src/v2/define.ts#L219) | TypeAlias | — |
| [`ActionDef`](src/v2/define.ts#L355) | Interface | Required fields: `kind`, `actionId`, `consumes`, `pins`, `produces`, `input`, `refusal`, `access`, `decide`, `commands`, `timers`, `acceptReceipt`, `ownedRows`, `confidentialOutcome`. Optional fields: `decisionBasis`, `authority`, `review`, `global`, `preflightOnly`. |
| [`ActionHookState`](src/v2/hooks.ts#L136) | TypeAlias | — |
| [`ActionMsg`](src/v2/hooks.ts#L153) | TypeAlias | — |
| [`ActionRef`](src/v2/hooks.ts#L124) | Interface | Required fields: `actionId`. Optional fields: `io`. |
| [`Actor`](src/v2/define.ts#L214) | Interface | Required fields: `id`, `roles`. |
| [`AffineAction`](src/v2/builders.ts#L199) | Interface | Required fields: `kind`, `actionId`, `consumes`, `produces`, `pins`. |
| [`Agg`](src/v2/view.ts#L15) | Variable | — |
| [`AggFn`](src/v2/view.ts#L6) | TypeAlias | `` "count" \| "sum" \| "avg" \| "min" \| "max" `` |
| [`Aggregate`](src/v2/view.ts#L9) | Interface | Required fields: `kind`, `fun`, `column`. |
| [`BindingMode`](src/v2/brand.ts#L21) | TypeAlias | `` "consume" \| "produce" \| "pin" `` |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`Cardinality`](src/v2/define.ts#L11) | TypeAlias | `` "one" \| "optional" \| "many" \| "oneOrMore" `` |
| [`Catalog`](src/v2/define.ts#L98) | Interface | Required fields: `tier`, `action`, `rows`. |
| [`ClaimHandle`](src/v2/brand.ts#L23) | TypeAlias | `` { readonly name: string readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T } } `` |
| [`Command`](src/v2/define.ts#L305) | Interface | Required fields: `connector`, `operation`, `doctype`. Optional fields: `name`, `fields`, `sessionKind`. |
| [`ConceptId`](src/v2/brand.ts#L34) | TypeAlias | `` ObjectTypeName `` |
| [`ConflictPolicy`](src/v2/resolve.ts#L30) | Interface | Required fields: `onConflict`. |
| [`Consumption`](src/v2/brand.ts#L40) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`Currency`](src/v2/brand.ts#L13) | TypeAlias | `` C & { readonly [currencyBrand]: C } `` |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecimalString`](src/v2/brand.ts#L28) | TypeAlias | `` `${number}` `` |
| [`Decision`](src/v2/define.ts#L282) | Interface | Optional fields: `refuse`, `write`, `transfers`. |
| [`DerivationBound`](src/v2/builders.ts#L173) | TypeAlias | `` { readonly kind: "bounded"; readonly lo: number; readonly hi: number } \| { readonly kind: "non_negative" } `` |
| [`DomainDef`](src/v2/define.ts#L46) | Interface | Required fields: `kind`, `namespace`, `version`, `scope`, `access`. Optional fields: `timezone`. |
| [`DomainLaw`](src/v2/define.ts#L401) | Interface | Required fields: `kind`, `id`, `on`, `invariant`. Optional fields: `onUnknown`. |
| [`E`](src/v2/builders.ts#L103) | Variable | — |
| [`EditsRef`](src/v2/define.ts#L296) | Interface | Required fields: `kind`, `objectType`, `field`. |
| [`Expr`](src/v2/builders.ts#L31) | TypeAlias | `` { readonly op: string; readonly args: ReadonlyArray<unknown>; readonly [valueType]?: V } `` |
| [`FieldPresentation`](src/v2/presentation.ts#L4) | Interface | Optional fields: `label`, `hidden`, `technical`, `values`. |
| [`GlossaryLock`](src/v2/lexicon.ts#L38) | Interface | Required fields: `term`, `mode`. Optional fields: `caseSensitive`. |
| [`GlossaryMode`](src/v2/lexicon.ts#L33) | TypeAlias | `` \| { readonly kind: "do_not_translate" \| "DoNotTranslate" } \| { readonly kind: "fixed" \| "Fixed"; readonly byLocale: LocaleText } `` |
| [`GoalDef`](src/v2/goal.ts#L18) | Interface | Required fields: `kind`, `goalId`, `constraints`, `objectives`, `access`. |
| [`GoalObjective`](src/v2/goal.ts#L8) | TypeAlias | — |
| [`InterfaceName`](src/v2/define.ts#L7) | TypeAlias | `` ObjectTypeName `` |
| [`IsoDate`](src/v2/brand.ts#L30) | TypeAlias | `` `${number}-${number}-${number}` `` |
| [`LabelReviewStatus`](src/v2/lexicon.ts#L10) | TypeAlias | `` "needs_review" \| "reviewed" `` |
| [`LabelTarget`](src/v2/lexicon.ts#L12) | TypeAlias | — |
| [`LawDefinition`](src/v2/builders.ts#L189) | Interface | Required fields: `kind`, `id`, `params`, `holds`. Optional fields: `slice`, `onUnknown`. |
| [`LedgerDef`](src/v2/define.ts#L422) | Interface | Required fields: `kind`, `id`, `on`, `quantity`, `unit`, `negative`. |
| [`LexiconDef`](src/v2/lexicon.ts#L82) | Interface | Required fields: `kind`, `id`, `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconEntry`](src/v2/lexicon.ts#L45) | Interface | Required fields: `target`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`LexiconLayer`](src/v2/lexicon.ts#L8) | TypeAlias | `` "base" \| "industry" \| "tenant" `` |
| [`LexiconSpec`](src/v2/lexicon.ts#L68) | Interface | Required fields: `id`. Optional fields: `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconUiString`](src/v2/lexicon.ts#L56) | Interface | Required fields: `namespace`, `contentHash`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`Lifecycle`](src/v2/define.ts#L85) | Interface | Required fields: `states`, `initial`. Optional fields: `endings`. |
| [`LifecycleEndings`](src/v2/define.ts#L80) | TypeAlias | `` { readonly [S in State]?: LifecycleOutcome } `` |
| [`LifecycleOutcome`](src/v2/define.ts#L78) | TypeAlias | `` "completed" \| "compensated" \| "cancelled" \| "breached_visible" \| "resting" `` |
| [`LinkSpec`](src/v2/define.ts#L25) | Interface | Required fields: `kind`, `target`, `cardinality`. |
| [`LocaleText`](src/v2/lexicon.ts#L6) | TypeAlias | `` Readonly<Record<string, string>> `` |
| [`Marked`](src/v2/define.ts#L16) | Interface | Required fields: `kind`, `marking`, `spec`. |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`MatchArm`](src/v2/define.ts#L527) | Interface | Required fields: `when`, `value`. |
| [`MembershipDef`](src/v2/define.ts#L507) | Interface | Required fields: `kind`, `id`, `on`, `subject`, `status`, `active`, `from`, `until`, `timezone`, `keepers`, `withoutRecord`. |
| [`NamingSeries`](src/v2/define.ts#L58) | Interface | Required fields: `prefix`. Optional fields: `pad`, `reset`, `property`. |
| [`Native`](src/v2/builders.ts#L32) | TypeAlias | — |
| [`NoOverlapDef`](src/v2/define.ts#L493) | Interface | Required fields: `kind`, `id`, `on`, `partitionBy`, `start`, `end`. |
| [`Norn`](src/v2/builders.ts#L246) | Variable | — |
| [`ObjectBindings`](src/v2/define.ts#L138) | Interface | — |
| [`ObjectDef`](src/v2/define.ts#L105) | Interface | Required fields: `kind`, `objectType`, `implements`, `consumption`, `properties`, `links`, `lifecycle`, `markings`, `extends`, `unique`, `namingSeries`, `ownedRows`. Optional fields: `conceptId`, `catalog`, `presentation`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectTypeName`](src/v2/brand.ts#L32) | TypeAlias | `` `${string}.${Capitalize<string>}` `` |
| [`ObjectView`](src/v2/define.ts#L151) | TypeAlias | `` ReadFields<Bound<D>> `` |
| [`Operand`](src/v2/builders.ts#L55) | TypeAlias | `` Expr<V> \| Literal<V> \| (null extends V ? null : never) `` |
| [`OptimisticPreview`](src/v2/hooks.ts#L91) | Interface | Required fields: `status`, `output`, `changes`, `checkerReceipt`. |
| [`OrderKey`](src/v2/view.ts#L50) | Interface | Required fields: `column`. Optional fields: `direction`. |
| [`OwnedRows`](src/v2/define.ts#L66) | Interface | Required fields: `of`. Optional fields: `max`, `rowId`, `order`, `cascade`. |
| [`P`](src/v2/define.ts#L536) | Variable | — |
| [`Pattern`](src/v2/define.ts#L524) | TypeAlias | `` { readonly pat: string; readonly args: ReadonlyArray<unknown> } \| boolean \| number \| string `` |
| [`PluralForms`](src/v2/lexicon.ts#L24) | Interface | Optional fields: `zero`, `one`, `two`, `few`, `many`, `other`. |
| [`Presentation`](src/v2/presentation.ts#L12) | Interface | Optional fields: `title`, `description`, `titleProperty`, `summaryColumns`, `fields`. |
| [`PreviewChange`](src/v2/hooks.ts#L82) | Interface | Required fields: `objectType`, `objectId`, `property`, `before`, `after`. |
| [`PrincipalRef`](src/v2/define.ts#L487) | Interface | Required fields: `principal`. Optional fields: `match`. |
| [`Proof`](src/v2/brand.ts#L19) | TypeAlias | `` { readonly [proofBrand]: Tag } `` |
| [`ProseSpec`](src/v2/define.ts#L22) | TypeAlias | `` TypeSpec<V, "norn.prose"> `` |
| [`QualifiedId`](src/v2/brand.ts#L36) | TypeAlias | `` `${string}.${string}` `` |
| [`RankedSources`](src/v2/resolve.ts#L38) | Interface | Required fields: `onMissing`. |
| [`ReceiptSpec`](src/v2/define.ts#L346) | Interface | Required fields: `referenceField`, `manifestDigest`, `digestProperty`. Optional fields: `binding`, `resultBindings`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RefusalDef`](src/v2/define.ts#L190) | Interface | Required fields: `kind`, `code`, `status`, `payload`. Optional fields: `message`. |
| [`RefusalDiagnostic`](src/v2/hooks.ts#L15) | Interface | Required fields: `code`, `severity`, `message`, `span`. Optional fields: `law`, `witness`. |
| [`RefusalReason`](src/v2/hooks.ts#L7) | Interface | Required fields: `law`, `subject`, `values`. Optional fields: `pin`. |
| [`RefuseIf`](src/v2/define.ts#L199) | Interface | Required fields: `kind`, `when`, `refusal`, `payload`. |
| [`Resolution`](src/v2/resolve.ts#L21) | Interface | Required fields: `value`, `source`, `outcome`, `reason`, `disagreed`. |
| [`ResolutionPolicy`](src/v2/resolve.ts#L50) | Interface | Required fields: `when`, `prefer`. |
| [`RevealPrompt`](src/v2/hooks.ts#L75) | Interface | Required fields: `pointer`, `marking`, `purposes`. |
| [`Review`](src/v2/resolve.ts#L15) | Interface | Required fields: `kind`, `reason`. |
| [`ReviewSpec`](src/v2/define.ts#L265) | TypeAlias | — |
| [`Rounding`](src/v2/brand.ts#L38) | TypeAlias | `` "refuse" \| "toward_zero" \| "half_even" \| "half_away_from_zero" \| "floor" `` |
| [`RowWrites`](src/v2/define.ts#L377) | TypeAlias | `` { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> } `` |
| [`RuleDefinition`](src/v2/builders.ts#L176) | Interface | Required fields: `kind`, `id`, `params`, `output`, `body`. Optional fields: `slice`, `bound`. |
| [`RunProof`](src/v2/hooks.ts#L121) | TypeAlias | `` Proof<`run:${Id}`> `` |
| [`ScopeDimension`](src/v2/define.ts#L55) | TypeAlias | `` "org" \| "tenant" \| "workspace" \| "environment" \| "business_unit" `` |
| [`SemVer`](src/v2/define.ts#L9) | TypeAlias | `` `${number}.${number}.${number}` `` |
| [`SeparationOfDutiesSpec`](src/v2/define.ts#L443) | TypeAlias | — |
| [`SettingDef`](src/v2/define.ts#L410) | Interface | Required fields: `kind`, `key`, `type`, `value`, `effectiveFrom`, `effectiveTo`. |
| [`SettingValue`](src/v2/define.ts#L419) | TypeAlias | `` V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string `` |
| [`SliceEntry`](src/v2/builders.ts#L163) | TypeAlias | — |
| [`SourceOrder`](src/v2/resolve.ts#L47) | TypeAlias | `` [Left] extends [never] ? RankedSources<C> : UnrankedSources<C, Left> `` |
| [`SubmitActionCmd`](src/v2/hooks.ts#L158) | Interface | Required fields: `_tag`, `actionId`, `input`, `proof`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`T`](src/v2/builders.ts#L74) | Variable | — |
| [`Timer`](src/v2/define.ts#L331) | TypeAlias | — |
| [`TimerDeadline`](src/v2/define.ts#L326) | TypeAlias | `` { readonly kind: "nextLocalDayStart" readonly timezone?: string } & NextLocalDayStartTarget<B> `` |
| [`Tone`](src/v2/presentation.ts#L1) | TypeAlias | `` "neutral" \| "info" \| "positive" \| "warning" \| "critical" `` |
| [`Transfer`](src/v2/define.ts#L274) | Interface | Required fields: `ledger`, `from`, `to`, `amount`. |
| [`TypeSpec`](src/v2/builders.ts#L25) | TypeAlias | `` { readonly kind: string readonly spec?: unknown readonly [valueType]?: V readonly [unitCode]?: Unit } `` |
| [`UnknownPolicy`](src/v2/builders.ts#L186) | TypeAlias | `` "refuse" \| "require_approval" `` |
| [`UnrankedSources`](src/v2/resolve.ts#L43) | Interface | Required fields: `fallback`. |
| [`UseNornAction`](src/v2/hooks.ts#L151) | TypeAlias | `` <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id> `` |
| [`ViewColumn`](src/v2/view.ts#L43) | TypeAlias | — |
| [`ViewDef`](src/v2/view.ts#L62) | Interface | Required fields: `kind`, `viewId`, `from`, `where`, `groupBy`, `select`, `orderBy`, `limit`, `access`. Optional fields: `presentation`. |
| [`ViewLimit`](src/v2/view.ts#L56) | Interface | Required fields: `default`, `max`. |
| [`WriteShape`](src/v2/define.ts#L183) | TypeAlias | `` WriteFields<Bound<D>> `` |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`marking`](src/v2/define.ts#L545) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |

## `@norn/authoring/v2`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Abac`](src/v2/define.ts#L476) | Interface | Optional fields: `makerChecker`, `rules`. |
| [`AccessDef`](src/v2/define.ts#L432) | Interface | Required fields: `kind`, `policyId`, `roles`, `grants`, `reveal`, `declassify`, `abac`, `separationOfDuties`. |
| [`ActionCtx`](src/v2/define.ts#L219) | TypeAlias | — |
| [`ActionDef`](src/v2/define.ts#L355) | Interface | Required fields: `kind`, `actionId`, `consumes`, `pins`, `produces`, `input`, `refusal`, `access`, `decide`, `commands`, `timers`, `acceptReceipt`, `ownedRows`, `confidentialOutcome`. Optional fields: `decisionBasis`, `authority`, `review`, `global`, `preflightOnly`. |
| [`ActionHookState`](src/v2/hooks.ts#L136) | TypeAlias | — |
| [`ActionMsg`](src/v2/hooks.ts#L153) | TypeAlias | — |
| [`ActionRef`](src/v2/hooks.ts#L124) | Interface | Required fields: `actionId`. Optional fields: `io`. |
| [`Actor`](src/v2/define.ts#L214) | Interface | Required fields: `id`, `roles`. |
| [`AffineAction`](src/v2/builders.ts#L199) | Interface | Required fields: `kind`, `actionId`, `consumes`, `produces`, `pins`. |
| [`Agg`](src/v2/view.ts#L15) | Variable | — |
| [`AggFn`](src/v2/view.ts#L6) | TypeAlias | `` "count" \| "sum" \| "avg" \| "min" \| "max" `` |
| [`Aggregate`](src/v2/view.ts#L9) | Interface | Required fields: `kind`, `fun`, `column`. |
| [`BindingMode`](src/v2/brand.ts#L21) | TypeAlias | `` "consume" \| "produce" \| "pin" `` |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`Cardinality`](src/v2/define.ts#L11) | TypeAlias | `` "one" \| "optional" \| "many" \| "oneOrMore" `` |
| [`Catalog`](src/v2/define.ts#L98) | Interface | Required fields: `tier`, `action`, `rows`. |
| [`ClaimHandle`](src/v2/brand.ts#L23) | TypeAlias | `` { readonly name: string readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T } } `` |
| [`Command`](src/v2/define.ts#L305) | Interface | Required fields: `connector`, `operation`, `doctype`. Optional fields: `name`, `fields`, `sessionKind`. |
| [`ConceptId`](src/v2/brand.ts#L34) | TypeAlias | `` ObjectTypeName `` |
| [`ConflictPolicy`](src/v2/resolve.ts#L30) | Interface | Required fields: `onConflict`. |
| [`Consumption`](src/v2/brand.ts#L40) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`Currency`](src/v2/brand.ts#L13) | TypeAlias | `` C & { readonly [currencyBrand]: C } `` |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecimalString`](src/v2/brand.ts#L28) | TypeAlias | `` `${number}` `` |
| [`Decision`](src/v2/define.ts#L282) | Interface | Optional fields: `refuse`, `write`, `transfers`. |
| [`DerivationBound`](src/v2/builders.ts#L173) | TypeAlias | `` { readonly kind: "bounded"; readonly lo: number; readonly hi: number } \| { readonly kind: "non_negative" } `` |
| [`DomainDef`](src/v2/define.ts#L46) | Interface | Required fields: `kind`, `namespace`, `version`, `scope`, `access`. Optional fields: `timezone`. |
| [`DomainLaw`](src/v2/define.ts#L401) | Interface | Required fields: `kind`, `id`, `on`, `invariant`. Optional fields: `onUnknown`. |
| [`E`](src/v2/builders.ts#L103) | Variable | — |
| [`EditsRef`](src/v2/define.ts#L296) | Interface | Required fields: `kind`, `objectType`, `field`. |
| [`Expr`](src/v2/builders.ts#L31) | TypeAlias | `` { readonly op: string; readonly args: ReadonlyArray<unknown>; readonly [valueType]?: V } `` |
| [`FieldPresentation`](src/v2/presentation.ts#L4) | Interface | Optional fields: `label`, `hidden`, `technical`, `values`. |
| [`GlossaryLock`](src/v2/lexicon.ts#L38) | Interface | Required fields: `term`, `mode`. Optional fields: `caseSensitive`. |
| [`GlossaryMode`](src/v2/lexicon.ts#L33) | TypeAlias | `` \| { readonly kind: "do_not_translate" \| "DoNotTranslate" } \| { readonly kind: "fixed" \| "Fixed"; readonly byLocale: LocaleText } `` |
| [`GoalDef`](src/v2/goal.ts#L18) | Interface | Required fields: `kind`, `goalId`, `constraints`, `objectives`, `access`. |
| [`GoalObjective`](src/v2/goal.ts#L8) | TypeAlias | — |
| [`InterfaceName`](src/v2/define.ts#L7) | TypeAlias | `` ObjectTypeName `` |
| [`IsoDate`](src/v2/brand.ts#L30) | TypeAlias | `` `${number}-${number}-${number}` `` |
| [`LabelReviewStatus`](src/v2/lexicon.ts#L10) | TypeAlias | `` "needs_review" \| "reviewed" `` |
| [`LabelTarget`](src/v2/lexicon.ts#L12) | TypeAlias | — |
| [`LawDefinition`](src/v2/builders.ts#L189) | Interface | Required fields: `kind`, `id`, `params`, `holds`. Optional fields: `slice`, `onUnknown`. |
| [`LedgerDef`](src/v2/define.ts#L422) | Interface | Required fields: `kind`, `id`, `on`, `quantity`, `unit`, `negative`. |
| [`LexiconDef`](src/v2/lexicon.ts#L82) | Interface | Required fields: `kind`, `id`, `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconEntry`](src/v2/lexicon.ts#L45) | Interface | Required fields: `target`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`LexiconLayer`](src/v2/lexicon.ts#L8) | TypeAlias | `` "base" \| "industry" \| "tenant" `` |
| [`LexiconSpec`](src/v2/lexicon.ts#L68) | Interface | Required fields: `id`. Optional fields: `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. |
| [`LexiconUiString`](src/v2/lexicon.ts#L56) | Interface | Required fields: `namespace`, `contentHash`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. |
| [`Lifecycle`](src/v2/define.ts#L85) | Interface | Required fields: `states`, `initial`. Optional fields: `endings`. |
| [`LifecycleEndings`](src/v2/define.ts#L80) | TypeAlias | `` { readonly [S in State]?: LifecycleOutcome } `` |
| [`LifecycleOutcome`](src/v2/define.ts#L78) | TypeAlias | `` "completed" \| "compensated" \| "cancelled" \| "breached_visible" \| "resting" `` |
| [`LinkSpec`](src/v2/define.ts#L25) | Interface | Required fields: `kind`, `target`, `cardinality`. |
| [`LocaleText`](src/v2/lexicon.ts#L6) | TypeAlias | `` Readonly<Record<string, string>> `` |
| [`Marked`](src/v2/define.ts#L16) | Interface | Required fields: `kind`, `marking`, `spec`. |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`MatchArm`](src/v2/define.ts#L527) | Interface | Required fields: `when`, `value`. |
| [`MembershipDef`](src/v2/define.ts#L507) | Interface | Required fields: `kind`, `id`, `on`, `subject`, `status`, `active`, `from`, `until`, `timezone`, `keepers`, `withoutRecord`. |
| [`NamingSeries`](src/v2/define.ts#L58) | Interface | Required fields: `prefix`. Optional fields: `pad`, `reset`, `property`. |
| [`Native`](src/v2/builders.ts#L32) | TypeAlias | — |
| [`NoOverlapDef`](src/v2/define.ts#L493) | Interface | Required fields: `kind`, `id`, `on`, `partitionBy`, `start`, `end`. |
| [`Norn`](src/v2/builders.ts#L246) | Variable | — |
| [`ObjectBindings`](src/v2/define.ts#L138) | Interface | — |
| [`ObjectDef`](src/v2/define.ts#L105) | Interface | Required fields: `kind`, `objectType`, `implements`, `consumption`, `properties`, `links`, `lifecycle`, `markings`, `extends`, `unique`, `namingSeries`, `ownedRows`. Optional fields: `conceptId`, `catalog`, `presentation`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectTypeName`](src/v2/brand.ts#L32) | TypeAlias | `` `${string}.${Capitalize<string>}` `` |
| [`ObjectView`](src/v2/define.ts#L151) | TypeAlias | `` ReadFields<Bound<D>> `` |
| [`Operand`](src/v2/builders.ts#L55) | TypeAlias | `` Expr<V> \| Literal<V> \| (null extends V ? null : never) `` |
| [`OptimisticPreview`](src/v2/hooks.ts#L91) | Interface | Required fields: `status`, `output`, `changes`, `checkerReceipt`. |
| [`OrderKey`](src/v2/view.ts#L50) | Interface | Required fields: `column`. Optional fields: `direction`. |
| [`OwnedRows`](src/v2/define.ts#L66) | Interface | Required fields: `of`. Optional fields: `max`, `rowId`, `order`, `cascade`. |
| [`P`](src/v2/define.ts#L536) | Variable | — |
| [`Pattern`](src/v2/define.ts#L524) | TypeAlias | `` { readonly pat: string; readonly args: ReadonlyArray<unknown> } \| boolean \| number \| string `` |
| [`PluralForms`](src/v2/lexicon.ts#L24) | Interface | Optional fields: `zero`, `one`, `two`, `few`, `many`, `other`. |
| [`Presentation`](src/v2/presentation.ts#L12) | Interface | Optional fields: `title`, `description`, `titleProperty`, `summaryColumns`, `fields`. |
| [`PreviewChange`](src/v2/hooks.ts#L82) | Interface | Required fields: `objectType`, `objectId`, `property`, `before`, `after`. |
| [`PrincipalRef`](src/v2/define.ts#L487) | Interface | Required fields: `principal`. Optional fields: `match`. |
| [`Proof`](src/v2/brand.ts#L19) | TypeAlias | `` { readonly [proofBrand]: Tag } `` |
| [`ProseSpec`](src/v2/define.ts#L22) | TypeAlias | `` TypeSpec<V, "norn.prose"> `` |
| [`QualifiedId`](src/v2/brand.ts#L36) | TypeAlias | `` `${string}.${string}` `` |
| [`RankedSources`](src/v2/resolve.ts#L38) | Interface | Required fields: `onMissing`. |
| [`ReceiptSpec`](src/v2/define.ts#L346) | Interface | Required fields: `referenceField`, `manifestDigest`, `digestProperty`. Optional fields: `binding`, `resultBindings`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RefusalDef`](src/v2/define.ts#L190) | Interface | Required fields: `kind`, `code`, `status`, `payload`. Optional fields: `message`. |
| [`RefusalDiagnostic`](src/v2/hooks.ts#L15) | Interface | Required fields: `code`, `severity`, `message`, `span`. Optional fields: `law`, `witness`. |
| [`RefusalReason`](src/v2/hooks.ts#L7) | Interface | Required fields: `law`, `subject`, `values`. Optional fields: `pin`. |
| [`RefuseIf`](src/v2/define.ts#L199) | Interface | Required fields: `kind`, `when`, `refusal`, `payload`. |
| [`Resolution`](src/v2/resolve.ts#L21) | Interface | Required fields: `value`, `source`, `outcome`, `reason`, `disagreed`. |
| [`ResolutionPolicy`](src/v2/resolve.ts#L50) | Interface | Required fields: `when`, `prefer`. |
| [`RevealPrompt`](src/v2/hooks.ts#L75) | Interface | Required fields: `pointer`, `marking`, `purposes`. |
| [`Review`](src/v2/resolve.ts#L15) | Interface | Required fields: `kind`, `reason`. |
| [`ReviewSpec`](src/v2/define.ts#L265) | TypeAlias | — |
| [`Rounding`](src/v2/brand.ts#L38) | TypeAlias | `` "refuse" \| "toward_zero" \| "half_even" \| "half_away_from_zero" \| "floor" `` |
| [`RowWrites`](src/v2/define.ts#L377) | TypeAlias | `` { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> } `` |
| [`RuleDefinition`](src/v2/builders.ts#L176) | Interface | Required fields: `kind`, `id`, `params`, `output`, `body`. Optional fields: `slice`, `bound`. |
| [`RunProof`](src/v2/hooks.ts#L121) | TypeAlias | `` Proof<`run:${Id}`> `` |
| [`ScopeDimension`](src/v2/define.ts#L55) | TypeAlias | `` "org" \| "tenant" \| "workspace" \| "environment" \| "business_unit" `` |
| [`SemVer`](src/v2/define.ts#L9) | TypeAlias | `` `${number}.${number}.${number}` `` |
| [`SeparationOfDutiesSpec`](src/v2/define.ts#L443) | TypeAlias | — |
| [`SettingDef`](src/v2/define.ts#L410) | Interface | Required fields: `kind`, `key`, `type`, `value`, `effectiveFrom`, `effectiveTo`. |
| [`SettingValue`](src/v2/define.ts#L419) | TypeAlias | `` V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string `` |
| [`SliceEntry`](src/v2/builders.ts#L163) | TypeAlias | — |
| [`SourceOrder`](src/v2/resolve.ts#L47) | TypeAlias | `` [Left] extends [never] ? RankedSources<C> : UnrankedSources<C, Left> `` |
| [`SubmitActionCmd`](src/v2/hooks.ts#L158) | Interface | Required fields: `_tag`, `actionId`, `input`, `proof`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`T`](src/v2/builders.ts#L74) | Variable | — |
| [`Timer`](src/v2/define.ts#L331) | TypeAlias | — |
| [`TimerDeadline`](src/v2/define.ts#L326) | TypeAlias | `` { readonly kind: "nextLocalDayStart" readonly timezone?: string } & NextLocalDayStartTarget<B> `` |
| [`Tone`](src/v2/presentation.ts#L1) | TypeAlias | `` "neutral" \| "info" \| "positive" \| "warning" \| "critical" `` |
| [`Transfer`](src/v2/define.ts#L274) | Interface | Required fields: `ledger`, `from`, `to`, `amount`. |
| [`TypeSpec`](src/v2/builders.ts#L25) | TypeAlias | `` { readonly kind: string readonly spec?: unknown readonly [valueType]?: V readonly [unitCode]?: Unit } `` |
| [`UnknownPolicy`](src/v2/builders.ts#L186) | TypeAlias | `` "refuse" \| "require_approval" `` |
| [`UnrankedSources`](src/v2/resolve.ts#L43) | Interface | Required fields: `fallback`. |
| [`UseNornAction`](src/v2/hooks.ts#L151) | TypeAlias | `` <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id> `` |
| [`ViewColumn`](src/v2/view.ts#L43) | TypeAlias | — |
| [`ViewDef`](src/v2/view.ts#L62) | Interface | Required fields: `kind`, `viewId`, `from`, `where`, `groupBy`, `select`, `orderBy`, `limit`, `access`. Optional fields: `presentation`. |
| [`ViewLimit`](src/v2/view.ts#L56) | Interface | Required fields: `default`, `max`. |
| [`WriteShape`](src/v2/define.ts#L183) | TypeAlias | `` WriteFields<Bound<D>> `` |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`marking`](src/v2/define.ts#L545) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |

## `@norn/authoring/client`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionCaller`](src/client/index.ts#L306) | Interface | Required fields: `ids`, `input`, `refusals`, `consumption`, `requiredConfirmation`, `refusalCodes`, `encode`, `refused`, `projectRefusal`. Optional fields: `reviewSubject`. |
| [`ActionMeta`](src/client/index.ts#L280) | Interface | Optional fields: `reviewSubject`, `consumption`, `requiredConfirmation`. |
| [`ActionReceipt`](src/client/wire.ts#L161) | Interface | Required fields: `outcome`, `objectType`, `objectId`, `version`, `receiptHash`, `commitSeq`, `recordedAtMs`. |
| [`CalendarDate`](src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`CapabilityToken`](src/client/local-cell.ts#L13) | Interface | Required fields: `claims`, `signature`. |
| [`CapacityDecisionPanelOptions`](src/client/decision-panel.ts#L7) | TypeAlias | — |
| [`CapacityGoal`](src/client/decision.ts#L11) | TypeAlias | — |
| [`CellWasm`](src/client/local-cell.ts#L58) | Interface | Required fields: `loadSnapshot`, `preflight`, `explain`. |
| [`ClientOptions`](src/client/index.ts#L525) | TypeAlias | `` NornClientOptions `` |
| [`Comparable`](src/client/index.ts#L422) | TypeAlias | `` [V] extends [Masked<infer T>] ? T : V `` |
| [`Consumption`](src/v2/brand.ts#L40) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`CoreTypeJson`](src/client/index.ts#L26) | TypeAlias | — |
| [`Decimal`](src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecisionCertificate`](src/client/decision.ts#L88) | TypeAlias | `` typeof Certificate.Type `` |
| [`DecisionResult`](src/client/decision.ts#L89) | TypeAlias | `` { readonly ok: true; readonly certificate: DecisionCertificate } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`Decoded`](src/client/index.ts#L37) | TypeAlias | `` { readonly ok: true; readonly value: V } \| { readonly ok: false; readonly pointer: string; readonly expected: string } `` |
| [`EDGE_CHAIN_STEP_DOMAIN`](src/client/edge-commitments.ts#L4) | Variable | — |
| [`EDGE_COMMITMENT_DOMAIN`](src/client/edge-commitments.ts#L3) | Variable | — |
| [`EDGE_STORAGE_ENVELOPE_DOMAIN`](src/client/edge-commitments.ts#L5) | Variable | — |
| [`EdgeCellCommitmentClient`](src/client/edge-commitments.ts#L845) | Class | — |
| [`EdgeCellCommitmentClientOptions`](src/client/edge-commitments.ts#L190) | Interface | Optional fields: `storage`, `storageKey`, `identity`, `localCell`, `storageAuthenticator`. |
| [`EdgeCommitment`](src/client/edge-commitments.ts#L59) | Interface | Required fields: `commitmentDigest`. |
| [`EdgeCommitmentHeader`](src/client/edge-commitments.ts#L50) | Interface | Required fields: `epoch`, `commitSeq`, `chainRoot`, `stateRoot`, `policyHash`. |
| [`EdgeCommitmentIdentity`](src/client/edge-commitments.ts#L43) | Interface | Required fields: `cellId`, `scopeKey`, `recipient`. |
| [`EdgeCommitmentIndexedDbFactory`](src/client/edge-commitments.ts#L182) | Interface | Required fields: `open`. |
| [`EdgeCommitmentStorage`](src/client/edge-commitments.ts#L131) | Interface | Required fields: `load`, `save`, `remove`. |
| [`EdgeStorageAuthenticator`](src/client/edge-commitments.ts#L138) | Interface | Required fields: `sign`, `verify`. |
| [`EdgeSyncDelta`](src/client/edge-commitments.ts#L108) | Interface | Required fields: `commitSeq`, `cellDelta`. Optional fields: `stateRoot`. |
| [`EdgeSyncError`](src/client/edge-commitments.ts#L32) | Class | — |
| [`EdgeSyncErrorCode`](src/client/edge-commitments.ts#L11) | TypeAlias | — |
| [`EncryptedHistoryRecord`](src/client/forecast-history.ts#L50) | Interface | Required fields: `namespace`, `id`, `sequence`, `iv`, `ciphertext`. |
| [`EncryptedIndexedDbForecastHistory`](src/client/forecast-history.ts#L263) | Class | — |
| [`EnvelopePage`](src/client/wire.ts#L241) | Interface | Required fields: `records`, `next`, `total`, `quarantineCount`. |
| [`Explanation`](src/client/local-cell.ts#L40) | Interface | Required fields: `code`, `category`, `summary`, `fix`, `law`, `subject`, `retryable`. |
| [`FetchLike`](src/client/http.ts#L14) | TypeAlias | — |
| [`FieldSchema`](src/client/index.ts#L39) | TypeAlias | `` CoreTypeJson \| { readonly kind: "link" \| "links"; readonly target: string } `` |
| [`FilterClause`](src/client/index.ts#L424) | TypeAlias | — |
| [`ForecastHistory`](src/client/forecast-history.ts#L319) | Class | — |
| [`ForecastHistoryBackend`](src/client/forecast-history.ts#L59) | Interface | Required fields: `read`, `append`. |
| [`ForecastHistoryEvent`](src/client/forecast-history.ts#L40) | TypeAlias | — |
| [`ForecastHistoryIdentity`](src/client/forecast-history.ts#L45) | Interface | Required fields: `encryptionKey`. |
| [`ForecastHistoryReport`](src/client/forecast-history.ts#L103) | Interface | Required fields: `forecasts`, `outcomes`, `corrections`, `duplicateEvents`, `stale`, `horizons`. |
| [`ForecastHistoryScope`](src/client/forecast-history.ts#L2) | Interface | Required fields: `cellScope`, `orgId`, `environmentId`, `actor`, `purpose`, `clearanceDigest`. |
| [`ForecastStep`](src/client/forecast-history.ts#L12) | Interface | Required fields: `targetAt`, `horizon`, `p10`, `p50`, `p90`. |
| [`HorizonScore`](src/client/forecast-history.ts#L93) | Interface | Required fields: `horizon`, `count`, `missing`, `pending`, `meanAbsoluteError`, `intervalCoverage`. |
| [`HttpTransportOptions`](src/client/http.ts#L80) | Interface | Required fields: `baseUrl`, `orgId`, `environmentId`. Optional fields: `live`, `headers`, `fetch`, `newIdempotencyKey`. |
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
| [`IntentId`](src/client/index.ts#L469) | TypeAlias | `` string & { readonly [intentBrand]: true } `` |
| [`InvalidateScope`](src/client/index.ts#L461) | Interface | Optional fields: `actionId`, `objectType`, `id`. |
| [`IssuedForecast`](src/client/forecast-history.ts#L21) | Interface | Required fields: `id`, `model`, `modelVersion`, `evidenceDigest`, `issuedAt`, `steps`. |
| [`ListQuery`](src/client/index.ts#L439) | Interface | Optional fields: `filter`, `sort`, `limit`, `after`. |
| [`ListedObject`](src/client/index.ts#L447) | Interface | Required fields: `id`, `state`. |
| [`LiveSource`](src/client/http.ts#L52) | Interface | Required fields: `subscribe`. |
| [`LoadedState`](src/client/index.ts#L420) | TypeAlias | `` Exclude<ObjectState<Row>, { readonly status: "loading" }> `` |
| [`LocalActionMsg`](src/client/local-cell.ts#L5) | Interface | Required fields: `actionId`, `ids`, `input`, `idempotencyKey`. |
| [`LocalCell`](src/client/local-cell.ts#L51) | Interface | Required fields: `preflight`, `explain`, `apply`. |
| [`LocalCellDelta`](src/client/edge-commitments.ts#L98) | Interface | Required fields: `scopeKey`, `baseVersion`, `version`. Optional fields: `rows`, `consumed`, `nowMs`. |
| [`LocalPreflight`](src/client/local-cell.ts#L31) | Interface | Required fields: `canRun`, `refusal`, `maskedFields`, `revealPrompt`, `optimisticPreview`. |
| [`Markings`](src/client/index.ts#L159) | TypeAlias | `` Readonly<Record<string, ReadonlyArray<string>>> `` |
| [`MaskMode`](src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`NornClient`](src/client/index.ts#L480) | Interface | Required fields: `planCapacity`, `watchCapacity`, `checkCapacity`, `review`, `openReview`, `accept`, `watchObject`, `prepare`, `submit`, `useNornAction`, `check`, `retry`, `useNornObject`, `list`, `lookupView`, `view`, `revealViews`, `invalidate`, `subscribe`. |
| [`NornClientOptions`](src/client/index.ts#L518) | Interface | Optional fields: `newIdempotencyKey`, `local`, `nextTurn`, `now`. |
| [`NornRequestError`](src/client/http.ts#L70) | Class | — |
| [`NornTransport`](src/client/http.ts#L35) | Interface | Required fields: `preflight`, `submit`, `load`. Optional fields: `applyCapacity`, `decision`, `watchView`, `watch`, `review`, `authorize`, `query`, `queryView`, `lookupView`, `revealViews`. |
| [`ObjectDecoder`](src/client/index.ts#L211) | Interface | Required fields: `objectType`, `fields`, `markings`, `decode`. |
| [`ObjectEnvelope`](src/client/wire.ts#L192) | Interface | Required fields: `objectType`, `id`, `version`, `values`, `withheld`, `withheldProperties`, `maskedFields`. |
| [`ObjectId`](src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectIdCodec`](src/client/index.ts#L48) | Interface | Required fields: `objectType`, `parse`. |
| [`ObjectPage`](src/client/index.ts#L453) | Interface | Required fields: `items`, `next`, `total`, `quarantineCount`. |
| [`ObjectQueryWire`](src/client/http.ts#L20) | Interface | Optional fields: `limit`, `sort`, `filter`, `after`. |
| [`ObjectState`](src/client/index.ts#L407) | TypeAlias | — |
| [`OpenedReview`](src/client/review.ts#L54) | TypeAlias | `` Reviewed \| Blocked `` |
| [`OptimisticIntent`](src/client/edge-commitments.ts#L85) | Interface | Required fields: `intentId`, `actionId`, `payloadDigest`, `baseCommitSeq`, `baseEpoch`, `basePolicyHash`, `rebaseRequired`. Optional fields: `optimisticPreview`, `preflight`. |
| [`PendingDecision`](src/v2/hooks.ts#L99) | Interface | Required fields: `id`, `expiresAtMs`. |
| [`PreparedIntent`](src/client/index.ts#L472) | Interface | Required fields: `intentId`, `actionId`, `idempotencyKey`, `body`. |
| [`ProjectedRefusal`](src/client/index.ts#L286) | TypeAlias | — |
| [`ProtectedReview`](src/client/review.ts#L53) | TypeAlias | `` typeof Protected.Type & { readonly actionId: string } `` |
| [`QueryTotal`](src/client/wire.ts#L235) | Interface | Required fields: `count`, `approximate`. |
| [`RealizedOutcome`](src/client/forecast-history.ts#L31) | Interface | Required fields: `id`, `forecastId`, `targetAt`, `recordedAt`, `value`. Optional fields: `supersedes`. |
| [`Refusal`](src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RequiredConfirmation`](src/client/index.ts#L277) | TypeAlias | `` "none" \| "click" \| "typed" `` |
| [`RevealReason`](src/client/index.ts#L250) | Interface | Required fields: `purpose`, `idempotencyKey`. |
| [`RevealViewsWire`](src/client/http.ts#L28) | Interface | Required fields: `views`, `purpose`, `idempotencyKey`. |
| [`RevealedViews`](src/client/index.ts#L255) | TypeAlias | — |
| [`ReviewAnswer`](src/client/review.ts#L55) | TypeAlias | `` OpenedReview \| ProtectedReview `` |
| [`ReviewCommit`](src/client/review.ts#L149) | TypeAlias | `` { readonly ok: true; readonly receiptHash: string } \| Blocked `` |
| [`ReviewedClaim`](src/client/review.ts#L57) | TypeAlias | `` typeof Claim.Type `` |
| [`RowCount`](src/v2/brand.ts#L2) | TypeAlias | `` number & { readonly [rowCountBrand]: T } `` |
| [`Send`](src/client/index.ts#L382) | TypeAlias | `` (url: string, init?: RequestInit) => Promise<Response> `` |
| [`Settlement`](src/v2/hooks.ts#L115) | TypeAlias | — |
| [`SortKey`](src/client/index.ts#L433) | Interface | Required fields: `property`. Optional fields: `direction`. |
| [`StageOptimisticIntentRequest`](src/client/edge-commitments.ts#L74) | Interface | Required fields: `intentId`, `actionId`, `payloadDigest`. Optional fields: `actionMsg`, `token`, `nowMs`, `optimisticPreview`. |
| [`SubmitOptions`](src/v2/hooks.ts#L110) | Interface | Optional fields: `idempotencyKey`, `openResult`. |
| [`SubmitResult`](src/v2/hooks.ts#L104) | TypeAlias | — |
| [`SyncAdvanceReport`](src/client/edge-commitments.ts#L122) | Interface | Required fields: `anchor`, `retiredIntentIds`, `rebaseRequiredIntentIds`, `carryForwardIntentIds`, `pending`. |
| [`SyncAdvanceRequest`](src/client/edge-commitments.ts#L115) | Interface | Required fields: `suffix`, `serverHead`. Optional fields: `delta`. |
| [`SyncSuffixStep`](src/client/edge-commitments.ts#L64) | Interface | Required fields: `commitSeq`, `epoch`, `prevChainRoot`, `nextChainRoot`, `nextStateRoot`. Optional fields: `ackedIntentId`. |
| [`ViewKey`](src/client/index.ts#L239) | TypeAlias | `` { [K in TextColumn<Row>]: Readonly<Pick<Row, K> & Partial<Pick<Row, TextColumn<Row>>>> }[TextColumn<Row>] `` |
| [`ViewRead`](src/client/index.ts#L230) | Interface | Required fields: `viewId`, `rowCounts`, `limit`, `decode`. |
| [`ViewToReveal`](src/client/index.ts#L244) | Interface | Required fields: `read`. Optional fields: `key`. |
| [`WebStorageLike`](src/client/edge-commitments.ts#L144) | Interface | Required fields: `getItem`, `setItem`, `removeItem`. |
| [`acceptReview`](src/client/review.ts#L151) | Function | `` Promise<ReviewCommit> `` |
| [`actionCaller`](src/client/index.ts#L319) | Variable | — |
| [`appendForecastHistory`](src/client/forecast-history.ts#L164) | Function | `` ReadonlyArray<ForecastHistoryEvent> `` |
| [`capacitySchedules`](src/client/decision.ts#L32) | Function | `` ReadonlyArray<ReadonlyArray<number>> `` |
| [`clientRefusal`](src/client/wire.ts#L81) | Variable | — |
| [`compareCapabilities`](src/client/impact.ts#L192) | Function | — |
| [`compareImpact`](src/client/impact.ts#L151) | Function | `` ImpactEvidence `` |
| [`confirmedFacts`](src/client/review.ts#L63) | Function | — |
| [`createHttpTransport`](src/client/http.ts#L93) | Function | `` NornTransport `` |
| [`createIndexedDbCommitmentStorage`](src/client/edge-commitments.ts#L735) | Function | `` EdgeCommitmentStorage `` |
| [`createMemoryCommitmentStorage`](src/client/edge-commitments.ts#L708) | Function | `` EdgeCommitmentStorage `` |
| [`createNornClient`](src/client/index.ts#L583) | Function | `` NornClient `` |
| [`createWebStorageCommitmentAdapter`](src/client/edge-commitments.ts#L723) | Function | `` EdgeCommitmentStorage `` |
| [`decodeEnvelope`](src/client/wire.ts#L215) | Function | `` ObjectEnvelope \| null `` |
| [`decodeField`](src/client/index.ts#L89) | Function | `` Decoded<unknown> `` |
| [`decodePage`](src/client/wire.ts#L248) | Function | `` EnvelopePage \| null `` |
| [`decodePending`](src/client/wire.ts#L185) | Function | `` PendingDecision \| null `` |
| [`decodeReceipt`](src/client/wire.ts#L177) | Function | `` ActionReceipt \| null `` |
| [`decodeRecord`](src/client/index.ts#L147) | Function | `` Decoded<unknown> `` |
| [`decodeRefusal`](src/client/wire.ts#L126) | Function | `` Refusal `` |
| [`deriveChainRootHex`](src/client/edge-commitments.ts#L402) | Function | `` Promise<string> `` |
| [`deriveCommitmentDigestHex`](src/client/edge-commitments.ts#L425) | Function | `` Promise<string> `` |
| [`edgeCommitmentStorageKey`](src/client/edge-commitments.ts#L387) | Function | `` string `` |
| [`evaluateForecastHistory`](src/client/forecast-history.ts#L196) | Function | `` ForecastHistoryReport `` |
| [`historyFor`](src/client/review.ts#L59) | Function | `` readonly ReviewedClaim[] `` |
| [`hostedTransport`](src/client/index.ts#L386) | Function | `` NornTransport `` |
| [`isMasked`](src/v2/hooks.ts#L72) | Variable | — |
| [`maskedValue`](src/v2/hooks.ts#L62) | Variable | — |
| [`mountCapacityDecisionPanel`](src/client/decision-panel.ts#L191) | Function | `` () => void `` |
| [`objectDecoder`](src/client/index.ts#L218) | Variable | — |
| [`objectIdOf`](src/client/index.ts#L53) | Variable | — |
| [`openReview`](src/client/review.ts#L136) | Function | `` Promise<OpenedReview> `` |
| [`parseDate`](src/client/index.ts#L63) | Variable | — |
| [`parseDecimal`](src/client/index.ts#L61) | Variable | — |
| [`recordCapacity`](src/client/live-forecast.ts#L19) | Function | `` Promise<ForecastHistoryReport> `` |
| [`revealed`](src/v2/hooks.ts#L60) | Variable | — |
| [`reviewEvidence`](src/client/review.ts#L126) | Function | `` Promise<ReviewAnswer> `` |
| [`sha256Hex`](src/client/edge-commitments.ts#L394) | Function | `` Promise<string> `` |
| [`trackCapacity`](src/client/live-forecast.ts#L72) | Function | `` () => void `` |
| [`validImpactProjection`](src/client/impact.ts#L71) | Function | `` boolean `` |
| [`viewQuery`](src/client/index.ts#L267) | Variable | — |
| [`wasmLocalCell`](src/client/local-cell.ts#L66) | Function | `` LocalCell `` |

## `@norn/authoring/testing`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`SignedCell`](src/testing.ts#L27) | Interface | Required fields: `baseUrl`, `authorization`, `transport`, `restart`. |
| [`SignedCellOptions`](src/testing.ts#L11) | Interface | Required fields: `project`, `orgId`, `environmentId`. Optional fields: `source`, `executable`. |
| [`TestPrincipal`](src/testing.ts#L20) | Interface | Required fields: `subject`, `role`. Optional fields: `domainRoles`. |
| [`withSignedCell`](src/testing.ts#L151) | Function | `` Promise<A> `` |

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
