import { Norn } from "@norn/authoring"
import { Item } from "./concise.ts"

const Identified = Norn.law("identified", {
  on: Item, must: self => self.id !== "", because: "An action can be identified",
})
const Approval = Norn.example("approve", {
  of: Identified, given: { id: Item.actions.approve }, expect: "holds",
})
