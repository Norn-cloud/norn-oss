import type { Html } from "@effect/ui/html"
import { Database, Scale, Shapes, ShieldCheck } from "lucide"

import type { MarkingCatalog } from "#domain/Markings"
import { Badge, BrandIcon, EmptyState, Icon, Panel, Stat, StatStrip, StatusChip, type IconData } from "#ui"
import { cellOwned, conceptTitle, lawHeadline, type Catalog, type Concept, type Source } from "../../../lib/catalog.ts"
import { AppRoute } from "../../routes.ts"
import { MarkingChips } from "../markings/MarkingChips.ts"

export const conceptHref = (name: string): string => AppRoute.SourceConcept.href({ params: { concept: name } })
export const recordsHref = (name: string): string => AppRoute.Records.href({ params: { type: name } })

const LINK = "underline-offset-4 hover:underline focus-visible:underline outline-none"
const ROW = "flex min-w-0 gap-3 rounded-(--radius-row) px-3 py-2.5 text-body"

const Disc = <M>(h: Html.H<M>, icon: IconData) =>
  h.span.attr("aria-hidden", "true").class("flex size-8 shrink-0 items-center justify-center rounded-(--radius-row) bg-card text-muted-foreground ring-1 ring-line").children(Icon(h, icon))

const Initials = <M>(h: Html.H<M>, name: string) =>
  BrandIcon(h, name, { size: 32, class: "rounded-xl shadow-xs" })

export const Systems = <M>(h: Html.H<M>, catalog: Catalog) => {
  const types = catalog.concepts.filter(({ definition }) => definition === "object type")
  const links = types.reduce((total, { relationships }) => total + relationships.length, 0)
  const outside = catalog.systems.filter((system) => !cellOwned(system))
  const own = catalog.systems.filter(cellOwned)
  return h.div.class("flex flex-col gap-3").children(
    StatStrip(h).children(
      Stat(h, { icon: Database, iconTone: "blue", label: "Connected systems", value: String(outside.length), sub: outside.map(({ name }) => name).join(" · ") || "none mapped yet" }),
      Stat(h, { icon: Shapes, iconTone: "violet", label: "Object types", value: String(types.length), sub: `built on ${catalog.concepts.length - types.length} shared interfaces` }),
      Stat(h, { icon: Scale, iconTone: "green", label: "Links between them", value: String(links), sub: "declared once, read the same from every system" }),
    ),
    Panel(h, {
      title: "Connected systems",
      icon: Database,
      iconTone: "blue",
      children: [
        outside.length === 0
          ? EmptyState(h, { icon: Database, title: "No mapped system", description: "No admitted mapping feeds this cell from a source system yet." })
          : h.ul.attr("aria-label", "Connected systems").class("flex flex-col gap-0.5 p-1.5").children(
              outside.map((system) =>
                h.li.key(system.id).class(ROW).children(
                  Initials(h, system.name),
                  h.div.class("min-w-0 flex-1").children(
                    h.p.class("text-foreground").children(system.name),
                    system.schema === undefined
                      ? null
                      : h.p.class("truncate text-meta text-muted-foreground").children(
                          [system.schema.instance === undefined ? "" : `instance ${system.schema.instance}`, system.schema.version === undefined ? "" : `schema ${system.schema.version}`, system.schema.observedAt === undefined ? "" : `observed ${system.schema.observedAt}`]
                            .filter((part) => part !== "")
                            .join(" · "),
                        ),
                  ),
                  h.span.attr("title", `${system.datasets.length} kinds of record · feeds ${system.feeds.length} object types`).class("shrink-0 self-center text-meta text-muted-foreground tabular-nums").children(
                    h.span.class("max-sm:hidden").children(`${system.datasets.length} kinds of record → ${system.feeds.length} object types`),
                    h.span.class("sm:hidden").children(`${system.datasets.length} → ${system.feeds.length}`),
                  ),
                ),
              ),
            ),
        own.length === 0
          ? null
          : h.p.class("border-t border-(--well-border) px-4 py-2.5 text-meta text-muted-foreground").children(
              `Kept by Norn: ${own.map((system) => `${system.datasets.length} kinds of record about its own syncs (${system.feeds.length} object types)`).join("; ")}. Not a connected system.`,
            ),
      ],
    }),
  )
}

const TABLE = "w-max min-w-full text-meta tabular-nums"
const TH = "px-3 py-2 text-start font-normal text-muted-foreground whitespace-nowrap"
const TD = "px-3 py-2 align-top"

