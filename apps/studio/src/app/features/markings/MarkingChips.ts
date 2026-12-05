import type { Html } from "@effect/ui/html"
import { Fingerprint, LockKeyhole, ShieldAlert } from "lucide"

import { markingLabel, projectionWords, type MarkingCatalog } from "#domain/Markings"
import { Badge, Icon, type Tone } from "#ui"

const toneOf = (severity: string | undefined): Tone => (severity === "critical" ? "danger" : severity === "high" ? "warning" : "neutral")

export const MarkingChip = <M>(h: Html.H<M>, marking: string, catalog: MarkingCatalog | undefined) => {
  const decl = catalog?.declared.get(marking)
  return Badge(h, toneOf(decl?.severity))
    .key(marking)
    .attr("data-marking", marking)
    .attr("title", `Marked ${marking}. ${projectionWords(decl)}; revealing it leaves a receipt.`)
    .children(Icon(h, decl?.mask === "refuse" ? LockKeyhole : decl?.mask === "pseudonym" ? Fingerprint : ShieldAlert, { class: "size-3" }), markingLabel(catalog, marking))
}

export const MarkingChips = <M>(h: Html.H<M>, markings: readonly string[] | undefined, catalog: MarkingCatalog | undefined) =>
  markings === undefined || markings.length === 0
    ? null
    : h.span.class("inline-flex flex-wrap items-center gap-1").children(markings.map((marking) => MarkingChip(h, marking, catalog)))
