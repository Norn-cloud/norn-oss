import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { ArrowUpRight, FileCode2, FileImage, FileText, Film, FolderOpen, LayoutGrid, List, Search } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, BrandIcon, Button, Drawer, EmptyState, Icon, IconBadge, LinkButton, PageHeader, ReadView, SeedAvatar, StatusChip, type IconData, type IconTone } from "#ui"
import { AppRoute } from "../../routes.ts"

const LakeKind = Schema.Literals(["all", "image", "pdf", "video", "text"])
type LakeKind = typeof LakeKind.Type

const LakeLayout = Schema.Literals(["grid", "list"])

interface LakeAsset {
  readonly id: string
  readonly title: string
  readonly kind: Exclude<LakeKind, "all">
  readonly mime: string
  readonly size: string
  readonly source: string
  readonly capturedBy: string
  readonly capturedAt: string
  readonly sha256: string
  readonly meta: string
  readonly excerpt: string
  readonly recordHref: string
  readonly recordLabel: string
  readonly accent: IconTone
}

const SAMPLE_ASSETS: readonly LakeAsset[] = [
  {
    id: "lake/img/assay-north-01",
    title: "assay-certificate-lot-402.png",
    kind: "image",
    mime: "image/png",
    size: "1.4 MB",
    source: "ERPNext",
    capturedBy: "Assay Desk",
    capturedAt: "19 Oct 2026 · 09:42 UTC",
    sha256: "9b4f21c8e0a1d4...72f1",
    meta: "2048 × 1365 · OCR verified",
    excerpt: "Refinery assay photo attached to Lot 402 melt conversion (999.5 fineness, 294 g net).",
    recordHref: AppRoute.SourceRecord.href({ params: { concept: "canon.Holding", "*": "demo/holding/owner/north/gold" } }),
    recordLabel: "Holding · demo/holding/owner/north/gold",
    accent: "blue",
  },
  {
    id: "lake/pdf/invoice-shopify-1005",
    title: "supplier-invoice-2026-1005.pdf",
    kind: "pdf",
    mime: "application/pdf",
    size: "428 KB",
    source: "Shopify",
    capturedBy: "Ingest Worker",
    capturedAt: "19 Oct 2026 · 08:15 UTC",
    sha256: "3d8a90f4b211c8...09a4",
    meta: "3 pages · 14 extracted lines",
    excerpt: "Commercial invoice & customs manifest parsed into Order line commitments and Delivery observations.",
    recordHref: AppRoute.Sources.href(),
    recordLabel: "Sources · Order line",
    accent: "rose",
  },
  {
    id: "lake/vid/vault-weighing-19oct",
    title: "vault-scale-check-19oct.mp4",
    kind: "video",
    mime: "video/mp4",
    size: "18.6 MB",
    source: "ERPNext",
    capturedBy: "Vault Camera 2",
    capturedAt: "19 Oct 2026 · 07:58 UTC",
    sha256: "e17c55a20f94bb...c382",
    meta: "00:42 · 1080p · timestamped",
    excerpt: "Continuous scale verification clip captured at dispatch gate before custody handoff.",
    recordHref: AppRoute.SourceRecord.href({ params: { concept: "canon.Holding", "*": "demo/holding/owner/north/gold" } }),
    recordLabel: "Holding · north/gold",
    accent: "violet",
  },
  {
    id: "lake/txt/shopify-orders-delta",
    title: "shopify-orders-2026-10-19.ndjson",
    kind: "text",
    mime: "application/x-ndjson",
    size: "92 KB",
    source: "Shopify",
    capturedBy: "Connector Sync",
    capturedAt: "19 Oct 2026 · 06:00 UTC",
    sha256: "7a22d91ef403ab...51d0",
    meta: "148 rows · schema shopify-three/1",
    excerpt: "{\"order_id\":\"#1005\",\"line\":1,\"sku\":\"GOLD-24K\",\"qty_g\":200,\"status\":\"fulfilled\"}",
    recordHref: AppRoute.Sources.href(),
    recordLabel: "Sources · Shopify",
    accent: "green",
  },
  {
    id: "lake/img/packaging-scan-south",
    title: "parcel-seal-south-vault.webp",
    kind: "image",
    mime: "image/webp",
    size: "612 KB",
    source: "Odoo",
    capturedBy: "Receiving Scanner",
    capturedAt: "18 Oct 2026 · 17:20 UTC",
    sha256: "44b1e8c7a3109d...88e3",
    meta: "1600 × 1200 · barcode matched",
    excerpt: "Tamper-evident seal photograph matched against south vault intake receipt.",
    recordHref: AppRoute.Sources.href(),
    recordLabel: "Sources · Delivery",
    accent: "amber",
  },
  {
    id: "lake/pdf/monthly-reconciliation",
    title: "october-settlement-statement.pdf",
    kind: "pdf",
    mime: "application/pdf",
    size: "1.1 MB",
    source: "Stripe",
    capturedBy: "Treasury Sync",
    capturedAt: "18 Oct 2026 · 14:05 UTC",
    sha256: "8c09fe3a218d01...44c9",
    meta: "8 pages · reconciled",
    excerpt: "Payout & FX settlement statement linked to Settlement observation records.",
    recordHref: AppRoute.Metrics.href(),
    recordLabel: "Metrics · Yield by week",
    accent: "blue",
  },
]

