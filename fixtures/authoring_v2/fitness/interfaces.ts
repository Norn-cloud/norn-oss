import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const EquipmentReservation = Norn.interfaceType({
  name: "fitness.EquipmentReservation",
  title: "Reserved fitness equipment",
  version: "1.0.0",
  extends: ["core.Process"],
  properties: Schema.Struct({ equipment: Schema.String }),
})

export const ExerciseMeasurement = Norn.interfaceType({
  name: "fitness.ExerciseMeasurement",
  title: "Exercise measurement",
  version: "1.0.0",
  extends: ["core.Process"],
  properties: Schema.Struct({ exercise: Schema.String }),
})