export const TypesTable = <M>(h: Html.H<M>, label: string, concepts: readonly Concept[]) =>
  h.div.attr("role", "region").attr("aria-label", label).attr("tabindex", "0").class("overflow-x-auto").children(
    h.table.class(TABLE).children(
      h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(
        h.tr.children(
          h.th.class(TH).children("Name"),
          h.th.class(TH).children("What it is"),
          h.th.class(TH, "text-end").children("Facts"),
          h.th.class(TH, "text-end").children("Links"),
          h.th.class(TH).children("Fed by"),
        ),
      ),
      h.tbody.class("divide-y divide-(--table-border)").children(
        concepts.map((concept) =>
          h.tr.key(concept.name).attr("data-type", concept.name).class("relative hover:bg-well-hover").children(
            h.td.class(TD, "w-[30%] min-w-48 text-body").children(
              h.a.attr("href", conceptHref(concept.name)).attr("lang", concept.titleLang).attr("title", concept.name).class(LINK, "after:absolute after:inset-0").children(concept.title),
            ),
            h.td.attr("lang", concept.summaryLang).class(TD, "max-w-md whitespace-normal text-muted-foreground").children(h.span.class("line-clamp-2").children(concept.summary ?? "")),
            h.td.class(TD, "text-end text-muted-foreground").children(String(concept.fields.length)),
            h.td.class(TD, "text-end text-muted-foreground").children(String(concept.relationships.length)),
            h.td.class(TD, "text-muted-foreground").children(
              (() => {
                const fed = [...new Set(concept.feeds.map(({ system }) => system))]
                return fed.length === 0
                  ? "—"
                  : h.span.class("inline-flex flex-wrap items-center gap-2").children(
                      fed.map((system) =>
                        h.span.key(system).class("inline-flex items-center gap-1.5").children(BrandIcon(h, system, { size: 15 }), system),
                      ),
                    )
              })(),
            ),
          ),
        ),
      ),
    ),
  )

export const FactsTable = <M>(h: Html.H<M>, concept: Concept, markings?: MarkingCatalog) =>
  h.div.class("overflow-x-auto").children(
    h.table.class("w-full text-meta").children(
      h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(h.tr.children(h.th.class(TH).children("Fact"), h.th.class(TH).children("Kind of value"))),
      h.tbody.class("divide-y divide-(--table-border)").children(
        concept.fields.map((field) =>
          h.tr.key(field.id).attr("data-fact", field.id).children(
            h.td.class(TD, "text-body").children(
              h.span.attr("lang", field.labelLang ?? "en").attr("title", field.id).children(field.label ?? field.id.replaceAll("_", " ")),
              field.optional ? h.span.class("text-muted-foreground").children(" (optional)") : null,
              h.span.class("ms-2 inline-flex align-middle").children(MarkingChips(h, field.markings, markings)),
            ),
            h.td.class(TD, "whitespace-normal text-muted-foreground").children(
              field.scalar.kind === "enum"
                ? field.scalar.values.map((value) => field.valueLabels?.get(value) ?? value.replaceAll("_", " ")).join(", ")
                : field.type,
            ),
          ),
        ),
      ),
    ),
  )

export const LinksList = <M>(h: Html.H<M>, catalog: Catalog, concept: Concept) =>
  h.ul.class("flex flex-col gap-0.5 p-1.5").children(
    concept.relationships.map((relationship) =>
      h.li.key(relationship.id).class(ROW, "flex-col gap-0.5").children(
        h.p.children(
          h.span.class("text-muted-foreground").children(`${relationship.id.replaceAll("_", " ")} → `),
          `${relationship.count} `,
          catalog.byName.has(relationship.target) ? h.a.attr("href", conceptHref(relationship.target)).class(LINK).children(conceptTitle(relationship.target)) : h.span.children(conceptTitle(relationship.target)),
        ),
        relationship.description === undefined ? null : h.p.class("text-meta text-muted-foreground").children(relationship.description),
      ),
    ),
  )

const FORM: Readonly<Record<string, string>> = { always: "must always hold", never: "must never hold", eventually: "must eventually hold", until: "must hold until" }

export const TypeRules = <M>(h: Html.H<M>, concept: Concept, title = "Rules") => {
  const invariants = concept.rules.filter((rule) => !concept.laws.some(({ rationale }) => rationale === rule))
  return Panel(h, {
    title,
    icon: ShieldCheck,
    action: [h.a.attr("href", AppRoute.Rules.href()).class("underline-offset-4 hover:text-foreground hover:underline").children("All rules")],
    children: [
      concept.laws.length === 0 && invariants.length === 0
        ? h.p.attr("data-empty", "").class("px-4 py-3 text-body text-muted-foreground").children("No rules on this type.")
        : h.ul.class("flex flex-col gap-0.5 p-1.5").children(
            concept.laws.map((law) => {
              const headline = lawHeadline(law)
              return h.li.key(law.id).attr("data-law", law.id).class(ROW).children(
                Disc(h, ShieldCheck),
                h.div.class("min-w-0 flex-1 space-y-1.5").children(
                  h.p.class("text-pretty").children(headline),
                  headline === law.rationale ? null : h.p.class("text-meta text-pretty text-muted-foreground").children(law.rationale),
                  h.div.class("flex flex-wrap items-center gap-1.5").children(
                    StatusChip(h, law.severity === "error" ? "danger" : "warning").children(law.severity === "error" ? "Error severity" : "Warning severity"),
                    Badge(h).children(FORM[law.modality] ?? law.modality),
                    law.inheritedFrom === undefined ? null : Badge(h).children(`from ${conceptTitle(law.inheritedFrom)}`),
                  ),
                ),
              )
            }),
            invariants.map((rule) => h.li.key(rule).class(ROW).children(Disc(h, ShieldCheck), h.p.class("min-w-0 flex-1 self-center text-pretty").children(rule))),
          ),
    ],
  })
}