const KIND_FILTERS: readonly { readonly value: LakeKind; readonly label: string; readonly icon: IconData }[] = [
  { value: "all", label: "All", icon: FolderOpen },
  { value: "image", label: "Images", icon: FileImage },
  { value: "pdf", label: "PDFs", icon: FileText },
  { value: "video", label: "Video", icon: Film },
  { value: "text", label: "Text & JSON", icon: FileCode2 },
]

const KIND_ICON: Readonly<Record<Exclude<LakeKind, "all">, IconData>> = {
  image: FileImage,
  pdf: FileText,
  video: Film,
  text: FileCode2,
}

const PREVIEW_BG: Readonly<Record<IconTone, string>> = {
  neutral: "bg-muted/60",
  blue: "bg-tone-blue/10",
  violet: "bg-tone-violet/10",
  green: "bg-tone-green/10",
  amber: "bg-tone-amber/10",
  rose: "bg-tone-red/10",
  teal: "bg-tone-teal/10",
}

const LakeMessage = UiSchema.TaggedEnum({
  PickedKind: { kind: LakeKind },
  PickedLayout: { layout: LakeLayout },
  UpdatedSearch: { text: Schema.String },
  OpenedAsset: { id: Schema.String },
  ClosedAsset: {},
  ClickedRetryWorkspace: {},
})

const AssetThumbnail = <M>(h: Html.H<M>, asset: LakeAsset) =>
  h.div.class("relative flex aspect-[16/10] w-full flex-col justify-between overflow-hidden border-b border-line/70 p-3.5", PREVIEW_BG[asset.accent]).children(
    h.div.class("flex items-center justify-between gap-2").children(
      IconBadge(h, KIND_ICON[asset.kind], asset.accent, "sm"),
      Badge(h).children(asset.kind === "text" ? "JSON" : asset.kind === "pdf" ? "PDF" : asset.kind === "video" ? "MP4" : "IMG"),
    ),
    asset.kind === "text"
      ? h.pre.class("overflow-hidden rounded-lg border border-line/60 bg-card/85 p-2 font-mono text-meta text-muted-foreground").children(asset.excerpt)
      : h.div.class("flex flex-col gap-1.5").children(
          h.div.class("h-1.5 w-2/3 rounded-full bg-foreground/12"),
          h.div.class("h-1.5 w-1/2 rounded-full bg-foreground/8"),
        ),
    h.div.class("flex items-center justify-between gap-2 text-meta text-muted-foreground").children(
      h.span.class("truncate").children(asset.meta),
      h.span.class("shrink-0 tabular-nums").children(asset.size),
    ),
  )

