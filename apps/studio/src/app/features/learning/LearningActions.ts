import type { Html } from "@effect/ui/html"
import { Cause, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Play, Plus } from "lucide"

import type { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import type { CreateAction } from "#queries/Learning"
import type { Affordance } from "#services/Affordances"
import { Button, Icon, Skeleton } from "#ui"
import { ActionSheet } from "../actions/ActionSheet.ts"

export const Acting = Schema.Struct({ actionId: Schema.String, seed: Schema.Record(Schema.String, Schema.String) })
export type Acting = typeof Acting.Type

export const offeredFor = (affordances: readonly Affordance[], offers: readonly string[] | null): readonly Affordance[] =>
  offers === null ? affordances : affordances.filter((affordance) => offers.includes(affordance.actionId))

export const RecordActionButtons = <M>(
  h: Html.H<M>,
  options: {
    readonly label: string
    readonly empty: string
    readonly result: AsyncResult.AsyncResult<readonly Affordance[], CellError>
    readonly offers: readonly string[] | null
    readonly objectId: string
    readonly seed?: Readonly<Record<string, string>>
    readonly onPick: (acting: Acting) => M
  },
) =>
  h.div.attr("role", "group").attr("aria-label", options.label).class("grid gap-2").children(
    AsyncResult.match(options.result, {
      onInitial: () => Skeleton(h, "h-8 w-full"),
      onFailure: (failure) => h.p.class("text-meta text-muted-foreground").children(Option.match(Cause.findErrorOption(failure.cause), { onNone: () => "The cell's actions could not be read.", onSome: cellErrorWords })),
      onSuccess: ({ value }) => {
        const actions = offeredFor(value, options.offers)
        return actions.length === 0
          ? h.p.class("text-meta text-muted-foreground").children(options.empty)
          : h.div.class("flex flex-wrap gap-2").children(
              actions.map((action) =>
                h.span.key(action.actionId).children(
                  Button(h, { onPress: options.onPick({ actionId: action.actionId, seed: { ...options.seed, [action.objectIdField]: options.objectId } }), size: "sm" }).children(Icon(h, Play), action.title),
                ),
              ),
            )
      },
    }),
  )

export const CreateActionButtons = <M>(
  h: Html.H<M>,
  options: {
    readonly result: AsyncResult.AsyncResult<readonly CreateAction[], CellError>
    readonly label?: string
    readonly primary?: boolean
    readonly seed?: Readonly<Record<string, string>>
    readonly onPick: (acting: Acting) => M
  },
) => {
  const result = options.result
  return AsyncResult.isSuccess(result)
    ? h.div.class("flex flex-wrap gap-2").children(
        result.value.map((action) =>
          h.span.key(action.actionId).children(
            Button(h, { onPress: options.onPick({ actionId: action.actionId, seed: { ...options.seed } }), size: "sm", variant: options.primary === true ? "primary" : "outline" }).children(
              Icon(h, Plus),
              result.value.length === 1 && options.label !== undefined ? options.label : action.title,
            ),
          ),
        ),
      )
    : null
}

export const ActingSheet = <M>(h: Html.H<M>, options: { readonly scope: Scope; readonly acting: Acting | null; readonly onClose: M }) =>
  options.acting === null
    ? null
    : ActionSheet(h, { key: options.acting.actionId, props: { scope: options.scope, actionId: options.acting.actionId, seed: options.acting.seed }, onEmit: { RequestedClose: () => options.onClose } })
