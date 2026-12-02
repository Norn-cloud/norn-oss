import type { View } from "@effect/ui"
import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { BookMarked, CircleAlert, FolderLock, Layers, Lock, LockOpen, RefreshCw, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import type { CellError } from "#domain/Cell"
import { CURATED_CASE_TYPE, EVAL_SET_TYPE, offers } from "#domain/learning/Capabilities"
import { CASES_UNAVAILABLE, decodeCuratedCase, decodeEvalSet, EVAL_SETS_UNAVAILABLE, type CuratedCase, type EvalSet } from "#domain/learning/Cases"
import { AGREEMENT_STYLE } from "#domain/learning/Episode"
import { DATA_CHANGED, decoding, okRows, pageOf, recordOf, rowId, totalText, type Decoded, type Page, type Row } from "#domain/learning/Read"
import { when } from "#domain/learning/Words"
import { GetCreateActions, GetLearningCapabilities, ListLearning, RefreshLearning, type LearningRead } from "#queries/Learning"
import { Affordances } from "#services/Affordances"
import { Button, Drawer, EmptyState, Icon, PageHeader, Panel, Stat, StatStrip, Tabs } from "#ui"
import { Acting, ActingSheet, CreateActionButtons, RecordActionButtons } from "../../features/learning/LearningActions.ts"
import { AppRoute } from "../../routes.ts"
import { CELL, Chip, GateView, movedSnapshot, Notice, Pager, ReadState, Table } from "./Parts.ts"

export const CasesTab = Schema.Literals(["cases", "eval-sets"])

export const CasesMessage = UiSchema.TaggedEnum({
  SelectedTab: { tab: Schema.String },
  ClickedCase: { id: Schema.String },
  RequestedCloseCase: {},
  RequestedOpenCase: {},
  ClickedEvalSet: { id: Schema.String },
  ReadEvalSets: { firstId: Schema.String },
  ClickedPreviousCases: {},
  ClickedNextCases: { cursor: Schema.String },
  ClickedPreviousSets: {},
  ClickedNextSets: { cursor: Schema.String },
  MovedCasesSnapshot: {},
  MovedSetsSnapshot: {},
  ClickedRefresh: {},
  PickedAction: { acting: Acting },
  ClosedActionSheet: {},
})

const Paging = { cursors: Schema.Array(Schema.NullOr(Schema.String)), index: Schema.Number, notice: Schema.NullOr(Schema.String) }

export const CasesModel = Schema.Struct({
  tab: CasesTab,
  openedCaseId: Schema.NullOr(Schema.String),
  selectedSetId: Schema.NullOr(Schema.String),
  cases: Schema.Struct(Paging),
  sets: Schema.Struct(Paging),
  acting: Schema.NullOr(Acting),
})

const FIRST = { cursors: [null], index: 0, notice: null }

const served = <T>(result: AsyncResult.AsyncResult<LearningRead, CellError>, decode: (value: unknown) => T): Decoded<Page<T>> | undefined =>
  AsyncResult.isSuccess(result) && result.value._tag === "Served" ? pageOf(result.value.document, decode) : undefined

const firstSetId = (result: AsyncResult.AsyncResult<LearningRead, CellError>): string | undefined => {
  const page = served(result, decodeEvalSet)
  return page?.kind === "ok" ? okRows(page.item.rows)[0]?.id : undefined
}

const recordOffers = (result: AsyncResult.AsyncResult<LearningRead, CellError>, objectType: string, id: string): readonly string[] | null => {
  if (!AsyncResult.isSuccess(result) || result.value._tag !== "Served") return null
  const document = result.value.document
  const decoded = decoding(() => pageOf(document, (value) => recordOf(value, objectType)))
  if (decoded.kind !== "ok" || decoded.item.kind !== "ok") return null
  const row = decoded.item.item.rows.find((candidate) => rowId(candidate) === id)
  return row?.kind === "ok" ? row.item.offers : null
}

const liveRow = <T extends { readonly id: string }>(page: Decoded<Page<T>> | undefined, id: string | null): Row<T> | null =>
  id === null || page?.kind !== "ok" ? null : (page.item.rows.find((row) => rowId(row) === id) ?? null)

const Dl = <M, C extends View.Children<M>>(h: Html.H<M>, children: C) => h.dl.class("grid grid-cols-[minmax(8rem,auto)_1fr] gap-x-4 gap-y-1.5 text-body").children(children)
const Term = <M>(h: Html.H<M>, term: string, value: View.Input<M>) => h.div.key(term).class("contents").children(h.dt.class("text-muted-foreground").children(term), h.dd.class("min-w-0").children(value))
const EpisodeLink = <M>(h: Html.H<M>, id: string, label = id) => h.a.attr("href", AppRoute.Episode.href({ params: { id } })).class("font-mono text-meta underline-offset-4 hover:underline").children(label)
const Withheld = <M>(h: Html.H<M>, id: string, span: number) =>
  h.tr.key(id).attr("data-withheld", "true").children(h.td.class(CELL, "font-mono text-meta text-muted-foreground").children(id), h.td.attr("colspan", String(span)).class(CELL, "text-muted-foreground").children("Withheld by cell policy"))
const Malformed = <M>(h: Html.H<M>, id: string, span: number, what: string, problem: string) =>
  h.tr.key(id).attr("data-malformed", "true").children(h.td.class(CELL, "font-mono text-meta").children(id), h.td.attr("colspan", String(span)).class(CELL).children(Chip(h, "danger", `Malformed ${what} (${problem})`)))

const CaseRow = <M>(h: Html.H<M>, row: Row<CuratedCase>, open: (id: string) => M) => {
  if (row.kind === "withheld") return Withheld(h, row.id, 4)
  if (row.kind === "malformed") return Malformed(h, row.id, 4, "case", row.problem)
  const c = row.item
  return h.tr.key(c.id).attr("data-case-row", c.id).children(
    h.td.class(CELL, "max-w-md").children(
      h.div.class("grid gap-0.5").children(
        h.button.attr("type", "button").class("text-start underline-offset-4 hover:underline").on("click", open(c.id)).children(c.question),
        EpisodeLink(h, c.episodeId, `Episode ${c.episodeId}`),
      ),
    ),
    h.td.class(CELL).children(Chip(h, c.agreement === "overridden" ? "warning" : c.agreement === "accepted" ? "success" : "neutral", AGREEMENT_STYLE[c.agreement].short)),
    h.td.class(CELL).children(c.protected ? Chip(h, "accent", "Protected") : Chip(h, "neutral", "Standard")),
    h.td.class(CELL, "tabular-nums text-muted-foreground").children(c.evalSetIds.length === 0 ? "None" : `${c.evalSetIds.length} ${c.evalSetIds.length === 1 ? "set" : "sets"}`),
    h.td.class(CELL, "text-end text-muted-foreground").children(h.div.children(c.curatedBy), h.div.class("text-meta").children(when(c.curatedAtMs))),
  )
}

const SetItem = <M>(h: Html.H<M>, row: Row<EvalSet>, selected: string | null, pick: (id: string) => M) => {
  if (row.kind === "withheld") return h.li.key(row.id).attr("data-withheld", "true").class("px-4 py-3 text-meta text-muted-foreground").children(`${row.id} · Withheld`)
  if (row.kind === "malformed") return h.li.key(row.id).attr("data-malformed", "true").class("px-4 py-3 text-meta text-destructive-text").children(`${row.id} · Malformed (${row.problem})`)
  const s = row.item
  return h.li.key(s.id).children(
    h.button
      .attr("type", "button")
      .attr("data-eval-set", s.id)
      .attr("aria-current", selected === s.id ? "true" : "false")
      .class("grid w-full gap-1 px-4 py-3 text-start outline-none hover:bg-muted/60 focus-visible:outline-2 focus-visible:outline-ring aria-[current=true]:bg-muted")
      .on("click", pick(s.id))
      .children(
        h.span.class("flex items-center justify-between gap-2").children(h.span.class("truncate text-body").children(s.name), Chip(h, s.status === "sealed" ? "accent" : "warning", s.status === "sealed" ? "Sealed" : "Unsealed")),
        h.span.class("text-meta text-muted-foreground tabular-nums").children(`v${s.setVersion} · split: ${s.splitKey} · ${s.caseRefs.length} ${s.caseRefs.length === 1 ? "case" : "cases"}`),
      ),
  )
}

const Gone = <M>(h: Html.H<M>, state: string, icon: typeof Lock, title: string, description: string) => h.div.attr("data-eval-set-state", state).children(EmptyState(h, { icon, title, description }))

export const CasesPageNoDeps = Html.component({
  name: "CasesPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: CasesModel,
  message: CasesMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    cases: {
      query: ListLearning,
      args: ({ props, model, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "cases")
          ? { scope: props.scope, objectType: CURATED_CASE_TYPE, filter: null, after: model.cases.cursors[model.cases.index] ?? null }
          : undefined,
      onChange: (result) => (movedSnapshot(result) ? CasesMessage.MovedCasesSnapshot() : undefined),
    },
    sets: {
      query: ListLearning,
      args: ({ props, model, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "cases")
          ? { scope: props.scope, objectType: EVAL_SET_TYPE, filter: null, after: model.sets.cursors[model.sets.index] ?? null }
          : undefined,
      onChange: (result) => {
        if (movedSnapshot(result)) return CasesMessage.MovedSetsSnapshot()
        const firstId = firstSetId(result)
        return firstId === undefined ? undefined : CasesMessage.ReadEvalSets({ firstId })
      },
    },
    caseCreates: {
      query: GetCreateActions,
      args: ({ props, queries }) => (props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "cases") ? { scope: props.scope, objectKind: CURATED_CASE_TYPE } : undefined),
    },
    setCreates: {
      query: GetCreateActions,
      args: ({ props, queries }) => (props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "cases") ? { scope: props.scope, objectKind: EVAL_SET_TYPE } : undefined),
    },
    caseActions: {
      query: Affordances,
      args: ({ props, model, queries }) =>
        props.scope !== null && model.openedCaseId !== null && liveRow(served(queries.cases, decodeCuratedCase), model.openedCaseId)?.kind === "ok"
          ? { scope: props.scope, objectKind: CURATED_CASE_TYPE, objectId: model.openedCaseId }
          : undefined,
    },
    setActions: {
      query: Affordances,
      args: ({ props, model, queries }) =>
        props.scope !== null && model.selectedSetId !== null && liveRow(served(queries.sets, decodeEvalSet), model.selectedSetId)?.kind === "ok"
          ? { scope: props.scope, objectKind: EVAL_SET_TYPE, objectId: model.selectedSetId }
          : undefined,
    },
  },
}).make({
  init: () => ({ tab: "cases", openedCaseId: null, selectedSetId: null, cases: FIRST, sets: FIRST, acting: null }),
  update: ($, message) =>
    CasesMessage.match(message, {
      SelectedTab: ({ tab }) => $.evolve({ tab: tab === "eval-sets" ? "eval-sets" : "cases" }),
      ClickedCase: ({ id }) => $.evolve({ openedCaseId: id }),
      RequestedCloseCase: () => $.evolve({ openedCaseId: null }),
      RequestedOpenCase: () => $.model,
      ClickedEvalSet: ({ id }) => $.evolve({ selectedSetId: id }),
      ReadEvalSets: ({ firstId }) => ($.model.selectedSetId === null ? $.evolve({ selectedSetId: firstId }) : $.model),
      ClickedPreviousCases: () => $.evolve({ openedCaseId: null, cases: { ...$.model.cases, index: Math.max(0, $.model.cases.index - 1) } }),
      ClickedNextCases: ({ cursor }) => $.evolve({ openedCaseId: null, cases: { ...$.model.cases, cursors: [...$.model.cases.cursors.slice(0, $.model.cases.index + 1), cursor], index: $.model.cases.index + 1 } }),
      ClickedPreviousSets: () => $.evolve({ selectedSetId: null, sets: { ...$.model.sets, index: Math.max(0, $.model.sets.index - 1) } }),
      ClickedNextSets: ({ cursor }) => $.evolve({ selectedSetId: null, sets: { ...$.model.sets, cursors: [...$.model.sets.cursors.slice(0, $.model.sets.index + 1), cursor], index: $.model.sets.index + 1 } }),
      MovedCasesSnapshot: () => $.evolve({ openedCaseId: null, cases: { cursors: [null], index: 0, notice: DATA_CHANGED } }),
      MovedSetsSnapshot: () => $.evolve({ selectedSetId: null, sets: { cursors: [null], index: 0, notice: DATA_CHANGED } }),
      ClickedRefresh: () => $.evolve({ cases: { ...$.model.cases, notice: null }, sets: { ...$.model.sets, notice: null } }).run(RefreshLearning.make()),
      PickedAction: ({ acting }) => $.evolve({ acting }),
      ClosedActionSheet: () => $.evolve({ acting: null }).run(RefreshLearning.make()),
    }),
  head: () => [Head.title("Cases & eval sets")],
  view: (h, model) =>
    GateView(h, {
      surface: "cases",
      title: "Cases & eval sets",
      icon: BookMarked,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: CasesMessage.ClickedRefresh(),
      content: () => {
        const casesPage = served(h.queries.cases, decodeCuratedCase)
        const setsPage = served(h.queries.sets, decodeEvalSet)
        const cases = casesPage?.kind === "ok" ? casesPage.item : undefined
        const sets = setsPage?.kind === "ok" ? setsPage.item : undefined
        const caseEntries = cases === undefined ? [] : okRows(cases.rows)
        const setEntries = sets === undefined ? [] : okRows(sets.rows)
        const casesPaged = model.cases.index > 0 || cases?.next !== null
        const setsPaged = model.sets.index > 0 || sets?.next !== null
        const pick = (acting: Acting) => CasesMessage.PickedAction({ acting })
        const caseCreate = (primary: boolean) => CreateActionButtons(h, { result: h.queries.caseCreates, primary, onPick: pick })
        const setCreate = (primary: boolean) => CreateActionButtons(h, { result: h.queries.setCreates, primary, onPick: pick })
        const openedCase = liveRow(casesPage, model.openedCaseId)
        const selectedSet = liveRow(setsPage, model.selectedSetId)
        const casesTab = () =>
          h.div.class("grid gap-3").children(
            Notice(h, model.cases.notice),
            ReadState(h, h.queries.cases, {
              label: "Reading curated cases",
              icon: BookMarked,
              unavailable: CASES_UNAVAILABLE,
              onRetry: CasesMessage.ClickedRefresh(),
              served: () =>
                cases === undefined || cases.rows.length === 0
                  ? [
                      model.cases.index > 0
                        ? EmptyState(h, { icon: BookMarked, title: "No curated cases on this page", description: "This page has no curated cases. Return to the previous page to browse earlier cases.", action: [Button(h, { onPress: CasesMessage.ClickedPreviousCases(), size: "sm" }).children("Previous page")] })
                        : EmptyState(h, { icon: BookMarked, title: "No curated cases yet", description: "Only episodes with a recorded outcome can be curated into reusable ledger-pinned cases.", action: [caseCreate(false)] }),
                    ]
                  : [
                      Panel(h, {
                        title: "Curated cases",
                        icon: BookMarked,
                        action: [cases.total === null ? `${caseEntries.length} cases` : totalText(cases.total)],
                        children: [
                          Table(h, {
                            label: "Curated cases",
                            headers: [{ text: "Case & episode" }, { text: "Agreement" }, { text: "Protection" }, { text: "Eval sets" }, { text: "Curated", end: true }],
                            rows: cases.rows.map((row) => CaseRow(h, row, (id) => CasesMessage.ClickedCase({ id }))),
                          }),
                          Pager(h, {
                            label: "Curated cases pages",
                            index: model.cases.index,
                            hasNext: cases.next !== null && !h.queries.cases.waiting,
                            onPrevious: CasesMessage.ClickedPreviousCases(),
                            onNext: CasesMessage.ClickedNextCases({ cursor: cases.next ?? "" }),
                            note: cases.quarantineCount > 0 ? `${cases.quarantineCount} quarantined` : "Pinned ledger references",
                          }),
                        ],
                      }),
                    ],
            }),
          )
        const setDetail = () => {
          if (model.selectedSetId === null) return null
          if (selectedSet === null) return Gone(h, "omitted", FolderLock, "No longer available", "This eval set is no longer available on this page. Select another set from the list.")
          if (selectedSet.kind === "withheld") return Gone(h, "withheld", FolderLock, "Withheld by cell policy", "This eval set is withheld by cell policy. Previous details and actions have been cleared.")
          if (selectedSet.kind === "malformed") return Gone(h, "malformed", CircleAlert, "Can't show this eval set", `The cell sent an eval set Studio can't decode (${selectedSet.problem}).`)
          const s = selectedSet.item
          return h.div.attr("data-selected-eval-set", s.id).class("grid content-start gap-4").children(
            Panel(h, {
              title: `${s.name} · v${s.setVersion} · ${s.status === "sealed" ? "Sealed" : "Unsealed"}`,
              icon: s.status === "sealed" ? Lock : LockOpen,
              action: [`Split: ${s.splitKey}`],
              children: [
                h.div.class("grid gap-4 p-4").children(
                  Dl(h, [
                    Term(h, "Created", `${s.createdBy}, ${when(s.createdAtMs)}`),
                    s.sealedAtMs === null || s.sealedBy === null ? null : Term(h, "Sealed", `${s.sealedBy}, ${when(s.sealedAtMs)}`),
                    s.parentSetId === null ? null : Term(h, "Derived from", h.span.class("font-mono text-meta").children(s.parentSetId)),
                  ]),
                  h.div.class("border-t border-line pt-3").children(
                    RecordActionButtons(h, {
                      label: "Eval set actions",
                      empty: "The cell offers you no actions on this eval set.",
                      result: h.queries.setActions,
                      offers: recordOffers(h.queries.sets, EVAL_SET_TYPE, s.id),
                      objectId: s.id,
                      onPick: pick,
                    }),
                  ),
                ),
              ],
            }),
            Panel(h, {
              title: "Pinned case references",
              icon: BookMarked,
              action: [`${s.caseRefs.length} pinned`],
              children: [
                s.caseRefs.length === 0
                  ? EmptyState(h, { icon: BookMarked, title: "No cases pinned yet", description: "Use an offered action above to pin curated cases into this eval set." })
                  : Table(h, {
                      label: "Pinned case references",
                      headers: [{ text: "Case" }, { text: "Episode" }, { text: "Protection" }, { text: "Ledger receipt pin" }],
                      rows: s.caseRefs.map((ref) =>
                        h.tr.key(ref.caseId).children(
                          h.td.class(CELL).children(ref.label ?? ref.caseId),
                          h.td.class(CELL).children(EpisodeLink(h, ref.episodeId)),
                          h.td.class(CELL).children(ref.protected ? Chip(h, "accent", "Protected") : Chip(h, "neutral", "Standard")),
                          h.td.class(CELL, "max-w-40 truncate font-mono text-meta").attr("title", ref.receiptHash).children(ref.receiptHash),
                        ),
                      ),
                    }),
              ],
            }),
          )
        }
        const setsTab = () =>
          h.div.class("grid gap-3").children(
            Notice(h, model.sets.notice),
            ReadState(h, h.queries.sets, {
              label: "Reading eval sets",
              icon: FolderLock,
              unavailable: EVAL_SETS_UNAVAILABLE,
              onRetry: CasesMessage.ClickedRefresh(),
              served: () =>
                sets === undefined || sets.rows.length === 0
                  ? [
                      model.sets.index > 0
                        ? EmptyState(h, { icon: FolderLock, title: "No eval sets on this page", description: "This page has no eval sets. Return to the previous page to browse earlier sets.", action: [Button(h, { onPress: CasesMessage.ClickedPreviousSets(), size: "sm" }).children("Previous page")] })
                        : EmptyState(h, { icon: FolderLock, title: "No eval sets yet", description: "Create an eval set to pin curated cases under a split key and seal it before scoring experiments or replaying proposals.", action: [setCreate(false)] }),
                    ]
                  : [
                      h.div.class("grid gap-5 lg:grid-cols-[20rem_minmax(0,1fr)]").children(
                        Panel(h, {
                          title: "Eval sets",
                          icon: Layers,
                          action: [sets.total === null ? String(setEntries.length) : totalText(sets.total)],
                          children: [
                            h.ul.attr("aria-label", "Eval sets list").class("divide-y divide-line").children(sets.rows.map((row) => SetItem(h, row, model.selectedSetId, (id) => CasesMessage.ClickedEvalSet({ id })))),
                            Pager(h, { label: "Eval sets pages", index: model.sets.index, hasNext: sets.next !== null && !h.queries.sets.waiting, onPrevious: CasesMessage.ClickedPreviousSets(), onNext: CasesMessage.ClickedNextSets({ cursor: sets.next ?? "" }) }),
                          ],
                        }),
                        setDetail(),
                      ),
                    ],
            }),
          )
        const caseSheet = () => {
          if (model.openedCaseId === null) return []
          if (openedCase === null) return [h.div.attr("data-case-sheet-state", "omitted").children(EmptyState(h, { icon: BookMarked, title: "No longer available", description: "This curated case is no longer available on this page. Previous details and actions have been cleared." }))]
          if (openedCase.kind === "withheld") return [h.div.attr("data-case-sheet-state", "withheld").children(EmptyState(h, { icon: BookMarked, title: "Withheld by cell policy", description: "This curated case is withheld by cell policy. Previous details and actions have been cleared." }))]
          if (openedCase.kind === "malformed") return [h.div.attr("data-case-sheet-state", "malformed").children(EmptyState(h, { icon: CircleAlert, title: "Can't show this case", description: `The cell sent a case Studio can't decode (${openedCase.problem}).` }))]
          const c = openedCase.item
          return [
            h.div.attr("data-case-sheet-state", "ok").class("grid gap-4 text-body").children(
              h.div.class("flex flex-wrap items-center gap-2").children(Chip(h, "neutral", AGREEMENT_STYLE[c.agreement].label), c.protected ? Chip(h, "accent", "Protected") : Chip(h, "neutral", "Standard")),
              Dl(h, [
                Term(h, "Episode", EpisodeLink(h, c.episodeId)),
                Term(h, "Expected choice", c.expectedChoice),
                Term(h, "Decision receipt", `${c.decisionReceipt.receiptHash} · commit ${c.decisionReceipt.commitSeq}`),
                Term(h, "Outcome receipt", `${c.outcomeReceipt.receiptHash} · commit ${c.outcomeReceipt.commitSeq}`),
                Term(h, "Curated", `${c.curatedBy}, ${when(c.curatedAtMs)}`),
                c.note === null ? null : Term(h, "Note", c.note),
              ]),
              h.div.class("border-t border-line pt-3").children(
                h.h3.class("mb-2 text-body").children("Case actions"),
                RecordActionButtons(h, {
                  label: "Case actions",
                  empty: "The cell offers you no actions on this case.",
                  result: h.queries.caseActions,
                  offers: recordOffers(h.queries.cases, CURATED_CASE_TYPE, c.id),
                  objectId: c.id,
                  onPick: pick,
                }),
              ),
            ),
          ]
        }
        return [
          h.section.class("grid max-w-6xl gap-5").children(
            h.div.class("flex flex-wrap items-start justify-between gap-3").children(
              PageHeader(h, { title: "Cases & eval sets", description: "Measured episodes pinned as ledger references for replay and evaluation. Sealed sets evolve by versioning." }),
              h.div.class("flex flex-wrap items-center gap-2").children(
                Button(h, { onPress: CasesMessage.ClickedRefresh(), variant: "ghost", size: "sm", busy: h.queries.cases.waiting || h.queries.sets.waiting }).children(Icon(h, RefreshCw), "Refresh"),
                model.tab === "cases" ? caseCreate(true) : setCreate(true),
              ),
            ),
            cases === undefined && sets === undefined
              ? null
              : StatStrip(h).children(
                  Stat(h, { icon: BookMarked, label: "Curated cases", value: String(cases?.total?.count ?? caseEntries.length), sub: cases?.total === undefined || cases.total === null ? "Pinned ledger refs" : totalText(cases.total) }),
                  Stat(h, { icon: ShieldCheck, label: "Protected cases", value: String(caseEntries.filter((c) => c.protected).length), sub: casesPaged ? "On this page · refuse admission if flipped" : "Refuse proposal admission if flipped" }),
                  Stat(h, { icon: Layers, label: "Eval sets", value: String(sets?.total?.count ?? setEntries.length), sub: sets?.total === undefined || sets.total === null ? "Holdout & benchmark sets" : totalText(sets.total) }),
                  Stat(h, { icon: Lock, label: "Sealed sets", value: String(setEntries.filter((s) => s.status === "sealed").length), sub: setsPaged ? "On this page · immutable pin" : "Append-only · immutable pin" }),
                ),
            Tabs(h, {
              label: "Cases or eval sets",
              value: model.tab,
              tabs: [{ value: "cases", label: "Curated cases" }, { value: "eval-sets", label: "Eval sets" }],
              onSelect: (tab) => CasesMessage.SelectedTab({ tab }),
              panel: (tab) => [tab === "cases" ? casesTab() : setsTab()],
            }),
            Drawer(h, {
              open: model.openedCaseId !== null,
              title: openedCase?.kind === "ok" ? openedCase.item.question : "Curated case",
              description: model.openedCaseId ?? "",
              onRequestOpen: CasesMessage.RequestedOpenCase(),
              onRequestClose: CasesMessage.RequestedCloseCase(),
              children: caseSheet(),
            }),
            h.props.scope === null ? null : ActingSheet(h, { scope: h.props.scope, acting: model.acting, onClose: CasesMessage.ClosedActionSheet() }),
          ),
        ]
      },
    }),
})

export const CasesPage = CasesPageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, ListLearning.layer, GetCreateActions.layer, Affordances.layer, RefreshLearning.layer]))
