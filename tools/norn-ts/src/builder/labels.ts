import { Data, Effect } from "effect"
import type { Json } from "../canonical.ts"
import { type EnvelopeOptions, envelope } from "./envelope.ts"

/** BCP 47 language tag → text (`{ en: "Invoice", ar: "فاتورة" }`). */
export type LocaleText = Readonly<Record<string, string>>

/** The canonical, language-neutral definition a label describes. */
export type LabelTarget =
  | { readonly kind: "objectType"; readonly objectType: string }
  | { readonly kind: "property"; readonly objectType: string; readonly property: string }
  | { readonly kind: "enumValue"; readonly objectType: string; readonly property: string; readonly value: string }
  | { readonly kind: "action"; readonly actionId: string }
  | { readonly kind: "rule"; readonly ruleId: string }
  | { readonly kind: "law"; readonly lawId: string }
  | { readonly kind: "page"; readonly widgetId: string; readonly pageId: string }
  | { readonly kind: "uiString"; readonly namespace: string; readonly contentHash: string }

/** CLDR cardinal plural forms per locale (`LEXICON-1`, #29). */
export interface PluralForms {
  readonly zero?: string
  readonly one?: string
  readonly two?: string
  readonly few?: string
  readonly many?: string
  readonly other?: string
}

/** How a glossary term is locked across locales (`LEXICON-1`, #29). */
export type GlossaryMode =
  | { readonly kind: "do_not_translate" }
  | { readonly kind: "fixed"; readonly byLocale: LocaleText }

/** Locked glossary entry (`LEXICON-1`, #29). */
export interface GlossaryLock {
  readonly term: string
  readonly mode: GlossaryMode
  readonly caseSensitive?: boolean
}

export interface LabelEntry {
  readonly target: LabelTarget
  readonly label: LocaleText
  readonly description?: LocaleText
  readonly review?: Readonly<Record<string, "needs_review" | "reviewed">>
  readonly aliases?: Readonly<Record<string, ReadonlyArray<string>>>
  readonly plural?: Readonly<Record<string, PluralForms>>
}

/** Labels any definition may carry. */
export interface Localized {
  /** Short name per locale. */
  readonly label?: LocaleText
  /** Longer description per locale; the plain `description` stays the canonical text. */
  readonly localizedDescription?: LocaleText
  /** Locales whose labels were proposed (for example machine-translated) and still need review. */
  readonly needsReview?: ReadonlyArray<string>
  /** Alternative names per locale (`LEXICON-1`). */
  readonly aliases?: Readonly<Record<string, ReadonlyArray<string>>>
  /** CLDR cardinal plural forms per locale (`LEXICON-1`). */
  readonly plural?: Readonly<Record<string, PluralForms>>
}

/** Labels an object type or interface may carry for its members. */
export interface MemberLabels {
  /** Property id → its label per locale. */
  readonly propertyLabels?: Readonly<Record<string, LocaleText>>
  /** Enum property id → stored value → its label per locale. */
  readonly valueLabels?: Readonly<Record<string, Readonly<Record<string, LocaleText>>>>
}

/** Text as the checker admits it: Unicode NFC, so canonically equivalent spellings are one text. */
const nfc = (text: LocaleText): LocaleText => Object.fromEntries(Object.entries(text).map(([tag, value]) => [tag, value.normalize("NFC")]))

const nfcAliases = (aliases: Readonly<Record<string, ReadonlyArray<string>>>) =>
  Object.fromEntries(Object.entries(aliases).map(([tag, vals]) => [tag, vals.map((v) => v.normalize("NFC"))]))

const nfcPlural = (plural: Readonly<Record<string, PluralForms>>) =>
  Object.fromEntries(
    Object.entries(plural).map(([tag, forms]) => [
      tag,
      Object.fromEntries(
        Object.entries(forms)
          .filter(([, value]) => value !== undefined)
          .map(([k, value]) => [k, (value as string).normalize("NFC")]),
      ),
    ]),
  )

const nfcGlossary = (locks: ReadonlyArray<GlossaryLock>) =>
  locks.map((lock) => ({
    term: lock.term.normalize("NFC"),
    mode:
      lock.mode.kind === "fixed"
        ? { kind: "fixed" as const, byLocale: nfc(lock.mode.byLocale) }
        : { kind: "do_not_translate" as const },
    ...(lock.caseSensitive ? { caseSensitive: true } : {}),
  }))

const entry = (
  target: LabelTarget,
  label: LocaleText,
  description: LocaleText | undefined,
  needsReview: ReadonlyArray<string>,
  aliases?: Readonly<Record<string, ReadonlyArray<string>>>,
  plural?: Readonly<Record<string, PluralForms>>,
): LabelEntry => {
  const review = Object.fromEntries(
    needsReview
      .filter((tag) => Object.keys(label).some((key) => key.toLowerCase() === tag.toLowerCase()))
      .map((tag) => [tag, "needs_review" as const]),
  )
  return {
    target,
    label: nfc(label),
    ...(description === undefined ? {} : { description: nfc(description) }),
    ...(Object.keys(review).length === 0 ? {} : { review }),
    ...(aliases !== undefined && Object.keys(aliases).length > 0 ? { aliases: nfcAliases(aliases) } : {}),
    ...(plural !== undefined && Object.keys(plural).length > 0 ? { plural: nfcPlural(plural) } : {}),
  }
}

export class UnlabelledDescription extends Data.TaggedError("UnlabelledDescription")<{ readonly message: string }> {}

export function labelEntries(own: LabelTarget, def: Localized & MemberLabels): ReadonlyArray<LabelEntry> {
  return Effect.runSync(checkLabelEntries(own, def))
}

