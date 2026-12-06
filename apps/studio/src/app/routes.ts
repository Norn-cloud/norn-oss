import { Route } from "@effect/ui"
import { Schema } from "effect"

const id = { id: Schema.String }

export const RulesView = Schema.Literal("held")

export const RecordsTab = Schema.Literals(["records", "profile", "quarantine", "rules"])
export type RecordsTab = typeof RecordsTab.Type

export const AppRoute = Route.union(
  {
    Home: Route.make("/"),
    Sources: Route.make("/sources"),
    SourceConcept: Route.make("/sources/:concept", { params: { concept: Schema.String } }),
    SourceRecord: Route.make("/sources/:concept/*", { params: { concept: Schema.String } }),
    ObjectTypes: Route.make("/objects"),
    Records: Route.make("/objects/:type", { params: { type: Schema.String }, search: { tab: Schema.optional(RecordsTab), population: Schema.optional(Schema.String) } }),
    Transforms: Route.make("/transforms"),
    Transform: Route.make("/transforms/:id", { params: id }),
    Decisions: Route.make("/decisions", { search: { open: Schema.optional(Schema.String) } }),
    Imports: Route.make("/imports"),
    Run: Route.make("/runs/:id", { params: id }),
    LearningEpisodes: Route.make("/learning/episodes"),
    Episode: Route.make("/episodes/:id", { params: id }),
    LearningCases: Route.make("/learning/cases"),
    LearningMisfit: Route.make("/learning/misfit"),
    LearningProposals: Route.make("/learning/proposals"),
    LearningProposal: Route.make("/learning/proposals/:id", { params: id }),
    Metrics: Route.make("/metrics"),
    MetricNew: Route.make("/metrics/new"),
    MetricBuild: Route.make("/metrics/build"),
    Metric: Route.make("/metrics/:name", { params: { name: Schema.String } }),
    Dashboards: Route.make("/dashboards"),
    DashboardNew: Route.make("/dashboards/new"),
    Dashboard: Route.make("/dashboards/:id", { params: id }),
    DashboardEdit: Route.make("/dashboards/:id/edit", { params: id }),
    Views: Route.make("/views"),
    ViewNew: Route.make("/views/new"),
    View: Route.make("/views/:id", { params: id }),
    ViewEdit: Route.make("/views/:id/edit", { params: id }),
    Workflows: Route.make("/workflows"),
    Lake: Route.make("/lake"),
    Lab: Route.make("/lab"),
    ModelGraph: Route.make("/model"),
    SemanticMap: Route.make("/map"),
    Canvas: Route.make("/canvas"),
    Rules: Route.make("/rules", { search: { view: Schema.optional(RulesView) } }),
    Markings: Route.make("/markings"),
    Connections: Route.make("/connections"),
    OAuthSignIn: Route.make("/oauth/sign-in"),
    OAuthConsent: Route.make("/oauth/consent"),
    NotFound: Route.make("/*"),
  },
  Route.redirect("/questions", () => ({ _tag: "Metrics", params: {}, search: {} })),
  Route.redirect("/questions/new", () => ({ _tag: "MetricNew", params: {}, search: {} })),
  Route.redirect("/questions/build", () => ({ _tag: "MetricBuild", params: {}, search: {} })),
  Route.redirect("/questions/:name", ({ name }) => ({ _tag: "Metric", params: { name }, search: {} })),
  Route.redirect("/guarantees", (_, search) => ({ _tag: "Rules", params: {}, search: search["view"] === "held" ? { view: "held" } : {} })),
)
export type AppRoute = typeof AppRoute.Type
export type PageTag = AppRoute["_tag"]
