import { UiSchema } from "@effect/ui"
import { Schema } from "effect"

import { Op, Predicate, SortKey } from "#domain/Records"
import { Zoom } from "#domain/Timeline"

export const GridLayout = Schema.Literals(["table", "timeline", "calendar"])
export type GridLayout = typeof GridLayout.Type

export const GridQuery = Schema.Struct({ filter: Schema.NullOr(Predicate), sort: Schema.Array(SortKey), columns: Schema.Array(Schema.String) })
export type GridQuery = typeof GridQuery.Type

export const RecordsGridEvents = UiSchema.TaggedEnum({
  ChangedQuery: { query: GridQuery },
})

export const GridMessage = UiSchema.TaggedEnum({
  ClickedSort: { property: Schema.String, add: Schema.Boolean },
  ClickedClearSort: {},
  PickedPageSize: { size: Schema.Number },
  ClickedNextPage: { cursor: Schema.String },
  ClickedPreviousPage: {},
  ClickedRow: { index: Schema.Number, id: Schema.String },
  PressedGridKey: { key: Schema.String, ids: Schema.Array(Schema.String) },
  RequestedOpenDrawer: {},
  RequestedCloseDrawer: {},
  ToggledColumn: { id: Schema.String },
  RequestedOpenColumns: {},
  RequestedCloseColumns: {},
  RequestedOpenFilter: {},
  RequestedCloseFilter: {},
  ClickedAddCondition: {},
  ClickedRemoveCondition: { index: Schema.Number },
  PickedConditionProperty: { index: Schema.Number, property: Schema.String },
  PickedConditionOp: { index: Schema.Number, op: Op },
  UpdatedConditionValue: { index: Schema.Number, value: Schema.String },
  UpdatedConditionHigh: { index: Schema.Number, value: Schema.String },
  ToggledConditionChoice: { index: Schema.Number, value: Schema.String },
  SubmittedFilter: {},
  ClickedClearFilter: {},
  ClickedRemoveChip: { index: Schema.Number },
  ClickedFacetValue: { property: Schema.String, value: Schema.Union([Schema.String, Schema.Boolean]) },
  ToggledFacets: {},
  ClickedResetQuery: {},
  ClickedRetry: {},
  PickedLayout: { layout: GridLayout },
  PickedZoom: { zoom: Zoom },
  ClickedStep: { by: Schema.Number },
  ClickedToday: {},
  ClickedBar: { id: Schema.String },
  OpenedCalendarRecord: { id: Schema.String },
  RestartedRecords: {},
})
export type GridMessage = typeof GridMessage.Type
