import { Component } from "@effect/ui"

import { DashboardEditorScreen } from "../../../features/dashboards/DashboardEditorScreen.ts"
import { DashboardLayers } from "../../../features/dashboards/Layers.ts"

export const DashboardEditPage = DashboardEditorScreen.pipe(Component.provide(DashboardLayers))
