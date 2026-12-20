import { Result } from "effect"
import { ValidationError } from "../validation.ts"
import { mint, type QualifiedId as DottedId } from "./brand.ts"
import type { DomainDef, SemVer } from "./define.ts"

export type LocaleText = Readonly<Record<string, string>>

export type LexiconLayer = "base" | "industry" | "tenant"

export type LabelReviewStatus = "needs_review" | "reviewed"

export type LabelTarget =
  | { readonly kind: "objectType"; readonly objectType: string }
  | { readonly kind: "property"; readonly objectType: string; readonly property: string }
  | { readonly kind: "enumValue"; readonly objectType: string; readonly property: string; readonly value: string }
  | { readonly kind: "action"; readonly actionId: string }
  | { readonly kind: "rule"; readonly ruleId: string }
  | { readonly kind: "refusal"; readonly code: DottedId }
  | { readonly kind: "law"; readonly lawId: string }
  | { readonly kind: "page"; readonly widgetId: string; readonly pageId: string }
  | { readonly kind: "uiString"; readonly namespace: string; readonly contentHash: string }

/** Optional fields: `zero`, `one`, `two`, `few`, `many`, `other`. */
export interface PluralForms {
  readonly zero?: string
  readonly one?: string
  readonly two?: string
  readonly few?: string
  readonly many?: string
  readonly other?: string
}

export type GlossaryMode =
  | { readonly kind: "do_not_translate" | "DoNotTranslate" }
  | { readonly kind: "fixed" | "Fixed"; readonly byLocale: LocaleText }

/** Required fields: `term`, `mode`. Optional fields: `caseSensitive`. */
export interface GlossaryLock {
  readonly term: string
  readonly mode: GlossaryMode
  readonly caseSensitive?: boolean
}

/** Required fields: `target`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. */
export interface LexiconEntry {
  readonly target: LabelTarget
  readonly label: LocaleText
  readonly description?: LocaleText
  readonly review?: Readonly<Record<string, LabelReviewStatus>>
  readonly reviewStatus?: LabelReviewStatus
  readonly aliases?: Readonly<Record<string, ReadonlyArray<string>>>
  readonly plural?: Readonly<Record<string, PluralForms>>
}

/** Required fields: `namespace`, `contentHash`, `label`. Optional fields: `description`, `review`, `reviewStatus`, `aliases`, `plural`. */
export interface LexiconUiString {
  readonly namespace: string
  readonly contentHash: string
  readonly label: LocaleText
  readonly description?: LocaleText
  readonly review?: Readonly<Record<string, LabelReviewStatus>>
  readonly reviewStatus?: LabelReviewStatus
  readonly aliases?: Readonly<Record<string, ReadonlyArray<string>>>
  readonly plural?: Readonly<Record<string, PluralForms>>
}

/** Required fields: `id`. Optional fields: `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. */
export interface LexiconSpec<Id extends string = string> {
  readonly id: Id
  readonly title?: string
  readonly version?: SemVer
  readonly layer?: LexiconLayer
  readonly requiredLocales?: ReadonlyArray<string>
  readonly reviewStatus?: LabelReviewStatus
  readonly needsReview?: ReadonlyArray<string>
  readonly entries?: ReadonlyArray<LexiconEntry>
  readonly uiStrings?: ReadonlyArray<LexiconUiString>
  readonly glossary?: ReadonlyArray<GlossaryLock>
}

/** Required fields: `kind`, `id`, `title`, `version`, `layer`, `requiredLocales`, `reviewStatus`, `needsReview`, `entries`, `uiStrings`, `glossary`. */
export interface LexiconDef<Id extends string = string> {
  readonly kind: "lexicon"
  readonly id: Id
  readonly title: string
  readonly version: SemVer
  readonly layer: LexiconLayer
  readonly requiredLocales: ReadonlyArray<string>
  readonly reviewStatus: LabelReviewStatus
  readonly needsReview: ReadonlyArray<string>
  readonly entries: ReadonlyArray<LexiconEntry>
  readonly uiStrings: ReadonlyArray<LexiconUiString>
  readonly glossary: ReadonlyArray<GlossaryLock>
}

type CatalogId<Id extends string> = Id extends `${infer Name}.labels` ? Name : Id
type QualifiedId<NS extends string, Id extends string> =
  Id extends `${NS}.${string}` ? Id : Id extends `${string}.${string}` ? never : `${NS}.${Id}`

function catalogId(id: string): string {
  return id.endsWith(".labels") ? id.slice(0, -7) : id
}

export function lexicon<const Id extends string>(spec: LexiconSpec<Id>): LexiconDef<CatalogId<Id>>
export function lexicon<const NS extends string, const Id extends string>(
  domain: DomainDef<NS>,
  spec: LexiconSpec<Id>,
): LexiconDef<QualifiedId<NS, CatalogId<Id>>>
export function lexicon(first: unknown, second?: unknown): LexiconDef {
  return Result.getOrThrowWith(Result.gen(function* () {
    const input = mint<LexiconSpec>(second === undefined ? first : second)
    for (const {target} of input.entries ?? []) {
      if (target.kind === "refusal" && (typeof target.code !== "string" ||
          !/^[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+$/.test(target.code))) {
        return yield* Result.fail(new ValidationError("A refusal label requires a qualified code such as domain.reason"))
      }
    }
    if (second === undefined) {
      const spec = input
      const id = catalogId(spec.id)
      return {
        kind: "lexicon",
        id,
        title: spec.title ?? id,
        version: spec.version ?? "0.1.0",
        layer: spec.layer ?? "base",
        requiredLocales: spec.requiredLocales ?? [],
        reviewStatus: spec.reviewStatus ?? "reviewed",
        needsReview: spec.needsReview ?? [],
        entries: spec.entries ?? [],
        uiStrings: spec.uiStrings ?? [],
        glossary: spec.glossary ?? [],
      }
    }
    const domain = mint<DomainDef>(first)
    const spec = input
    const id = catalogId(spec.id)
    if (id.includes(".") && !id.startsWith(`${domain.namespace}.`)) {
      return yield* Result.fail(new ValidationError("Lexicon ID must belong to its domain namespace"))
    }
    const qualified = id.includes(".") ? id : `${domain.namespace}.${id}`
    return {
      kind: "lexicon",
      id: qualified,
      title: spec.title ?? qualified,
      version: spec.version ?? domain.version,
      layer: spec.layer ?? "base",
      requiredLocales: spec.requiredLocales ?? [],
      reviewStatus: spec.reviewStatus ?? "reviewed",
      needsReview: spec.needsReview ?? [],
      entries: spec.entries ?? [],
      uiStrings: spec.uiStrings ?? [],
      glossary: spec.glossary ?? [],
    }
  }), error => error)
}
