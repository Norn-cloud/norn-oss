import { Component, Head, Router, UiSchema } from "@effect/ui"
import { Html, HtmlHead } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"

import { scopeOf, type Scope } from "#domain/Account"
import { GetSession, RetrySession } from "#queries/Session"
import { Button, ReadWaiting, Toaster } from "#ui"
import { CanvasPage } from "./pages/canvas/CanvasPage.ts"
import { CasesPage } from "./pages/learning/CasesPage.ts"
import { ConnectionsPage } from "./pages/connections/ConnectionsPage.ts"
import { DecisionsPage } from "./pages/decisions/DecisionsPage.ts"
import { EpisodePage } from "./pages/learning/EpisodePage.ts"
import { EpisodesPage } from "./pages/learning/EpisodesPage.ts"
import { ImportsPage } from "./pages/imports/ImportsPage.ts"
import { MarkingsPage } from "./pages/markings/MarkingsPage.ts"
import { MetricBuildPage } from "./pages/metrics/MetricBuildPage.ts"
import { MetricNewPage } from "./pages/metrics/new/MetricNewPage.ts"
import { MetricPage } from "./pages/metrics/MetricPage.ts"
import { MetricsPage } from "./pages/metrics/MetricsPage.ts"
import { MisfitPage } from "./pages/learning/MisfitPage.ts"
import { ProposalPage } from "./pages/learning/ProposalPage.ts"
import { ProposalsPage } from "./pages/learning/ProposalsPage.ts"
import { RecordsPage } from "./pages/objects/RecordsPage.ts"
import { RunPage } from "./pages/runs/RunPage.ts"
import { SemanticMapPage } from "./pages/map/SemanticMapPage.ts"
import { SourceConceptPage } from "./pages/sources/SourceConceptPage.ts"
import { SourceRecordPage } from "./pages/sources/SourceRecordPage.ts"
import { SourcesPage } from "./pages/sources/SourcesPage.ts"
import { TransformPage } from "./pages/transforms/TransformPage.ts"
import { TransformsPage } from "./pages/transforms/TransformsPage.ts"
import { WorkflowsPage } from "./pages/workflows/WorkflowsPage.ts"
import { DashboardsPage } from "./pages/dashboards/DashboardsPage.ts"
import { DashboardEditPage } from "./pages/dashboards/edit/DashboardEditPage.ts"
import { DashboardNewPage } from "./pages/dashboards/new/DashboardNewPage.ts"
import { HomePage } from "./pages/HomePage.ts"
import { Rebuilding } from "./pages/Rebuilding.ts"
import { RulesPage } from "./pages/rules/RulesPage.ts"
import { SignInPage } from "./pages/SignInPage.ts"
import { AppRoute } from "./routes.ts"
import { Shell, ShellLayers } from "./shell/Shell.ts"

export const AppMessage = UiSchema.TaggedEnum({
  ChangedRoute: { route: AppRoute },
  ClickedRetrySession: {},
})

