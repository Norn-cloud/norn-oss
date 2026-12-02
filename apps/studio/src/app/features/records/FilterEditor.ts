import type { Html } from "@effect/ui/html"
import { Plus, X } from "lucide"

import { OP_LABEL, clauseText, diagnosticsAt, filterable, sameDraft, settled, type DraftClause } from "#domain/Filter"
import { LIMITS, opsFor, type Predicate } from "#domain/Records"
import type { QueryDiagnostic } from "#queries/Records"
import { Button, IconButton, Icon } from "#ui"
import type { Field } from "../../../lib/catalog.ts"
import { GridMessage } from "./GridMessage.ts"

const CONTROL = "h-8 min-w-0 rounded-(--radius-search) border border-input bg-background px-2 text-body text-foreground outline-none focus-visible:outline-2 focus-visible:outline-ring aria-invalid:border-destructive max-sm:min-h-[44px]"

const ValueInput = (h: Html.H<GridMessage>, field: Field, clause: DraftClause, index: number, label: string, invalid: boolean) => {
  if (clause.op === "empty" || clause.op === "present") return null
  const scalar = field.scalar
  if (clause.op === "in" && scalar.kind === "enum") {
    return h.fieldset.attr("aria-label", label).class("flex max-w-md flex-wrap gap-x-3 gap-y-1").children(
      scalar.values.map((value) =>
        h.label.key(value).class("inline-flex items-center gap-1.5 text-body").children(
          h.input.attr("type", "checkbox").checked(clause.values.includes(value)).on("change", () => GridMessage.ToggledConditionChoice({ index, value })),
          field.valueLabels?.get(value) ?? value.replaceAll("_", " "),
        ),
      ),
    )
  }
  if (clause.op === "in") {
    return h.textarea
      .attr("aria-label", label)
      .attr("placeholder", "One value per line")
      .attr("aria-invalid", invalid ? "true" : "false")
      .class("min-h-16 w-56 rounded-(--radius-search) border border-input bg-background px-2 py-1 text-body")
      .value(clause.value)
      .on("input", ({ value }) => GridMessage.UpdatedConditionValue({ index, value }))
  }
  if (scalar.kind === "enum" || scalar.kind === "boolean") {
    const choices = scalar.kind === "enum" ? scalar.values.map((value) => ({ value, label: field.valueLabels?.get(value) ?? value.replaceAll("_", " ") })) : [{ value: "true", label: "Yes" }, { value: "false", label: "No" }]
    return h.select
      .attr("aria-label", label)
      .attr("aria-invalid", invalid ? "true" : "false")
      .class(CONTROL)
      .value(clause.value)
      .on("change", ({ value }) => GridMessage.UpdatedConditionValue({ index, value }))
      .children(
        scalar.kind === "enum" ? h.option.key("").attr("value", "").attr("disabled", "").children("Choose…") : null,
        choices.map((choice) => h.option.key(choice.value).attr("value", choice.value).children(choice.label)),
      )
  }
  const placeholder = scalar.kind === "timestamp" ? "2026-11-06T09:00:00Z" : scalar.kind === "duration" ? "P1D" : scalar.kind === "decimal" ? "Exact number" : ""
  const one = (value: string, aria: string, message: (value: string) => GridMessage) =>
    h.input
      .attr("type", scalar.kind === "date" ? "date" : "text")
      .attr("inputmode", scalar.kind === "decimal" || scalar.kind === "integer" ? "decimal" : "text")
      .attr("aria-label", aria)
      .attr("aria-invalid", invalid ? "true" : "false")
      .attr("placeholder", placeholder)
      .class(CONTROL, "w-40")
      .value(value)
      .on("input", ({ value: typed }) => message(typed))
  if (clause.op !== "between") return one(clause.value, label, (value) => GridMessage.UpdatedConditionValue({ index, value }))
  return h.span.attr("role", "group").attr("aria-label", label).class("flex items-center gap-1").children(
    one(clause.value, `${label}, from`, (value) => GridMessage.UpdatedConditionValue({ index, value })),
    h.span.class("text-meta text-muted-foreground").children("and"),
    one(clause.high, `${label}, to`, (value) => GridMessage.UpdatedConditionHigh({ index, value })),
  )
}

export interface FilterEditorOptions {
  readonly fields: readonly Field[]
  readonly draft: readonly DraftClause[]
  readonly applied: readonly DraftClause[]
  readonly diagnostics: readonly QueryDiagnostic[]
  readonly maxClauses: number
}

