import type { Html } from "@effect/ui/html"
import { LayoutDashboard, Pencil } from "lucide"

import type { Scope } from "#domain/Account"
import type { Declarations } from "#domain/Answer"
import { layoutTiles, tileTitle, type Dashboard } from "#domain/Dashboard"
import { EmptyState, Icon, LinkButton, Panel } from "#ui"
import { TileAnswer, viewIcon } from "./TileAnswer.ts"

export const DashboardBoard = <M>(h: Html.H<M>, options: { readonly scope: Scope; readonly dashboard: Dashboard; readonly declarations: Declarations; readonly editHref: string | null; readonly prefix?: string }) => {
  const tiles = layoutTiles(options.dashboard.tiles)
  return h.div.attr("data-board", "").class("grid items-start gap-4 lg:grid-cols-2").children(
    tiles.length === 0
      ? h.div.class("rounded-(--radius-well) border border-dashed border-line bg-card lg:col-span-2").children(
          EmptyState(h, {
            icon: LayoutDashboard,
            title: "An empty dashboard",
            description: "No questions on this dashboard yet.",
            action: options.editHref === null ? [] : [LinkButton(h, { href: options.editHref, size: "sm" }).children(Icon(h, Pencil), "Add a question")],
          }),
        )
      : null,
    tiles.map((tile) =>
      h.div.key(tile.id).class(tile.layout.w === 2 ? "lg:col-span-2" : "").children(
        Panel(h, {
          title: tileTitle(tile),
          icon: viewIcon(tile.view),
          children: [TileAnswer(h, { key: `${options.prefix ?? "tile"}:${tile.id}`, props: { scope: options.scope, tile, declarations: options.declarations } })],
        }),
      ),
    ),
  )
}
