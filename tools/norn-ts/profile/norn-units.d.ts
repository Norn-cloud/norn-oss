declare module "@norn/units" {
  import type { Norn } from "@norn/authoring"
  /** Decimal money at scale two, denominated by the sibling currency field. */
  export const Money: Norn.Field<number>
  /** A quantity using the canonical core.quantity property type. */
  export const Quantity: Norn.Field<number>
}
