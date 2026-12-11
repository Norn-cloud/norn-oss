/**
 * `Norn.lexicon`: layered (`base | industry | tenant`) localized label catalogs (`LEXICON-1`).
 *
 * Keeps human labels, descriptions, taxonomy aliases, 6-form CLDR plurals, inline UI strings,
 * glossary locks, and review states outside every semantic identity digest. The native v2 compiler
 * (`crates/norn-authoring/src/compiler/v2/dx_lexicon.rs`) lowers `Norn.lexicon(...)` directly to
 * canonical `labels` (`labelsVersion: "0.1"`) IR envelopes checked by `norn-checker`.
 */
import { mint } from "./brand.ts"
import type { DomainDef, SemVer } from "./define.ts"

/** BCP 47 language tag -> localized text (`{ en: "Invoice", "ar-EG": "فاتورة" }`). */
export type LocaleText = Readonly<Record<string, string>>

/** Layer precedence of a lexicon catalog (`base < industry < tenant`). */
export type LexiconLayer = "base" | "industry" | "tenant"

/** Review state of a localized entry. */
export type LabelReviewStatus = "needs_review" | "reviewed"

/** Canonical language-neutral definition target (`norn_ir::LabelTarget`). */
export type LabelTarget =
  | { readonly kind: "objectType"; readonly objectType: string }
  | { readonly kind: "property"; readonly objectType: string; readonly property: string }
  | { readonly kind: "enumValue"; readonly objectType: string; readonly property: string; readonly value: string }
  | { readonly kind: "action"; readonly actionId: string }
  | { readonly kind: "rule"; readonly ruleId: string }
  | { readonly kind: "law"; readonly lawId: string }
  | { readonly kind: "page"; readonly widgetId: string; readonly pageId: string }
  | { readonly kind: "uiString"; readonly namespace: string; readonly contentHash: string }

/** 6-form CLDR cardinal plural forms per locale (`norn_ir::PluralForms`). */
export interface PluralForms {
  readonly zero?: string
  readonly one?: string
  readonly two?: string
  readonly few?: string
  readonly many?: string
  readonly other?: string
}

/** How a locked glossary term is rendered across locales (`norn_ir::GlossaryMode`). */
export type GlossaryMode =
  | { readonly kind: "do_not_translate" | "DoNotTranslate" }
  | { readonly kind: "fixed" | "Fixed"; readonly byLocale: LocaleText }

/** Locked glossary term enforced across translations (`norn_ir::GlossaryLock`). */
export interface GlossaryLock {
  readonly term: string
  readonly mode: GlossaryMode
  readonly caseSensitive?: boolean
}

/** One localized entry targeting a canonical definition or UI string. */
export interface LexiconEntry {
  readonly target: LabelTarget
  readonly label: LocaleText
  readonly description?: LocaleText
  readonly review?: Readonly<Record<string, LabelReviewStatus>>
  readonly reviewStatus?: LabelReviewStatus
  readonly aliases?: Readonly<Record<string, ReadonlyArray<string>>>
  readonly plural?: Readonly<Record<string, PluralForms>>
}

/** Shorthand inline UI string entry lowered to `LabelTarget::UiString`. */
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

/** Spec accepted by `Norn.lexicon(spec)` or `Norn.lexicon(domain, spec)`. */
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

/** `Norn.lexicon`: inert data value lowered by the native v2 compiler to a `labels` artifact. */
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

/** `Norn.lexicon(spec)` (standalone overlay) or `Norn.lexicon(domain, spec)` (domain-bound). */
export function lexicon<const Id extends string>(spec: LexiconSpec<Id>): LexiconDef<Id>
export function lexicon<const NS extends string, const Id extends string>(
  domain: DomainDef<NS>,
  spec: LexiconSpec<Id>,
): LexiconDef<`${NS}.${Id}`>
export function lexicon(first: unknown, second?: unknown): LexiconDef {
  if (second === undefined) {
    const spec = mint<LexiconSpec>(first)
    return {
      kind: "lexicon",
      id: spec.id,
      title: spec.title ?? spec.id,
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
  const spec = mint<LexiconSpec>(second)
  const qualified = spec.id.includes(".") ? spec.id : `${domain.namespace}.${spec.id}`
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
}
