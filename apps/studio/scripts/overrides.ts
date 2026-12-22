import { checkReason } from "../exact/screens.ts"

export const baseAccent = "norn"

export const screens = {
  WorkSpace: "records, lists and inbox", ObjectRecords: "records", InstalledViews: "report", SavedDashboards: "dashboard", DashboardContent: "dashboard",
  WorkspaceFrame: "shell", FrameMain: "shell", FrameRail: "shell", FrameOverview: "shell", FrameSpaces: "shell", RailFind: "shell", ReviewQuickFind: "shell",
  OrgTrigger: "shell", OrganizationSwitcher: "shell", ShellLinks: "shell", ShellBoot: "shell", ShellState: "shell", AccountEntry: "shell", WorkspacePicker: "shell",
  Preferences: "shell", Title: "shell", SkeletonPage: "loading", PageNotice: "state", ActionRefusal: "state", DashboardsEmpty: "state",
} as const satisfies Readonly<Record<string, string>>

export type StyleOption = "border-radius" | "font-size" | "font-weight" | "font-family" | "line-height" | "box-shadow" | "color" | "background-color" | "border-color"
export type StyleOverride = { kind: "override"; screen: `${string}.contract`; part: string; option: StyleOption; value: string; reason: string }
export type CustomScreen = { kind: "custom"; screen: string; reason: string }
export type Declaration = StyleOverride | CustomScreen

export function override(entry: Omit<StyleOverride, "kind">): StyleOverride {
  checkReason(entry.reason)
  return { kind: "override", ...entry }
}

export function custom(entry: Omit<CustomScreen, "kind">): CustomScreen {
  checkReason(entry.reason)
  if (Object.hasOwn(screens, entry.screen)) throw Error("A shared screen is not custom")
  return { kind: "custom", ...entry }
}

const declared: readonly Declaration[] = [
  custom({ screen: "Designer", reason: "Editor for an app's own definition; a tool, not a business screen" }),
  custom({ screen: "ObjectSpace", reason: "Editor and map for object types; a tool, not a business screen" }),
  custom({ screen: "Automation", reason: "Editor for workflows and their runs; a tool, not a business screen" }),
  custom({ screen: "Connectors", reason: "Set-up of outside accounts; a tool, not a business screen" }),
  custom({ screen: "Studio", reason: "Editor for imported data and its mapping; a tool, not a business screen" }),
  custom({ screen: "OrderInbox", reason: "Sample order list, kept until the generated list covers purchasing" }),
  custom({ screen: "OrderDetail", reason: "Sample order record, kept until the generated record covers purchasing" }),
  custom({ screen: "Operations", reason: "Sample overview, kept until the generated dashboard covers its figures" }),
  custom({ screen: "CashDesk", reason: "Sample till page, kept until the generated cash count covers it" }),
  override({ screen: "grid.contract", part: "GridValue", option: "box-shadow", value: '(active ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "GridValue", option: "box-shadow", value: '(active or selected ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "GridLight", option: "box-shadow", value: '(active ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "GridLine", option: "box-shadow", value: '(active >= 0 ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "GridLine", option: "box-shadow", value: '(active == 0 ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "GridLine", option: "box-shadow", value: '(active == i + 1 ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "Grid", option: "box-shadow", value: '(marked and !placed ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
  override({ screen: "grid.contract", part: "Grid", option: "box-shadow", value: '(marked and row == -1 and col == i ? "inset 0 0 0 2px rail.focus" : "none")', reason: "Ring on the current cell; the grid holds focus, so no focus style reaches the cell" }),
]
export default declared

export const offered = {
  LimitBar: "Record figure; the generated record detail takes it next",
  PartsBar: "Record figure; the generated record detail takes it next",
  TrendLine: "Record figure; the generated record detail takes it next",
  TwoMarks: "Record figure; the generated record detail takes it next",
  DateLine: "Record figure; the generated record detail takes it next",
  FigureValue: "Record figure; the generated record detail takes it next",
  FigureMark: "Record figure; the generated record detail takes it next",
  Timeline: "Shared time line; Activity and record history take it next",
  TimelineHead: "Shared time line; Activity and record history take it next",
  TimelineItem: "Shared time line; Activity and record history take it next",
  TimelineBody: "Shared time line; Activity and record history take it next",
  TimelinePlain: "Shared time line; Activity and record history take it next",
  TimelineNode: "Shared time line; Activity and record history take it next",
  ActivityStrip: "Shared time line; Activity and record history take it next",
  RailSwitcher: "Shell part for another app's own root, used by the second-root fixture",
  RailSection: "Shell part for another app's own root, used by the second-root fixture",
} as const satisfies Readonly<Record<string, string>>
