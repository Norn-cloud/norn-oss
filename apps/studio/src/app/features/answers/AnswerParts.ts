import type { Html } from "@effect/ui/html"
import { CircleAlert, CircleCheck } from "lucide"

import { FRESHNESS, contribution, fraction, notRunWords, plainRefusal, type Bucket, type Contribution, type Evaluation, type Freshness, type Refusal } from "#domain/Answer"
import { plural } from "#domain/Format"
import type { Issue } from "#domain/Question"
import { Icon, LiveDot, StatusChip } from "#ui"
import { systemName } from "../../../lib/catalog.ts"

export const RefusedNote = <M>(h: Html.H<M>, refusal: Refusal) => {
  const { plain, reason } = plainRefusal(refusal)
  return h.div.attr("role", "status").attr("data-refusal", refusal.code).class("grid gap-1.5 rounded-(--radius-well) border border-tone-amber/30 bg-tone-amber/8 p-3 text-body").children(
    h.p.class("flex items-start gap-2").children(Icon(h, CircleAlert, { class: "mt-0.5 size-4 shrink-0 text-warning" }), h.span.children("Can't answer this: ", plain)),
    reason === undefined ? null : h.p.attr("dir", "auto").class("text-meta text-muted-foreground [overflow-wrap:anywhere]").children(reason),
    h.details.class("text-meta text-muted-foreground").children(
      h.summary.class("cursor-pointer select-none").children("Technical"),
      h.div.attr("dir", "ltr").class("mt-1 grid gap-0.5 font-mono [overflow-wrap:anywhere]").children(h.span.children(refusal.code), h.span.children(refusal.message)),
    ),
  )
}

export const IssueList = <M>(h: Html.H<M>, options: { readonly title: string; readonly issues: readonly Issue[]; readonly fieldLabel?: (field: string) => string }) =>
  options.issues.length === 0
    ? null
    : h.div.attr("role", "alert").class("grid gap-2 rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body").children(
        h.p.class("flex items-center gap-2 text-destructive-text").children(Icon(h, CircleAlert, { class: "size-4" }), options.title),
        h.ul.class("grid gap-1 ps-6").children(
          options.issues.map((issue, index) =>
            h.li.key(`${issue.code}:${index}`).class("list-disc").children(
              issue.field === null || options.fieldLabel === undefined ? null : h.span.class("text-muted-foreground").children(`${options.fieldLabel(issue.field)}: `),
              issue.message,
            ),
          ),
        ),
        h.details.class("text-meta text-muted-foreground").children(
          h.summary.class("cursor-pointer select-none").children("Details"),
          h.div.class("mt-1 grid gap-0.5 font-mono break-all").children(options.issues.map((issue, index) => h.span.key(`${issue.code}:${index}`).children(issue.code))),
        ),
      )

export const NoAnswer = <M>(h: Html.H<M>, evaluation: Evaluation) => {
  switch (evaluation._tag) {
    case "Answered":
      return null
    case "Refused":
      return RefusedNote(h, evaluation.refusal)
    case "NotAQuestion":
      return IssueList(h, { title: "The cell refused this question", issues: evaluation.findings.map(({ code, message }) => ({ code, message, field: null })) })
    default:
      return h.p.attr("role", "status").class("px-2 py-6 text-center text-meta text-muted-foreground").children(notRunWords(evaluation))
  }
}

export const OriginChips = <M>(h: Html.H<M>, options: { readonly origin: "live" | "recorded"; readonly freshness: Freshness }) => {
  const freshness = FRESHNESS[options.freshness]
  return h.div.class("flex flex-wrap items-center gap-1.5").children(
    options.origin === "live"
      ? h.span.attr("title", "Read now from the cell as your account.").class("inline-flex h-6 items-center gap-1.5 rounded-(--radius-chip) bg-tone-green/12 px-2 text-meta text-success ring-1 ring-tone-green/25 ring-inset").children(LiveDot(h), "Live")
      : StatusChip(h, "neutral").attr("title", "A document the engine produced, replayed exactly. Not a live connection.").children("Recorded snapshot"),
    StatusChip(h, freshness.current ? "success" : "warning").attr("title", freshness.meaning).children(freshness.label),
  )
}

export const Exact = <M>(h: Html.H<M>, bucket: Pick<Bucket, "value" | "totals">) =>
  bucket.totals.length > 1
    ? h.span.class("tabular-nums").children(h.span.class("text-muted-foreground").children(`${fraction(bucket.totals)} = `), h.span.children(bucket.value))
    : h.span.class("tabular-nums").children(bucket.value)

const recordHref = (objectType: string, key: string): string => `/sources/${encodeURIComponent(objectType)}/${key}#lineage`

