import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const controlAuthor = Norn.access(studio, { id: "control_author", roles: ["designer"] })

export const SegmentStyle = Norn.object(studio, {
  name: "SegmentStyle",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    outer: T.int({ lo: 1, hi: 2048 }),
    inner: T.int({ lo: 1, hi: 2048 }),
    inset: T.int({ lo: 1, hi: 32 }),
    desktop: T.int({ lo: 1, hi: 128 }),
    compact: T.int({ lo: 1, hi: 128 }),
  },
  invariants: {
    concentric_corners: s => E.eq(s.outer, E.add(s.inner, s.inset)),
    uncompressed_corners: s => E.and(E.le(E.add(s.inner, s.inner), s.desktop), E.le(E.add(s.inner, s.inner), s.compact)),
    desktop_target: s => E.ge(s.desktop, 32),
    compact_target: s => E.ge(s.compact, 44),
  },
})

export const configureSegments = Norn.action(studio, {
  access: "studio.control_author",
  id: "configure_segments",
  produces: { change: SegmentStyle },
  input: {
    id: SegmentStyle.properties.id,
    outer: SegmentStyle.properties.outer,
    inner: SegmentStyle.properties.inner,
    inset: SegmentStyle.properties.inset,
    desktop: SegmentStyle.properties.desktop,
    compact: SegmentStyle.properties.compact,
  },
  decide: ctx => ({
    write: { change: {
      id: ctx.input.id, code: "segments", label: "Segmented controls",
      outer: ctx.input.outer, inner: ctx.input.inner, inset: ctx.input.inset,
      desktop: ctx.input.desktop, compact: ctx.input.compact,
    } },
  }),
})

export const ControlObservation = Norn.object(studio, {
  name: "ControlObservation",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    purpose: T.enum(["panel", "choice"]),
    role: T.enum(["tab", "radio"]),
    requested: T.text({ maxBytes: 128 }),
    selected: T.text({ maxBytes: 128 }),
    displayed: T.text({ maxBytes: 128 }),
    subject: T.text({ maxBytes: 256 }),
    displayed_subject: T.text({ maxBytes: 256 }),
    before: T.text({ maxBytes: 64 }),
    after: T.text({ maxBytes: 64 }),
    selected_count: T.int({ lo: 0, hi: 6 }),
    targets: T.int({ lo: 1, hi: 6 }),
    reachable: T.int({ lo: 0, hi: 6 }),
    rows: T.int({ lo: 1, hi: 6 }),
    viewport: T.int({ lo: 1, hi: 65535 }),
    min_height: T.int({ lo: 0, hi: 4096 }),
    min_width: T.option(T.int({ lo: 0, hi: 4096 })),
    outer: T.int({ lo: 0, hi: 2048 }),
    inner: T.int({ lo: 0, hi: 2048 }),
    inset: T.int({ lo: 0, hi: 128 }),
  },
  invariants: {
    control_role: s => E.or(E.and(E.eq(s.purpose, "panel"), E.eq(s.role, "tab")), E.and(E.eq(s.purpose, "choice"), E.eq(s.role, "radio"))),
    single_selection: s => E.eq(s.selected_count, 1),
    requested_selection: s => E.and(E.gt(E.len(s.requested), 0), E.eq(s.requested, s.selected)),
    displayed_selection: s => E.eq(s.requested, s.displayed),
    subject_preserved: s => E.and(E.gt(E.len(s.subject), 0), E.eq(s.subject, s.displayed_subject)),
    observable_change: s => E.and(E.and(E.eq(E.len(s.before), 64), E.eq(E.len(s.after), 64)), E.ne(s.before, s.after)),
    targets_reachable: s => E.eq(s.targets, s.reachable),
    single_row: s => E.eq(s.rows, 1),
    target_size: s => E.and(
      E.and(E.ge(s.min_height, 32), E.ge(E.orElse(s.min_width, 32), 32)),
      E.or(E.ge(s.viewport, 640), E.and(E.ge(s.min_height, 44), E.ge(E.orElse(s.min_width, 44), 44))),
    ),
    measured_corners: s => E.and(E.gt(s.inset, 0), E.eq(s.outer, E.add(s.inner, s.inset))),
    unclamped_radius: s => E.le(E.add(s.inner, s.inner), s.min_height),
  },
})

