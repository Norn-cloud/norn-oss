import type { Html } from "@effect/ui/html"

import { columnTitle, contract, displayed, numeric, PLAN, planLayout, type TransformNode, type TransformPage, type TransformPlan } from "#domain/Transforms"
import { Badge } from "#ui"

export const ColumnList = <M>(h: Html.H<M>, label: string, node: TransformNode) =>
  h.ul.attr("aria-label", label).class("divide-y divide-(--well-border) border-t border-(--well-border) text-body").children(
    node.columns.map((column) =>
      h.li.key(column.name).class("flex flex-col gap-0.5 py-2").children(
        h.div.class("flex flex-wrap items-center gap-2").children(
          h.span.attr("title", column.name).children(columnTitle(column)),
          node.grain.includes(column.name) ? Badge(h).children("grain") : null,
          h.span.class("ms-auto font-mono text-meta text-muted-foreground").children(contract(column)),
        ),
        h.div.class("font-mono text-meta break-words text-muted-foreground").children(
          `${column.origins.length === 0 ? "computed here" : `from ${column.origins.map(({ input, property }) => `${input}.${property}`).join(", ")}`}${column.currencyFrom === undefined || column.currencyFrom === null ? "" : ` · per ${column.currencyFrom}`}`,
        ),
      ),
    ),
  )

const STICKY = "sticky start-0 z-10 shadow-[1px_0_0_var(--node-border)] rtl:shadow-[-1px_0_0_var(--node-border)]"
const CELL = "border-b border-(--table-border) px-3 py-2 whitespace-nowrap"

export const RowsGrid = <M>(h: Html.H<M>, page: TransformPage, grains: ReadonlyMap<string, string>, onTrace: (rowId: string) => M) =>
  h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border) bg-card").children(
    h.table.attr("aria-label", `Rows of ${page.transform}`).class("w-max min-w-full border-collapse text-body").children(
      h.thead.class("bg-surface-subtle text-meta text-muted-foreground").children(
        h.tr.children(
          page.columns.map((column, at) =>
            h.th
              .key(column.name)
              .attr("scope", "col")
              .attr("title", contract(column))
              .class(CELL, "text-start font-normal", at === 0 && `${STICKY} bg-surface-subtle`, numeric(column) && "text-end")
              .children(columnTitle(column)),
          ),
          h.th.key("lineage").attr("scope", "col").class(CELL, "text-start font-normal").children("Lineage"),
        ),
      ),
      h.tbody.children(
        page.rows.map((row) =>
          h.tr.key(row.rowId).children(
            page.columns.map((column, at) =>
              h.td.key(column.name).class(CELL, at === 0 && `${STICKY} bg-card`, numeric(column) && "text-end font-mono tabular-nums").children(displayed(row, column, grains)),
            ),
            h.td.key("lineage").class(CELL).children(
              h.button
                .attr("type", "button")
                .class("rounded-md px-2 py-1 text-body underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]")
                .on("click", onTrace(row.rowId))
                .children(`${row.memberCount} ${row.memberCount === 1 ? "record" : "records"}`),
            ),
          ),
        ),
      ),
    ),
  )

const count = new Intl.NumberFormat("en")

export interface PlanGraphOptions<M> {
  readonly plan: TransformPlan
  readonly selected: string
  readonly volumes: Readonly<Record<string, number>> | undefined
  readonly onPick: (node: string) => M
}

export const PlanGraph = <M>(h: Html.H<M>, options: PlanGraphOptions<M>) => {
  const { plan, selected, volumes } = options
  const positions = planLayout(plan.nodes)
  const ids = new Set(plan.nodes.map(({ id }) => id))
  const largest = Math.max(1, ...Object.values(volumes ?? {}))
  const width = Math.max(1, ...plan.nodes.map(({ id }) => (positions.get(id)?.x ?? 0) + PLAN.width)) + 48
  const height = Math.max(1, ...plan.nodes.map(({ id }) => (positions.get(id)?.y ?? 0) + PLAN.height)) + 48
  const at = (id: string) => positions.get(id) ?? { x: 0, y: 0 }
  const edges = plan.nodes.flatMap((node) => node.inputs.filter((input) => ids.has(input) && input !== node.id).map((input) => ({ from: input, to: node.id })))
  return h.div.attr("data-plan-graph", "").class("overflow-x-auto").children(
    h.div.class("relative").style({ width: `${width}px`, height: `${height}px` }).children(
      h.svg.attr("aria-hidden", "true").attr("width", String(width)).attr("height", String(height)).class("absolute inset-0 text-muted-foreground").children(
        edges.map(({ from, to }) => {
          const start = at(from)
          const end = at(to)
          const x1 = start.x + 24 + PLAN.width
          const y1 = start.y + 24 + PLAN.height / 2
          const x2 = end.x + 24
          const y2 = end.y + 24 + PLAN.height / 2
          const middle = (x1 + x2) / 2
          return h.path
            .key(`${from}->${to}`)
            .attrs({ d: `M ${x1} ${y1} C ${middle} ${y1}, ${middle} ${y2}, ${x2} ${y2}`, fill: "none", stroke: "currentColor", "stroke-width": from === selected || to === selected ? "2" : "1" })
        }),
      ),
      plan.nodes.map((node) => {
        const position = at(node.id)
        const rows = volumes?.[node.id]
        const share = rows === undefined ? undefined : Math.log1p(rows) / Math.log1p(largest)
        return h.button
          .key(node.id)
          .attr("type", "button")
          .attr("data-node", node.id)
          .attr("aria-pressed", node.id === selected ? "true" : "false")
          .class(
            "absolute flex flex-col gap-1 rounded-lg border bg-card px-3 py-2 text-start shadow-sm outline-none focus-visible:outline-2 focus-visible:outline-ring",
            node.id === plan.output && "border-foreground/40",
            node.id === selected && "ring-2 ring-ring",
          )
          .style({
            left: `${position.x + 24}px`,
            top: `${position.y + 24}px`,
            width: `${PLAN.width}px`,
            minHeight: `${PLAN.height}px`,
            ...(share === undefined ? {} : { background: `color-mix(in oklab, var(--chart-1) ${Math.round(4 + share * 18)}%, var(--card))` }),
          })
          .on("click", options.onPick(node.id))
          .children(
            h.span.class("flex min-w-0 items-center gap-2 text-body").children(Badge(h).children(node.op), h.span.class("truncate").children(node.id)),
            h.span.class("flex items-center justify-between gap-2 text-meta text-muted-foreground").children(
              h.span.class("truncate").children(`${node.columns.length} columns · ${node.grain.length === 0 ? "one row" : node.grain.join(", ")}`),
              rows === undefined ? null : h.span.class("shrink-0 font-mono text-foreground tabular-nums").children(count.format(rows)),
            ),
          )
      }),
    ),
  )
}