const amountsOf = <M>(h: Html.H<M>, amounts: Contribution["amounts"]) =>
  amounts === null ? h.span.attr("title", "The server withheld this record's contribution from your role.").class("text-muted-foreground").children("Withheld") : fraction(amounts)

export const ContributionList = <M>(h: Html.H<M>, options: { readonly contributions: readonly Contribution[]; readonly bucket: Bucket }) =>
  h.div.class("text-meta tabular-nums").children(
    h.ul.class("divide-y divide-line").children(
      options.contributions.map((item) =>
        h.li.key(`${item.fact.key}@${item.fact.version}`).class("flex h-9.5 items-center justify-between gap-3 px-2").children(
          h.a.attr("href", recordHref(item.fact.objectType, item.fact.key)).attr("title", "Open this record and where it came from").class("min-w-0 truncate font-mono underline-offset-4 hover:underline").children(item.fact.key),
          h.span.class("shrink-0").children(amountsOf(h, item.amounts)),
        ),
      ),
    ),
    h.div.class("flex items-baseline justify-between gap-3 border-t border-line px-2 pt-2.5 pb-1").children(
      h.span.class("text-muted-foreground").children(`${plural(options.contributions.length, "record")}, added up exactly`),
      h.span.class("text-body").children(Exact(h, options.bucket)),
    ),
  )

const TH = "px-3 py-2 text-start text-meta font-normal text-muted-foreground"
const TD = "px-3 py-2 align-top"

export const ContributionTable = <M>(h: Html.H<M>, contributions: readonly Contribution[]) =>
  h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border) bg-card").children(
    h.table.class("w-full text-body").children(
      h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(
        h.tr.children(h.th.class(TH).children("Record"), h.th.class(TH, "text-end").children("Contributes"), h.th.class(TH).children("Source record"), h.th.class(TH).children("Receipt")),
      ),
      h.tbody.class("divide-y divide-(--table-border)").children(
        contributions.map((item) =>
          h.tr.key(`${item.fact.key}@${item.fact.version}`).children(
            h.td.class(TD, "font-mono").children(
              h.a.attr("href", recordHref(item.fact.objectType, item.fact.key)).class("underline-offset-4 hover:underline").children(item.fact.key),
              item.restricted ? h.span.attr("title", "The server withheld this record's values from your role.").class("ms-2 font-sans text-meta text-muted-foreground").children("Values withheld") : null,
            ),
            h.td.class(TD, "text-end tabular-nums").children(amountsOf(h, item.amounts)),
            h.td.class(TD).children(
              item.source?.status === "resolved"
                ? item.source.provenance?.sourceRecordRef === undefined || item.source.provenance.sourceRecordRef === null
                  ? h.span.class("text-muted-foreground").children("Resolved")
                  : h.div.children(h.div.children(systemName(item.source.provenance.sourceRecordRef.system)), h.div.class("font-mono text-meta text-muted-foreground").children(item.source.provenance.sourceRecordRef.record))
                : h.span.class("text-muted-foreground").children(item.source?.status === "restricted" ? "Withheld" : "None retained"),
            ),
            h.td.class(TD).children(
              item.receiptHash === null
                ? h.span.attr("title", "The server withheld this receipt hash with the bucket's values.").class("text-muted-foreground").children("Receipt withheld")
                : h.code.attr("title", item.receiptHash).class("font-mono text-meta").children(item.receiptHash.slice(0, 10)),
              h.div.class("text-meta text-muted-foreground").children(`commit ${item.commitSeq}`),
            ),
          ),
        ),
      ),
    ),
  )

export const MemberTable = <M>(h: Html.H<M>, bucket: Bucket) =>
  h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border) bg-card").children(
    h.table.class("w-full text-body").children(
      h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(h.tr.children(h.th.class(TH).children("Record"), h.th.class(TH, "text-end").children("Contributes"))),
      h.tbody.class("divide-y divide-(--table-border)").children(
        bucket.members.map((member) =>
          h.tr.key(member.id).children(h.td.class(TD, "font-mono").children(member.id), h.td.class(TD, "text-end tabular-nums", member.amounts === null && "text-muted-foreground").children(contribution(member.amounts))),
        ),
      ),
      h.tfoot.class("border-t border-(--table-border)").children(h.tr.children(h.td.class(TD).children("Total"), h.td.class(TD, "text-end").children(Exact(h, bucket)))),
    ),
  )

export const Admitted = <M>(h: Html.H<M>, text: string) =>
  h.details.class("group text-meta text-muted-foreground").children(
    h.summary.class("flex cursor-pointer list-none items-center gap-1.5").children(Icon(h, CircleCheck, { class: "size-3.5 text-success" }), "Checked by the server", h.span.class("underline-offset-4 group-open:hidden hover:underline").children("· what it read")),
    h.p.class("mt-1.5 max-w-[72ch] text-pretty").children(text),
  )