export const LakePageNoDeps = Html.component({
  name: "LakePage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({
    kind: LakeKind,
    layout: LakeLayout,
    search: Schema.String,
    selected: Schema.NullOr(Schema.String),
  }),
  message: LakeMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
  },
}).make({
  init: () => ({ kind: "all", layout: "grid", search: "", selected: null }),
  update: ($, message) =>
    LakeMessage.match(message, {
      PickedKind: ({ kind }) => $.evolve({ kind }),
      PickedLayout: ({ layout }) => $.evolve({ layout }),
      UpdatedSearch: ({ text }) => $.evolve({ search: text }),
      OpenedAsset: ({ id }) => $.evolve({ selected: id }),
      ClosedAsset: () => $.evolve({ selected: null }),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
    }),
  head: () => [Head.title("Lake")],
  view: (h, model) => {
    const query = model.search.trim().toLowerCase()
    const filtered = SAMPLE_ASSETS.filter(
      (asset) =>
        (model.kind === "all" || asset.kind === model.kind) &&
        (query === "" || `${asset.title} ${asset.source} ${asset.mime} ${asset.excerpt}`.toLowerCase().includes(query)),
    )
    const active = model.selected === null ? undefined : SAMPLE_ASSETS.find((asset) => asset.id === model.selected)
    return h.section.attr("data-page", "lake").class("flex flex-col gap-5").children(
      ReadView(h, h.queries.workspace, {
        label: "Reading raw lake assets",
        onRetry: LakeMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace) => [
          PageHeader(h, {
            title: "Lake",
            description: "Raw images, PDFs, videos, and payloads captured from connected systems and uploads, each pinned by content hash and linked to the records it feeds.",
            meta: [
              Badge(h, "info").children(workspace._tag === "Recorded" ? "Recorded lake" : "Live lake"),
              h.span.class("text-meta text-muted-foreground tabular-nums").children(`${filtered.length} files`),
            ],
          }),
          h.div.class("flex flex-wrap items-center gap-2").children(
            h.div.attr("role", "group").attr("aria-label", "Filter by file type").class("flex flex-wrap items-center gap-1.5").children(
              KIND_FILTERS.map((filter) =>
                Button(h, {
                  onPress: LakeMessage.PickedKind({ kind: filter.value }),
                  size: "xs",
                  variant: model.kind === filter.value ? "primary" : "outline",
                })
                  .key(filter.value)
                  .children(Icon(h, filter.icon, { class: "size-3.5" }), filter.label),
              ),
            ),
            h.div.class("ms-auto flex items-center gap-2").children(
              h.label.class("relative block w-52 max-sm:w-full").children(
                h.span.class("sr-only").children("Filter lake assets"),
                Icon(h, Search, { class: "pointer-events-none absolute start-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" }),
                h.input
                  .attr("type", "search")
                  .attr("placeholder", "Search files, MIME, source")
                  .class("h-8 w-full rounded-full border border-input bg-card ps-8 pe-3 text-meta outline-none placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-ring")
                  .value(model.search)
                  .on("input", ({ value }) => LakeMessage.UpdatedSearch({ text: value })),
              ),
              h.div.class("inline-flex items-center rounded-full border border-input bg-card p-0.5").children(
                Button(h, { onPress: LakeMessage.PickedLayout({ layout: "grid" }), size: "xs", variant: model.layout === "grid" ? "primary" : "ghost" })
                  .attr("aria-label", "Grid view")
                  .children(Icon(h, LayoutGrid, { class: "size-3.5" })),
                Button(h, { onPress: LakeMessage.PickedLayout({ layout: "list" }), size: "xs", variant: model.layout === "list" ? "primary" : "ghost" })
                  .attr("aria-label", "List view")
                  .children(Icon(h, List, { class: "size-3.5" })),
              ),
            ),
          ),
          filtered.length === 0
            ? h.div.class("rounded-2xl border border-(--panel-border) bg-card").children(
                EmptyState(h, { icon: FolderOpen, title: "No lake assets match", description: "Try clearing the file type filter or search term." }),
              )
            : model.layout === "grid"
              ? h.div.class("grid gap-3 sm:grid-cols-2 lg:grid-cols-3").children(
                  filtered.map((asset) =>
                    h.button
                      .key(asset.id)
                      .attr("type", "button")
                      .on("click", LakeMessage.OpenedAsset({ id: asset.id }))
                      .class("group flex flex-col overflow-hidden rounded-2xl border border-(--panel-border) bg-card text-start shadow-(--panel-shadow) outline-none transition-colors hover:border-input focus-visible:outline-2 focus-visible:outline-ring")
                      .children(
                        AssetThumbnail(h, asset),
                        h.div.class("flex flex-col gap-2 p-3.5").children(
                          h.div.class("flex items-center gap-2").children(
                            BrandIcon(h, asset.source, { size: 18 }),
                            h.span.class("min-w-0 flex-1 truncate text-body text-foreground").children(asset.title),
                          ),
                          h.div.class("flex items-center justify-between gap-2 text-meta text-muted-foreground").children(
                            h.span.class("inline-flex items-center gap-1.5 truncate").children(SeedAvatar(h, asset.capturedBy, { size: 18 }), asset.capturedBy),
                            h.span.class("shrink-0").children(asset.source),
                          ),
                        ),
                      ),
                  ),
                )
              : h.div.class("divide-y divide-line overflow-hidden rounded-2xl border border-(--panel-border) bg-card shadow-(--panel-shadow)").children(
                  filtered.map((asset) =>
                    h.button
                      .key(asset.id)
                      .attr("type", "button")
                      .on("click", LakeMessage.OpenedAsset({ id: asset.id }))
                      .class("flex w-full items-center gap-3 px-4 py-3 text-start outline-none transition-colors hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-ring")
                      .children(
                        IconBadge(h, KIND_ICON[asset.kind], asset.accent, "sm"),
                        BrandIcon(h, asset.source, { size: 18 }),
                        h.span.class("min-w-0 flex-1 truncate text-body text-foreground").children(asset.title),
                        h.span.class("hidden text-meta text-muted-foreground sm:inline").children(asset.meta),
                        h.span.class("inline-flex items-center gap-1.5 text-meta text-muted-foreground").children(SeedAvatar(h, asset.capturedBy, { size: 18 }), asset.capturedBy),
                        h.span.class("shrink-0 text-meta text-muted-foreground tabular-nums").children(asset.size),
                      ),
                  ),
                ),
          Drawer(h, {
            key: "lake-detail",
            open: active !== undefined,
            title: active?.title ?? "Asset",
            onRequestOpen: active === undefined ? LakeMessage.ClosedAsset() : LakeMessage.OpenedAsset({ id: active.id }),
            onRequestClose: LakeMessage.ClosedAsset(),
            children: active === undefined
              ? []
              : [
                  h.div.class("flex flex-col gap-4").children(
                    h.div.class("overflow-hidden rounded-2xl border border-line").children(AssetThumbnail(h, active)),
                    h.p.class("text-body text-pretty text-foreground").children(active.excerpt),
                    h.dl.class("divide-y divide-line rounded-xl border border-line bg-card px-3.5 text-meta").children(
                      h.div.class("flex items-center justify-between gap-3 py-2.5").children(
                        h.dt.class("text-muted-foreground").children("Source"),
                        h.dd.class("inline-flex items-center gap-1.5 text-foreground").children(BrandIcon(h, active.source, { size: 16 }), active.source),
                      ),
                      h.div.class("flex items-center justify-between gap-3 py-2.5").children(
                        h.dt.class("text-muted-foreground").children("Captured by"),
                        h.dd.class("inline-flex items-center gap-1.5 text-foreground").children(SeedAvatar(h, active.capturedBy, { size: 18 }), active.capturedBy),
                      ),
                      h.div.class("flex items-center justify-between gap-3 py-2.5").children(
                        h.dt.class("text-muted-foreground").children("MIME & size"),
                        h.dd.class("font-mono text-foreground").children(`${active.mime} · ${active.size}`),
                      ),
                      h.div.class("flex items-center justify-between gap-3 py-2.5").children(
                        h.dt.class("text-muted-foreground").children("SHA-256"),
                        h.dd.class("font-mono text-foreground").children(active.sha256),
                      ),
                      h.div.class("flex items-center justify-between gap-3 py-2.5").children(
                        h.dt.class("text-muted-foreground").children("Captured"),
                        h.dd.class("text-foreground").children(active.capturedAt),
                      ),
                    ),
                    h.div.class("flex items-center justify-between gap-2 pt-1").children(
                      StatusChip(h, "success").children("Content-pinned"),
                      LinkButton(h, { href: active.recordHref, variant: "primary", size: "sm" }).children(
                        active.recordLabel,
                        Icon(h, ArrowUpRight, { class: "size-3.5" }),
                      ),
                    ),
                  ),
                ],
          }),
        ],
      }),
    )
  },
})

export const LakePage = LakePageNoDeps.pipe(Component.provide([GetWorkspace.layer, RetryWorkspace.layer]))
