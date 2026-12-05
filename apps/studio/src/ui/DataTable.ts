import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { VirtualList } from "@effect/ui-kit"

export interface Column<M, Row> {
  readonly id: string
  readonly header: string
  readonly cell: (row: Row) => View.Input<M>
  readonly width?: string
  readonly hideBelow?: "sm" | "md"
}

export interface DataTableOptions<M, Row> {
  readonly key?: string
  readonly label: string
  readonly columns: readonly Column<M, Row>[]
  readonly rows: readonly Row[]
  readonly rowKey: (row: Row) => string
  readonly rowHeight?: number
  readonly maxHeight?: string
  readonly onRow?: (row: Row) => M
}

const hidden = (column: { readonly hideBelow?: "sm" | "md" }): string | false =>
  column.hideBelow === "sm" ? "max-sm:hidden" : column.hideBelow === "md" ? "max-md:hidden" : false

export const DataTable = <M, Row>(h: Html.H<M>, options: DataTableOptions<M, Row>) => {
  const template = options.columns.map((column) => column.width ?? "minmax(0,1fr)").join(" ")
  const rowHeight = options.rowHeight ?? 40
  return h.div
    .attr("role", "table")
    .attr("aria-label", options.label)
    .attr("aria-rowcount", String(options.rows.length + 1))
    .class("min-w-0 overflow-hidden rounded-(--radius-well) border border-(--table-border) bg-card text-body")
    .children(
      h.div
        .attr("role", "row")
        .class("grid items-center gap-3 border-b border-(--table-border) bg-surface-subtle px-4 text-meta text-muted-foreground")
        .style({ gridTemplateColumns: template, height: "2.25rem" })
        .children(options.columns.map((column) => h.div.key(column.id).attr("role", "columnheader").class("truncate", hidden(column)).children(column.header))),
      VirtualList(h, {
        ...(options.key === undefined ? {} : { key: options.key }),
        props: { count: options.rows.length, itemSize: rowHeight, initialCount: 30 },
        view: (virtualList) =>
          virtualList.viewport(h.div.class("overflow-y-auto overscroll-contain").style({ maxHeight: options.maxHeight ?? "32rem" })).children(
            virtualList.list(h.div.attr("role", "rowgroup")).children(
              virtualList.items.flatMap((index) => {
                const row = options.rows[index]
                if (row === undefined) return []
                const onRow = options.onRow
                const element = h.div
                  .key(options.rowKey(row))
                  .attr("role", "row")
                  .class("grid items-center gap-3 border-b border-(--table-border) px-4 last:border-b-0", onRow !== undefined && "cursor-pointer hover:bg-well-hover")
                  .style({ gridTemplateColumns: template, minHeight: `${rowHeight}px` })
                return [
                  virtualList
                    .item({ element: onRow === undefined ? element : element.on("click", onRow(row)), index })
                    .children(options.columns.map((column) => h.div.key(column.id).attr("role", "cell").class("min-w-0 truncate", hidden(column)).children(column.cell(row)))),
                ]
              }),
            ),
          ),
      }),
    )
}
