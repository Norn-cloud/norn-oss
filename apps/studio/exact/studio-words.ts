import { behaviorText } from "./behavior-locale.ts"
import type { StudioPanel } from "./studio-view.ts"

export function fieldWords(text: string, locale: string): string {
  const whole = behaviorText(text, locale)
  return whole === text ? text.split(" · ").map(part => behaviorText(part, locale)).join(" · ") : whole
}

export function spokenFields<Panel extends Pick<StudioPanel, "section" | "app" | "title" | "caption" | "group" | "heading" | "description" | "item" | "rows" | "fields" | "controls" | "notes">>(panel: Panel, locale: string): Panel {
  if (panel.section !== "model" || !panel.app || !locale.startsWith("ar")) return panel
  const say = (text: string) => fieldWords(text, locale), currencies = new Intl.DisplayNames([locale, "en"], { type: "currency" })
  return { ...panel, title: say(panel.title), caption: say(panel.caption), group: say(panel.group),
    heading: panel.item === "+" ? say(panel.heading) : panel.heading, description: say(panel.description),
    rows: panel.rows.map(row => ({ ...row, label: row.id === "+" ? say(row.label) : row.label, detail: say(row.detail), tag: say(row.tag) })),
    fields: panel.fields.map(field => ({ ...field, label: say(field.label), hint: say(field.hint), options: field.key === "target" ? field.options
      : field.options.map(option => ({ ...option, label: field.key === "currency" && option.id ? option.id + " · " + (currencies.of(option.id) ?? option.id) : say(option.label) })) })),
    controls: panel.controls.map(control => ({ ...control, label: say(control.label) })), notes: panel.notes.map(say) }
}
