import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Cause, Option } from "effect"
import { AsyncResult } from "effect/reactivity"

import { cellErrorWords, type CellError } from "#domain/Cell"
import { offers, REQUIRED_RESOURCES, type LearningCapabilities, type LearningSurface } from "#domain/learning/Capabilities"
import { NO_DATA_CELL } from "#domain/learning/Words"
import type { LearningRead } from "#queries/Learning"
import { Button, EmptyState, PageHeader, ReadFailed, ReadWaiting, StatusChip, type IconData, type Tone } from "#ui"

export const SNAPSHOT_MOVED = "object.snapshot_moved"

export const movedSnapshot = (result: AsyncResult.AsyncResult<LearningRead, CellError>): boolean =>
  AsyncResult.isSuccess(result) && result.value._tag === "Refused" && result.value.status === 409 && result.value.code === SNAPSHOT_MOVED

const errorWords = (cause: Cause.Cause<CellError>, fallback: string): string => Option.match(Cause.findErrorOption(cause), { onNone: () => fallback, onSome: cellErrorWords })

export const Chip = <M>(h: Html.H<M>, tone: Tone, text: string) => StatusChip(h, tone).children(text)

export const Notice = <M>(h: Html.H<M>, text: string | null) =>
  text === null ? null : h.p.attr("role", "status").class("rounded-(--radius-well) border border-line bg-muted/50 px-3 py-2 text-body").children(text)

export const Pager = <M>(h: Html.H<M>, options: { readonly label: string; readonly index: number; readonly hasNext: boolean; readonly onPrevious: M; readonly onNext: M; readonly note?: string }) =>
  h.div.class("flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-2.5 text-meta text-muted-foreground").children(
    h.span.children(options.note ?? ""),
    h.nav.attr("aria-label", options.label).class("flex items-center gap-2").children(
      Button(h, { onPress: options.onPrevious, size: "sm", disabled: options.index === 0 }).children("Previous"),
      h.span.class("tabular-nums").children(`Page ${options.index + 1}`),
      Button(h, { onPress: options.onNext, size: "sm", disabled: !options.hasNext }).children("Next"),
    ),
  )

export const Table = <M, R extends View.Children<M>>(h: Html.H<M>, options: { readonly label: string; readonly headers: readonly { readonly text: string; readonly end?: boolean }[]; readonly rows: R }) =>
  h.div.class("min-w-0 overflow-x-auto").children(
    h.table.attr("aria-label", options.label).class("w-full border-collapse text-body").children(
      h.thead.children(
        h.tr.class("border-b border-line text-meta text-muted-foreground").children(
          options.headers.map((header) => h.th.key(header.text).attr("scope", "col").class("px-4 py-2 font-normal", header.end === true ? "text-end" : "text-start").children(header.text)),
        ),
      ),
      h.tbody.class("[&>tr]:border-b [&>tr]:border-line [&>tr:last-child]:border-b-0").children(options.rows),
    ),
  )

export const CELL = "px-4 py-2 align-top"

export const GateView = <M, C extends View.Children<M>>(
  h: Html.H<M>,
  options: {
    readonly surface: LearningSurface
    readonly title: string
    readonly icon: IconData
    readonly scoped: boolean
    readonly capabilities: AsyncResult.AsyncResult<LearningCapabilities, CellError>
    readonly onRetry: M
    readonly content: (capabilities: LearningCapabilities) => C
  },
) => {
  const unavailable = (message: string, retry: boolean) =>
    h.div.attr("data-learning-gate", "unavailable").attr("data-gate-surface", options.surface).class("grid max-w-5xl gap-5").children(
      PageHeader(h, { title: options.title }),
      EmptyState(h, { icon: options.icon, title: "Unavailable in this workspace", description: message, action: retry ? [Button(h, { onPress: options.onRetry, size: "sm" }).children("Retry")] : [] }),
    )
  const advertised = `This workspace's cell doesn't advertise ${REQUIRED_RESOURCES[options.surface].join(", ")} yet.`
  if (!options.scoped) return unavailable(advertised, false)
  return AsyncResult.match(options.capabilities, {
    onInitial: () => ReadWaiting(h, `Reading what ${options.title} needs`, "cards"),
    onFailure: () => unavailable("Studio couldn't read this workspace's capabilities from the cell, so this surface stays unavailable.", true),
    onSuccess: ({ value }) => (offers(value, options.surface) ? h.div.class("contents").children(options.content(value)) : unavailable(advertised, false)),
  })
}

export const ReadState = <M, C extends View.Children<M>>(
  h: Html.H<M>,
  result: AsyncResult.AsyncResult<LearningRead, CellError>,
  options: {
    readonly label: string
    readonly icon: IconData
    readonly unavailable: string
    readonly onRetry: M
    readonly notFound?: string
    readonly served: (document: unknown) => C
  },
) =>
  AsyncResult.match(result, {
    onInitial: () => ReadWaiting(h, options.label, "table"),
    onFailure: (failure) => ReadFailed(h, { message: errorWords(failure.cause, `${options.label} failed.`), onRetry: options.onRetry }),
    onSuccess: ({ value }) => {
      switch (value._tag) {
        case "NotServed":
          return EmptyState(h, { icon: options.icon, title: "Not served yet", description: options.unavailable })
        case "Refused":
          return value.status === 404 && options.notFound !== undefined
            ? EmptyState(h, { icon: options.icon, title: options.notFound, description: value.message })
            : h.div.attr("role", "alert").class("grid gap-1 rounded-(--radius-well) border border-destructive/30 bg-destructive/5 px-4 py-3 text-body text-destructive-text").children(
                h.p.children(value.message),
                value.diagnostics.length === 0
                  ? null
                  : h.ul.class("list-disc ps-5 text-meta").children(value.diagnostics.map((d, index) => h.li.key(`${d.code}:${index}`).children(d.pointer === null ? d.message : `${d.message} (${d.pointer})`))),
              )
        case "Served":
          return h.div.class("contents").children(options.served(value.document))
      }
    },
  })

export const NoCell = <M>(h: Html.H<M>, icon: IconData) => EmptyState(h, { icon, title: "No data cell", description: NO_DATA_CELL })