const pageFor = <M>(h: Html.H<M>, route: AppRoute, scope: Scope | null) =>
  AppRoute.match(route, {
    Home: () => HomePage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Rules: (rules) => RulesPage(h, { key: AppRoute.printPath(route), props: { scope, route: rules } }),
    Sources: () => SourcesPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    SourceConcept: ({ params }) => SourceConceptPage(h, { key: AppRoute.printPath(route), props: { scope, concept: params.concept } }),
    SourceRecord: (record) =>
      record.params["*"] === ""
        ? SourceConceptPage(h, { key: AppRoute.printPath(route), props: { scope, concept: record.params.concept } })
        : SourceRecordPage(h, { key: AppRoute.printPath(route), props: { scope, route: record } }),
    ObjectTypes: () => SourcesPage(h, { key: "/objects", props: { scope, view: "objects" } }),
    Records: (records) => RecordsPage(h, { key: `/objects/${records.params.type}`, props: { scope, route: records } }),
    Transforms: () => TransformsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Transform: (transform) => TransformPage(h, { key: AppRoute.printPath(route), props: { scope, route: transform } }),
    Decisions: (decisions) => DecisionsPage(h, { key: "decisions", props: { scope, route: decisions } }),
    Imports: () => ImportsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Run: ({ params }) => RunPage(h, { key: params.id, props: { scope, id: params.id } }),
    LearningEpisodes: () => EpisodesPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Episode: ({ params }) => EpisodePage(h, { key: AppRoute.printPath(route), props: { scope, id: params.id } }),
    LearningCases: () => CasesPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    LearningMisfit: () => MisfitPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    LearningProposals: () => ProposalsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    LearningProposal: ({ params }) => ProposalPage(h, { key: AppRoute.printPath(route), props: { scope, id: params.id } }),
    Metrics: () => MetricsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    MetricNew: () => MetricNewPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    MetricBuild: () => MetricBuildPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Metric: (metric) => MetricPage(h, { key: AppRoute.printPath(route), props: { scope, name: metric.params.name } }),
    Dashboards: () => DashboardsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    DashboardNew: () => DashboardNewPage(h, { key: AppRoute.printPath(route), props: { scope, id: null } }),
    Dashboard: (route) => DashboardEditPage(h, { key: AppRoute.printPath(route), props: { scope, id: route.params.id, readOnly: true } }),
    DashboardEdit: (route) => DashboardEditPage(h, { key: AppRoute.printPath(route), props: { scope, id: route.params.id } }),
    Views: () => Rebuilding(h, "Views"),
    ViewNew: () => Rebuilding(h, "New view"),
    View: () => Rebuilding(h, "This view"),
    ViewEdit: () => Rebuilding(h, "View editor"),
    Workflows: () => WorkflowsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Lab: () => Rebuilding(h, "Data lab"),
    ModelGraph: () => SourcesPage(h, { key: "/model", props: { scope, view: "graph" } }),
    SemanticMap: () => SemanticMapPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Canvas: () => CanvasPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Markings: () => MarkingsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    Connections: () => ConnectionsPage(h, { key: AppRoute.printPath(route), props: { scope } }),
    NotFound: () => Rebuilding(h, "This address"),
  })

export const AppNoDeps = Html.component({
  name: "App",
  props: Schema.Struct({ route: AppRoute }),
  model: Schema.Struct({ route: AppRoute }),
  message: AppMessage,
  queries: { session: { query: GetSession, args: () => ({}) } },
}).make({
  init: ($) => ({ route: $.props.route }),
  update: ($, message) =>
    AppMessage.match(message, {
      ChangedRoute: ({ route }) => $.evolve({ route }),
      ClickedRetrySession: () => $.run(RetrySession.make()),
    }),
  subscriptions: ({ model }) => [Router.subscription(AppRoute, model.route, (route) => AppMessage.ChangedRoute({ route }))],
  head: () => [Head.titleTemplate((title) => `${title} · Norn Studio`), HtmlHead.lang("en")],
  view: (h, model) =>
    Toaster(h, [
      AsyncResult.match(h.queries.session, {
        onInitial: () => h.main.class("mx-auto flex min-h-svh max-w-xl flex-col justify-center p-8").children(ReadWaiting(h, "Opening Studio", "lines")),
        onFailure: () =>
          h.main.class("flex min-h-svh flex-col items-center justify-center gap-3 p-8 text-muted-foreground").children(
            h.p.children("Studio could not reach its server."),
            Button(h, { onPress: AppMessage.ClickedRetrySession() }).children("Try again"),
          ),
        onSuccess: ({ value: session }) =>
          session._tag === "SignedOut"
            ? SignInPage(h, {})
            : Shell(h, {
                key: session.account.user.id,
                props: { page: model.route._tag, account: session.account },
                slots: { page: [pageFor(h, model.route, scopeOf(session.account))] },
              }),
      }),
    ]),
})

export const App = AppNoDeps.pipe(Component.provide([GetSession.layer, RetrySession.layer, ...ShellLayers]))
