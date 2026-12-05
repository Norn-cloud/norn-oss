import type { Screen } from "./screen.ts"
import { VIEW_NODE } from "./screen.ts"

export interface WidgetOptions {
  readonly widgetId: string
  readonly namespace: string
  readonly version: string
  readonly label: string
  readonly scope: { readonly orgId: string; readonly environmentId: string }
}

export function widgetArtifact(screen: Screen<string, unknown>, options: WidgetOptions) {
  const bindings = Object.entries(screen.calls)
  return {
    irVersion: "0.1",
    artifactId: options.widgetId,
    kind: "widget",
    namespace: options.namespace,
    name: options.widgetId,
    version: options.version,
    lifecycle: "draft",
    scope: options.scope,
    dependencies: bindings.map(([, call]) => ({ artifactId: `${call.actionId}.action`, kind: "action", version: call.version, required: true })),
    provenance: { source: "authoring_sdk" },
    payload: {
      widgetVersion: "0.1",
      widgetId: options.widgetId,
      dataDependencies: [],
      viewStates: [{ stateId: "ready", kind: "ready" }],
      actionBindings: [],
      permissions: [],
      ux: {
        uxVersion: "0.1",
        catalog: [
          {
            entryId: screen.name,
            label: { en: options.label },
            trust: "contract_checked",
            framework: "effect-ui",
            events: screen.events.map(({ eventId, payload }) => ({ eventId, ...(payload.length > 0 ? { payload } : {}) })),
          },
        ],
        pages: [
          {
            pageId: screen.name,
            name: options.label,
            contextParams: [],
            root: { nodeId: VIEW_NODE, semanticId: VIEW_NODE, component: { kind: "catalog", entry: { entryId: screen.name } }, children: [] },
            machine: screen.machine,
          },
        ],
        dataBindings: [],
        fields: [],
        forms: [],
        navigationItems: [],
        overrides: [],
        actionBindings: bindings.map(([bindingId, call]) => ({
          bindingId,
          action: { id: `${call.actionId}.action`, version: call.version },
          inputMapping: {},
          inputs: {},
          requiredCapability: call.capability,
        })),
        actionPlacements: [],
      },
    },
  }
}