export const observeControl = Norn.action(studio, {
  access: "studio.control_author",
  id: "observe_control",
  produces: { change: ControlObservation },
  input: {
    id: ControlObservation.properties.id,
    requested: ControlObservation.properties.requested, selected: ControlObservation.properties.selected,
    displayed: ControlObservation.properties.displayed, selected_count: ControlObservation.properties.selected_count,
    subject: ControlObservation.properties.subject, displayed_subject: ControlObservation.properties.displayed_subject,
    purpose: ControlObservation.properties.purpose, role: ControlObservation.properties.role,
    before: ControlObservation.properties.before, after: ControlObservation.properties.after,
    targets: ControlObservation.properties.targets, reachable: ControlObservation.properties.reachable,
    rows: ControlObservation.properties.rows, viewport: ControlObservation.properties.viewport,
    min_height: ControlObservation.properties.min_height, outer: ControlObservation.properties.outer,
    inner: ControlObservation.properties.inner, inset: ControlObservation.properties.inset,
  },
  decide: ctx => ({
    write: { change: {
      id: ctx.input.id, code: "control_example", label: ctx.input.requested,
      requested: ctx.input.requested, selected: ctx.input.selected, displayed: ctx.input.displayed,
      selected_count: ctx.input.selected_count, subject: ctx.input.subject, displayed_subject: ctx.input.displayed_subject,
      purpose: ctx.input.purpose, role: ctx.input.role, before: ctx.input.before, after: ctx.input.after,
      targets: ctx.input.targets, reachable: ctx.input.reachable, rows: ctx.input.rows, viewport: ctx.input.viewport,
      min_height: ctx.input.min_height, outer: ctx.input.outer, inner: ctx.input.inner, inset: ctx.input.inset,
    } },
  }),
})

export const observeTarget = Norn.action(studio, {
  access: "studio.control_author",
  id: "observe_target",
  produces: { change: ControlObservation },
  input: {
    id: ControlObservation.properties.id,
    requested: ControlObservation.properties.requested, selected: ControlObservation.properties.selected,
    displayed: ControlObservation.properties.displayed, selected_count: ControlObservation.properties.selected_count,
    subject: ControlObservation.properties.subject, displayed_subject: ControlObservation.properties.displayed_subject,
    purpose: ControlObservation.properties.purpose, role: ControlObservation.properties.role,
    before: ControlObservation.properties.before, after: ControlObservation.properties.after,
    targets: ControlObservation.properties.targets, reachable: ControlObservation.properties.reachable,
    rows: ControlObservation.properties.rows, viewport: ControlObservation.properties.viewport,
    min_height: ControlObservation.properties.min_height, min_width: T.int({ lo: 0, hi: 4096 }), outer: ControlObservation.properties.outer,
    inner: ControlObservation.properties.inner, inset: ControlObservation.properties.inset,
  },
  decide: ctx => ({
    write: { change: {
      id: ctx.input.id, code: "control_example", label: ctx.input.requested,
      requested: ctx.input.requested, selected: ctx.input.selected, displayed: ctx.input.displayed,
      selected_count: ctx.input.selected_count, subject: ctx.input.subject, displayed_subject: ctx.input.displayed_subject,
      purpose: ctx.input.purpose, role: ctx.input.role, before: ctx.input.before, after: ctx.input.after,
      targets: ctx.input.targets, reachable: ctx.input.reachable, rows: ctx.input.rows, viewport: ctx.input.viewport,
      min_height: ctx.input.min_height, min_width: ctx.input.min_width, outer: ctx.input.outer, inner: ctx.input.inner, inset: ctx.input.inset,
    } },
  }),
})