const GAP: Readonly<Record<string, string>> = { not_in_source: "not in this system", defaulted: "defaulted", deferred: "not mapped yet", derived_elsewhere: "derived elsewhere" }

const PlainSource = <M>(h: Html.H<M>, source: Source | undefined) => {
  switch (source?.kind) {
    case undefined:
      return h.span.class("text-muted-foreground").children("not sent")
    case "field":
      return h.span.children(h.code.class("text-meta").children(source.field))
    case "fixed":
      return h.span.children("always ", h.code.class("text-meta").children(source.value))
    case "empty":
      return h.span.class("text-muted-foreground").children("left empty")
    case "computed":
      return h.span.children(h.code.class("text-meta").children(source.expression))
    case "nested":
      return h.span.children(h.code.class("text-meta").children(`${source.collection} where ${source.where}`))
    case "transition":
      return h.span.children(h.span.class("text-muted-foreground").children("from transition "), h.code.class("text-meta").children(source.expression))
    case "gap":
      return h.span.children(Badge(h).attr("title", source.note ?? "").children(GAP[source.reason] ?? source.reason))
  }
}

const SourceCell = <M>(h: Html.H<M>, source: Source | undefined) =>
  source?.kind === "nested"
    ? h.span.attr("title", `${source.collection} rows where ${source.where}`).children(PlainSource(h, source.value), " ", h.span.class("text-muted-foreground").children(`in each ${source.dataset} row`))
    : PlainSource(h, source)

export const SourceMatrix = <M>(h: Html.H<M>, concept: Concept) => {
  const gaps = new Map<string, { readonly system: string; readonly reason: string; readonly note: string; readonly facts: string[] }>()
  for (const { system, facts } of concept.feeds) {
    for (const [fact, sources] of facts) {
      const source = sources[0]
      if (source?.kind !== "gap" || source.note === undefined) continue
      const key = `${system}\u0000${source.reason}\u0000${source.note}`
      const gap = gaps.get(key) ?? { system, reason: GAP[source.reason] ?? source.reason, note: source.note, facts: [] }
      gap.facts.push(fact.replaceAll("_", " "))
      gaps.set(key, gap)
    }
  }
  const rows = [
    ...concept.fields.map(({ id }) => ({ id, label: id.replaceAll("_", " ") })),
    ...concept.relationships.map(({ id, target }) => ({ id, label: `${id.replaceAll("_", " ")} → ${conceptTitle(target)}` })),
  ]
  const ignored = concept.feeds.flatMap(({ system, dataset, ignored: left }) => left.map((item) => ({ ...item, system, dataset })))
  return h.div.class("p-1.5").children(
    h.div.attr("role", "region").attr("aria-label", "Where its records come from, by system").attr("tabindex", "0").class("overflow-x-auto").children(
      h.table.class(TABLE).children(
        h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(
          h.tr.children(
            h.th.class(TH).children("Fact"),
            concept.feeds.map(({ system, dataset }) => h.th.key(`${system}/${dataset}`).class(TH).children(h.div.class("text-foreground").children(system), h.div.children(dataset))),
          ),
        ),
        h.tbody.class("divide-y divide-(--table-border)").children(
          rows.map(({ id, label }) =>
            h.tr.key(id).children(
              h.td.class(TD).children(label),
              concept.feeds.map(({ system, dataset, facts }) =>
                h.td.key(`${system}/${dataset}`).class(TD).children((facts.get(id) ?? [undefined]).map((source, index) => h.div.key(String(index)).children(SourceCell(h, source)))),
              ),
            ),
          ),
        ),
      ),
    ),
    gaps.size === 0
      ? null
      : h.ul.attr("aria-label", "Gaps in the mapping").class("grid gap-1 border-t border-line px-2.5 pt-2.5 pb-1.5 text-meta text-muted-foreground").children(
          [...gaps].map(([key, gap]) => h.li.key(key).class("text-pretty").children(h.span.class("text-foreground").children(`${gap.system}, ${gap.facts.join(" and ")}: ${gap.reason}.`), ` ${gap.note}`)),
        ),
    ignored.length === 0
      ? null
      : h.section.attr("data-left-out", "").class("grid gap-1 border-t border-line px-2.5 pt-2.5 pb-1.5").children(
          h.h3.class("text-meta text-muted-foreground").children("Left out of the mapping, on purpose"),
          h.ul.class("grid gap-1 text-meta text-muted-foreground").children(
            ignored.map(({ system, dataset, field, reason }) =>
              h.li.key(`${system}/${dataset}/${field}`).class("text-pretty").children(h.span.class("text-foreground").children(`${system} ${dataset}, `, h.code.class("font-mono").children(field), ":"), ` ${reason}`),
            ),
          ),
        ),
  )
}
