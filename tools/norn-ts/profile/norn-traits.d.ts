declare module "@norn/traits" {
  import type { Norn } from "@norn/authoring"
  export interface Trait { readonly _tag: "NornTrait" }
  export interface TraitDefinition<L> extends Trait { readonly laws: L }
  export function defineTrait<const F extends Norn.Fields, const L extends Readonly<Record<string, Norn.ObjectLaw<Norn.FieldValues<F>>>>>(
    name: string, spec: { readonly version: string; readonly fields: F; readonly laws?: L; readonly actions?: ReadonlyArray<string> }
  ): TraitDefinition<L>
}
