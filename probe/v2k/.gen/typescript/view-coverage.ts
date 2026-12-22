import { renderedKinds } from "./installed-views.ts"

export const viewSurfaceCoverage: { surface: string; covers: string[] }[] = [
  { surface: "ViewMetricStrip", covers: ["widget:metrics", "view:default-metrics"] },
  { surface: "ViewChart", covers: ["widget:chart", "view:default-chart"] },
  { surface: "ViewTable", covers: ["view:default-table", ...renderedKinds.map(kind => "column:" + kind)] },
  { surface: "ViewSchedule", covers: ["widget:calendar", "widget:roster", "widget:timeline"] },
  { surface: "ViewGallery", covers: ["widget:gallery"] },
]
