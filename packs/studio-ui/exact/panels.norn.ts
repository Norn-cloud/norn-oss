import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const panelDesigner = Norn.access(studio, { id: "panels_author", roles: ["designer"] })

const Option = T.record({
  id: T.enum(["light", "dark", "system", "auto", "sky", "iris", "mint", "honey", "en", "ar"]),
  label: T.enum(["Light", "Dark", "System", "Auto", "Sky", "Iris", "Mint", "Honey", "English", "العربية"]),
})

const Group = T.record({
  id: T.enum(["appearance", "tint", "language"]),
  title: T.enum(["Appearance", "Sidebar color", "Language"]),
  options: T.list(Option, { maxLen: 5 }),
})

export const Panels = Norn.object(studio, {
  name: "Panels",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    groups: T.list(Group, { maxLen: 3 }),
  },
  invariants: {
    section_order: change => E.eq(E.fold(change.groups, E.int(0), (position, group) =>
      position === 0 && group.id === "appearance" ? E.int(1)
        : position === 1 && group.id === "tint" ? E.int(2)
          : position === 2 && group.id === "language" ? E.int(3) : E.int(-1)), 3),
    section_count: change => E.eq(E.len(change.groups), 3),
    appearance_choices: change => E.fold(change.groups, E.bool(false), (valid, group) =>
      valid || (group.id === "appearance" && group.title === "Appearance" && E.eq(E.len(group.options), 3) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "light" && option.label === "Light" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "dark" && option.label === "Dark" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "system" && option.label === "System" ? 1 : 0)), 1))),
    tint_choices: change => E.fold(change.groups, E.bool(false), (valid, group) =>
      valid || (group.id === "tint" && group.title === "Sidebar color" && E.eq(E.len(group.options), 5) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "auto" && option.label === "Auto" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "sky" && option.label === "Sky" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "iris" && option.label === "Iris" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "mint" && option.label === "Mint" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "honey" && option.label === "Honey" ? 1 : 0)), 1))),
    language_choices: change => E.fold(change.groups, E.bool(false), (valid, group) =>
      valid || (group.id === "language" && group.title === "Language" && E.eq(E.len(group.options), 2) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "en" && option.label === "English" ? 1 : 0)), 1) &&
        E.eq(E.fold(group.options, 0, (n, option) => n + (option.id === "ar" && option.label === "العربية" ? 1 : 0)), 1))),
  },
})

export const configurePanels = Norn.action(studio, {
  access: "studio.panels_author",
  id: "configure_panels",
  produces: { change: Panels },
  input: { id: Panels.properties.id, groups: Panels.properties.groups },
  decide: ctx => ({ write: { change: {
    id: ctx.input.id, code: "panels", label: "Panel controls",
    groups: ctx.input.groups,
  } } }),
})