export const FilterEditor = (h: Html.H<GridMessage>, options: FilterEditorOptions) => {
  const { fields, draft, applied, diagnostics, maxClauses } = options
  const choices = filterable(fields)
  const dirty = !sameDraft(settled(draft, fields), applied)
  const general = diagnosticsAt(diagnostics, "/filter").filter(({ pointer }) => pointer === null || !pointer.startsWith("/filter/all/"))
  return h.form.attr("aria-label", "Filter records").attr("novalidate", "").class("flex flex-col gap-3").on("submit", GridMessage.SubmittedFilter()).children(
    draft.length === 0 ? h.p.class("text-body text-muted-foreground").children("No conditions. Every record is shown.") : null,
    h.ol.class("flex flex-col gap-2").children(
      draft.map((clause, index) => {
        const field = choices.find(({ id }) => id === clause.property) ?? choices[0]
        if (field === undefined) return null
        const label = `Condition ${index + 1}`
        const problems = diagnosticsAt(diagnostics, `/filter/all/${index}`)
        return h.li.key(String(index)).class("flex flex-col gap-1").children(
          h.div.class("flex flex-wrap items-start gap-2").children(
            h.select
              .attr("aria-label", `${label} property`)
              .class(CONTROL)
              .value(clause.property)
              .on("change", ({ value }) => GridMessage.PickedConditionProperty({ index, property: value }))
              .children(choices.map((choice) => h.option.key(choice.id).attr("value", choice.id).children(choice.label ?? choice.id.replaceAll("_", " ")))),
            h.select
              .attr("aria-label", `${label} test`)
              .class(CONTROL)
              .value(clause.op)
              .on("change", ({ value }) => {
                const op = opsFor(field).find((candidate) => candidate === value)
                return op === undefined ? undefined : GridMessage.PickedConditionOp({ index, op })
              })
              .children(opsFor(field).map((op) => h.option.key(op).attr("value", op).children(OP_LABEL[op]))),
            ValueInput(h, field, clause, index, `${label} value`, problems.length > 0),
            IconButton(h, { icon: X, label: `Remove condition ${index + 1}`, onPress: GridMessage.ClickedRemoveCondition({ index }), size: "sm" }),
          ),
          problems.length === 0 ? null : h.div.attr("role", "alert").class("flex flex-col text-meta text-destructive-text").children(problems.map((problem, at) => h.span.key(`${problem.code}:${at}`).children(problem.message))),
        )
      }),
    ),
    general.map((problem, at) => h.p.key(`${problem.code}:${at}`).attr("role", "alert").class("text-meta text-destructive-text").children(problem.message)),
    h.div.class("flex flex-wrap items-center gap-2").children(
      Button(h, { onPress: GridMessage.ClickedAddCondition(), size: "sm", disabled: choices.length === 0 || draft.length >= maxClauses }).children(Icon(h, Plus, { class: "size-3.5" }), "Add condition"),
      h.span.class("flex-1"),
      dirty ? h.span.class("text-meta text-muted-foreground").children("Not applied yet") : null,
      Button(h, { onPress: GridMessage.ClickedClearFilter(), size: "sm", variant: "ghost", disabled: draft.length === 0 && applied.length === 0 }).children("Clear"),
      Button(h, { onPress: GridMessage.SubmittedFilter(), size: "sm", variant: "primary", submit: true, disabled: !dirty }).children("Apply"),
    ),
    draft.length >= maxClauses
      ? h.p.class("text-meta text-muted-foreground").children(
          maxClauses < LIMITS.clauses
            ? `Timeline filters take at most ${maxClauses} conditions (the cell's ${LIMITS.clauses}-condition cap reserves ${LIMITS.clauses - maxClauses} for the time window).`
            : `A filter has at most ${LIMITS.clauses} conditions.`,
        )
      : null,
  )
}

export const FilterChips = (h: Html.H<GridMessage>, filter: Predicate | null, fields: readonly Field[]) => {
  const clauses = filter?.all ?? []
  if (clauses.length === 0) return null
  const byId = new Map(fields.map((field) => [field.id, field]))
  return h.div.attr("aria-label", "Applied filter").class("flex flex-wrap items-center gap-1.5").children(
    clauses.map((clause, index) => {
      const text = clauseText(clause, byId.get(clause.property))
      return h.span.key(`${clause.property}:${clause.op}:${index}`).class("inline-flex h-7 items-center gap-1 rounded-full border border-(--panel-border) bg-card ps-2.5 pe-1 text-meta shadow-control").children(
        text,
        h.button
          .attr("type", "button")
          .attr("aria-label", `Remove ${text}`)
          .class("flex size-5 items-center justify-center rounded-full text-muted-foreground outline-none hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
          .on("click", GridMessage.ClickedRemoveChip({ index }))
          .children(Icon(h, X, { class: "size-3" })),
      )
    }),
    Button(h, { onPress: GridMessage.ClickedClearFilter(), size: "xs", variant: "ghost" }).children("Clear all"),
  )
}
