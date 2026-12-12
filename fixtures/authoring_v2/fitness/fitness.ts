import { E, Norn, T } from "@norn/authoring/v2"

export const fitness = Norn.domain({
  namespace: "fitness",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "fitness.policy",
})

export const EquipmentBooking = Norn.object(fitness, {
  name: "EquipmentBooking",
  implements: ["fitness.EquipmentReservation"],
  properties: {
    id: T.text({ maxBytes: 96 }),
    code: T.text({ maxBytes: 96 }),
    label: T.text({ maxBytes: 160 }),
    equipment: T.text({ maxBytes: 96 }),
    starts_at: T.instant(),
    ends_at: T.instant(),
    booked_by: T.text({ maxBytes: 128 }),
  },
})

export const EquipmentWindow = Norn.noOverlap(fitness, {
  id: "equipment_window",
  on: EquipmentBooking,
  partitionBy: ["equipment"],
  start: "starts_at",
  end: "ends_at",
})

export const BadEquipmentWindow = Norn.refusal(fitness, {
  code: "bad_equipment_window",
  status: "invalid",
})

export const BookEquipment = Norn.action(fitness, {
  id: "book_equipment",
  produces: { booking: EquipmentBooking },
  input: {
    booking_id: EquipmentBooking.properties.id,
    equipment: EquipmentBooking.properties.equipment,
    starts_at: EquipmentBooking.properties.starts_at,
    ends_at: EquipmentBooking.properties.ends_at,
  },
  refusal: [BadEquipmentWindow],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.le(ctx.input.ends_at, ctx.input.starts_at), BadEquipmentWindow)],
    write: {
      booking: {
        id: ctx.input.booking_id,
        code: ctx.input.booking_id,
        label: ctx.input.equipment,
        equipment: ctx.input.equipment,
        starts_at: ctx.input.starts_at,
        ends_at: ctx.input.ends_at,
        booked_by: ctx.actor.id,
      },
    },
  }),
})

export const WorkoutSet = Norn.object(fitness, {
  name: "WorkoutSet",
  implements: ["fitness.ExerciseMeasurement"],
  properties: {
    id: T.text({ maxBytes: 96 }),
    code: T.text({ maxBytes: 96 }),
    label: T.text({ maxBytes: 160 }),
    exercise: T.text({ maxBytes: 96 }),
    payload_digest: T.text({ maxBytes: 128 }),
    load_kg: T.int({ lo: 1, hi: 1000 }),
    load_g: T.int({ lo: 1000, hi: 1000000 }),
  },
  invariants: {
    exact_kg_to_grams: (set) => E.eq(set.load_g, set.load_kg * 1000),
  },
})

export const RecordSet = Norn.action(fitness, {
  id: "record_set",
  produces: { set: WorkoutSet },
  input: {
    set_id: WorkoutSet.properties.id,
    exercise: WorkoutSet.properties.exercise,
    payload_digest: WorkoutSet.properties.payload_digest,
    load_kg: WorkoutSet.properties.load_kg,
  },
  decide: (ctx) => ({
    write: {
      set: {
        id: ctx.input.set_id,
        code: ctx.input.set_id,
        label: ctx.input.exercise,
        exercise: ctx.input.exercise,
        payload_digest: ctx.input.payload_digest,
        load_kg: ctx.input.load_kg,
        load_g: ctx.input.load_kg * 1000,
      },
    },
  }),
})

export const policy = Norn.access(fitness, {
  id: "policy",
  grants: { athlete: [BookEquipment, RecordSet] },
})
