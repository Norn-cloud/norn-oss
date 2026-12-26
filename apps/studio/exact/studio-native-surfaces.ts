export type NativeSurface = {
  title: string
  components: readonly string[]
  modules: readonly string[]
  routes: readonly string[]
  tools: readonly string[]
  evidence: readonly string[]
}

export const nativeSurfaces = {
  ontology: {
    title: "Ontology graph",
    components: ["app-ontology.contract#ObjectSpace", "app-ontology.contract#OntologyMap", "app-ontology.contract#TypeRelationships"],
    modules: ["ontology.ts"],
    routes: ["ontology"],
    tools: ["model", "vocabulary"],
    evidence: ["ontology-surface", "graph-inspect", "type-diagram"],
  },
  mappings: {
    title: "Mappings and pipelines",
    components: ["app-automation.contract#MappingPipeline", "app-ontology.contract#TypeMappings", "app-connectors.contract#Connectors", "app-data.contract#Studio"],
    modules: ["pipeline.ts", "connectors.ts"],
    routes: ["datasets", "mappings", "lineage", "connectors"],
    tools: ["data", "feeds"],
    evidence: ["mapping-pipelines", "mapping-detail", "mapping-weave", "connectors-title"],
  },
  workflows: {
    title: "Visual workflows",
    components: ["app-automation.contract#Automation", "flow.contract#FlowCanvas", "flow.contract#FlowDiagram"],
    modules: ["automation.ts", "flow-graph.ts"],
    routes: ["flows"],
    tools: ["workflow", "scenarios"],
    evidence: ["automation-view", "flow-canvas", "flow-expand"],
  },
  rules: {
    title: "Rule and decision editor",
    components: ["designer.contract#Designer", "decision.contract#DecisionTable", "expression.contract#ExpressionDrawer", "app-records.contract#FieldRules"],
    modules: ["expression.ts"],
    routes: [],
    tools: ["rules", "decisions"],
    evidence: ["studio-editor", "decision-outcome", "decision-checks", "trace-rule"],
  },
  analytics: {
    title: "Data and analytics",
    components: ["app-dashboards.contract#SavedDashboards", "app-automation.contract#LocalWhatIf", "app-records.contract#RecordExplorer", "goals.contract#GoalBoard"],
    modules: ["dashboard.ts", "goals.ts"],
    routes: ["saved"],
    tools: ["views"],
    evidence: ["saved-dashboards", "local-what-if", "record-count", "goal-board"],
  },
  security: {
    title: "Security and permissions",
    components: ["permissions.contract#AccessMatrixView", "permissions.contract#DirectDuties"],
    modules: ["access-matrix.ts"],
    routes: [],
    tools: ["people", "grants", "groups", "roles"],
    evidence: ["access-matrix", "access-filter", "duty-grid"],
  },
} as const satisfies Record<string, NativeSurface>

export type NativeSurfaceId = keyof typeof nativeSurfaces
export const nativeSurfaceIds = Object.keys(nativeSurfaces) as NativeSurfaceId[]