export const checkLabelEntries = (own: LabelTarget, def: Localized & MemberLabels): Effect.Effect<ReadonlyArray<LabelEntry>, UnlabelledDescription> => Effect.suspend(() => {
  const needsReview = def.needsReview ?? []
  const entries: LabelEntry[] = []
  if (def.label === undefined && def.localizedDescription !== undefined) return Effect.fail(new UnlabelledDescription({ message: "a localizedDescription needs a label in the same locales" }))
  if (def.label !== undefined) entries.push(entry(own, def.label, def.localizedDescription, needsReview, def.aliases, def.plural))
  if (own.kind === "objectType") {
    for (const [property, label] of Object.entries(def.propertyLabels ?? {})) {
      entries.push(entry({ kind: "property", objectType: own.objectType, property }, label, undefined, needsReview))
    }
    for (const [property, values] of Object.entries(def.valueLabels ?? {})) {
      for (const [value, label] of Object.entries(values)) {
        entries.push(entry({ kind: "enumValue", objectType: own.objectType, property, value }, label, undefined, needsReview))
      }
    }
  }
  return Effect.succeed(entries)
})

/** The owner's envelope identity the labels artifact is named after. */
export interface LabelOwner {
  readonly artifactId: string
  readonly namespace: string
  readonly name: string
  readonly version: string
}

/** Lower a definition's labels to `<owner>.labels`, or nothing when it declares none. */
export function lowerLabels(owner: LabelOwner, entries: ReadonlyArray<LabelEntry>, options: EnvelopeOptions): Json | undefined {
  if (entries.length === 0) return undefined
  return envelope(
    { kind: "labels", artifactId: `${owner.artifactId}.labels`, namespace: owner.namespace, name: `${owner.name} labels`, version: owner.version },
    { labelsVersion: "0.1", entries: entries as unknown as Json },
    options,
  )
}

/** One type's labels in a standalone catalog: its own, and its properties' and enum values'. */
export interface TypeLabels extends Localized {
  /** Property id → label. */
  readonly properties?: Readonly<Record<string, LocaleText>>
  /** Enum property id → stored value → label. */
  readonly values?: Readonly<Record<string, Readonly<Record<string, LocaleText>>>>
}

export interface LabelsDef {
  readonly _tag: "Labels"
  /** The artifact id (`locale.ar_eg.labels`). */
  readonly id: string
  readonly title: string
  readonly version: string
  /** Locales this layer serves; definitions with no label in one are listed (`labels.lint.missing_label`). */
  readonly requiredLocales?: ReadonlyArray<string>
  /** Locales whose labels were proposed and still need review, for every entry below. */
  readonly needsReview?: ReadonlyArray<string>
  /** Object type or interface name → labels. */
  readonly types?: Readonly<Record<string, TypeLabels>>
  /** Action id → labels. */
  readonly actions?: Readonly<Record<string, Localized>>
  readonly laws?: Readonly<Record<string, Localized>>
  readonly rules?: Readonly<Record<string, Localized>>
  /** Inline UI strings (`LEXICON-1`, #29). */
  readonly uiStrings?: ReadonlyArray<{ readonly namespace: string; readonly contentHash: string } & Localized>
  /** Locked glossary terms (`LEXICON-1`, #29). */
  readonly glossary?: ReadonlyArray<GlossaryLock>
}

export function catalog(meta: Omit<LabelsDef, "_tag">): LabelsDef {
  return { _tag: "Labels", ...meta }
}

/** Typed alias for `Norn.lexicon(...)` (`LEXICON-1`, #29). */
export const lexicon = catalog

/** Lower a standalone catalog to its `labels` artifact. */
export function lowerCatalog(def: LabelsDef, options: EnvelopeOptions): { readonly ok: true; readonly artifact: Json } {
  const review = def.needsReview ?? []
  const entries = [
    ...Object.entries(def.types ?? {}).flatMap(([objectType, labels]) => labelEntries(
      { kind: "objectType", objectType },
      {
        ...labels,
        ...(labels.properties === undefined ? {} : { propertyLabels: labels.properties }),
        ...(labels.values === undefined ? {} : { valueLabels: labels.values }),
        needsReview: labels.needsReview ?? review,
      },
    )),
    ...Object.entries(def.actions ?? {}).flatMap(([actionId, labels]) => labelEntries(
      { kind: "action", actionId },
      { ...labels, needsReview: labels.needsReview ?? review },
    )),
    ...Object.entries(def.laws ?? {}).flatMap(([lawId, labels]) => labelEntries(
      { kind: "law", lawId }, { ...labels, needsReview: labels.needsReview ?? review },
    )),
    ...Object.entries(def.rules ?? {}).flatMap(([ruleId, labels]) => labelEntries(
      { kind: "rule", ruleId }, { ...labels, needsReview: labels.needsReview ?? review },
    )),
    ...(def.uiStrings ?? []).flatMap(({ namespace, contentHash, ...labels }) =>
      labelEntries({ kind: "uiString", namespace, contentHash }, { ...labels, needsReview: labels.needsReview ?? review }),
    ),
  ]
  return {
    ok: true,
    artifact: envelope(
      { kind: "labels", artifactId: def.id, namespace: def.id.split(".")[0]!, name: def.title, version: def.version },
      {
        labelsVersion: "0.1",
        entries: entries as unknown as Json,
        ...(def.requiredLocales?.length ? { requiredLocales: [...def.requiredLocales] } : {}),
        ...(def.glossary?.length ? { glossary: nfcGlossary(def.glossary) as unknown as Json } : {}),
      },
      options,
    ),
  }
}
