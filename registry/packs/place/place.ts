/**
 * L2 Place profile (#1963; decision 2026-11-29): named geographic regions,
 * sites (with optional GS1 GLN and UN/LOCODE identifiers), and nested spaces.
 *
 * Moved out of `registry/core` into its own opt-in, digest-pinned L2 profile
 * (`place.profile.json`) so domain-neutral core stays free of spatial models
 * while every spatial/logistics pack can opt in and get protected bounds.
 */
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const GeoProps = Schema.Struct({
  latitude: Schema.NullOr(Norn.decimal(6)),
  longitude: Schema.NullOr(Norn.decimal(6)),
  altitude_m: Schema.NullOr(Norn.decimal(3)),
  accuracy_m: Schema.NullOr(Norn.decimal(3)),
  shape: Schema.NullOr(Schema.String),
  h3_cell: Schema.NullOr(Schema.String),
})

export const GeoLocated = Norn.interfaceType({
  name: "location.GeoLocated",
  role: "thing",
  title: "Geo-located place",
  version: "0.1.0",
  description: "Optional WGS84 reference coordinates, planar footprint and H3 cell index for a physical or logical place.",
  properties: GeoProps,
  invariants: [
    {
      id: "wgs84_bounds",
      message: "WGS84 latitude must lie in [-90, 90], longitude in [-180, 180], and horizontal accuracy must be non-negative.",
      expression: Norn.expression(
        GeoProps,
        (self) =>
          (self.latitude ?? 0) >= -90 &&
          (self.latitude ?? 0) <= 90 &&
          (self.longitude ?? 0) >= -180 &&
          (self.longitude ?? 0) <= 180 &&
          (self.accuracy_m ?? 0) >= 0,
      ),
    },
    {
      id: "lat_lon_paired",
      message: "WGS84 latitude and longitude must be provided together or both omitted.",
      expression: Norn.expression(
        GeoProps,
        (self) => (self.latitude === null) === (self.longitude === null),
      ),
    },
  ],
})

export const Region = Norn.type({
  name: "location.Region",
  role: "thing",
  title: "Region",
  version: "0.2.0",
  description: "A named, optionally geolocated business or geographic region. Regions nest acyclically through `parent`.",
  implements: [GeoLocated],
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "identity.BusinessUnit.entity", version: "0.3.0", kind: "entity" },
    { artifactId: "party.Brand.entity", version: "0.1.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    region_code: Norn.ref("core.code"),
    display_name: Norn.ref("core.display_name"),
    latitude: Schema.NullOr(Norn.decimal(6)),
    longitude: Schema.NullOr(Norn.decimal(6)),
    altitude_m: Schema.NullOr(Norn.decimal(3)),
    accuracy_m: Schema.NullOr(Norn.decimal(3)),
    shape: Schema.NullOr(Schema.String),
    h3_cell: Schema.NullOr(Schema.String),
  }),
  links: [
    { id: "parent", target: "location.Region", cardinality: { to: "one", from: "many" }, acyclic: true },
    { id: "business_unit", target: "identity.BusinessUnit", cardinality: { to: "one", from: "many" } },
    { id: "brand", target: "party.Brand", cardinality: { to: "one", from: "many" } },
  ],
  identity: [{ name: "primary", properties: ["region_code"] }],
})

export const Site = Norn.type({
  name: "location.Site",
  role: "thing",
  title: "Site",
  version: "0.1.0",
  description: "A physical campus, facility, store, warehouse, clinic or port, optionally carrying a GS1 GLN or UN/LOCODE.",
  implements: [GeoLocated],
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    site_code: Norn.ref("core.code"),
    display_name: Norn.ref("core.display_name"),
    gln: Schema.NullOr(Norn.ref("gs1.gln")),
    unlocode: Schema.NullOr(Norn.ref("unlocode.location_code")),
    latitude: Schema.NullOr(Norn.decimal(6)),
    longitude: Schema.NullOr(Norn.decimal(6)),
    altitude_m: Schema.NullOr(Norn.decimal(3)),
    accuracy_m: Schema.NullOr(Norn.decimal(3)),
    shape: Schema.NullOr(Schema.String),
    h3_cell: Schema.NullOr(Schema.String),
  }),
  links: [
    { id: "region", target: Region, cardinality: { to: "one", from: "many" } },
  ],
  identity: [{ name: "primary", properties: ["site_code"] }],
})

export const Space = Norn.type({
  name: "location.Space",
  role: "thing",
  title: "Space",
  version: "0.4.0",
  description: "A structure or area within a site: a building, floor, room, aisle, bin or yard. Spaces nest acyclically through `parent`.",
  implements: [GeoLocated],
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    space_code: Norn.ref("core.code"),
    display_name: Norn.ref("core.display_name"),
    kind: Schema.Literals(["building", "floor", "room", "zone", "aisle", "bin", "yard", "other"]),
    level: Schema.NullOr(Schema.Int),
    latitude: Schema.NullOr(Norn.decimal(6)),
    longitude: Schema.NullOr(Norn.decimal(6)),
    altitude_m: Schema.NullOr(Norn.decimal(3)),
    accuracy_m: Schema.NullOr(Norn.decimal(3)),
    shape: Schema.NullOr(Schema.String),
    h3_cell: Schema.NullOr(Schema.String),
    planar_bearing_deg: Schema.NullOr(Norn.decimal(3)),
    is_group: Schema.NullOr(Schema.Boolean),
  }),
  links: [
    { id: "site", description: "The site the space belongs to.", target: Site, cardinality: { to: "one", from: "many" } },
    { id: "parent", description: "The enclosing space (for example the building of a floor).", target: "location.Space", cardinality: { to: "one", from: "many" }, acyclic: true },
  ],
  identity: [{ name: "primary", properties: ["space_code"] }],
})

export const GeoLocatedWgs84BoundsLaw = Norn.law({
  id: "location.GeoLocated.wgs84_bounds.law",
  title: "Geo-located coordinates stay within WGS84 bounds",
  version: "0.1.0",
  dependencies: [
    { artifactId: "location.GeoLocated.interface", kind: "entity", version: "0.1.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "location.GeoLocated.wgs84_bounds",
    owner: "location",
    severity: "error",
    rationale: "L2 Place profile: every geo-located entity with coordinates must carry valid WGS84 latitude/longitude bounds and non-negative accuracy.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/place/place.ts" },
    subject: "location.GeoLocated",
    scope: { root: { kind: "entity", id: "location.GeoLocated" }, objectTypes: ["location.GeoLocated"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression:
        "(self.latitude ?? 0) >= -90 and (self.latitude ?? 0) <= 90 and (self.longitude ?? 0) >= -180 and (self.longitude ?? 0) <= 180 and (self.accuracy_m ?? 0) >= 0",
    },
  },
})

const RegisterRegionInput = Schema.Struct({
  region_code: Norn.ref("core.code"),
  display_name: Norn.ref("core.display_name"),
  latitude: Norn.decimal(6),
  longitude: Norn.decimal(6),
  accuracy_m: Norn.decimal(3),
})

export const RegisterRegion = Norn.action({
  id: "location.region.register",
  title: "Register a geographic region",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterRegionInput,
  output: Schema.Struct({ region_code: Norn.ref("core.code") }),
  preconditions: [
    Norn.expression(
      RegisterRegionInput,
      (x) =>
        x.latitude >= -90 &&
        x.latitude <= 90 &&
        x.longitude >= -180 &&
        x.longitude <= 180 &&
        x.accuracy_m >= 0,
    ),
  ],
  writes: [{ type: Region, change: "created" }],
  effect: { kind: "upsert_input_object", type: Region, objectIdField: "region_code", writeMode: { kind: "create_only" } },
})

const RegisterSiteInput = Schema.Struct({
  site_code: Norn.ref("core.code"),
  display_name: Norn.ref("core.display_name"),
  latitude: Norn.decimal(6),
  longitude: Norn.decimal(6),
  accuracy_m: Norn.decimal(3),
})

export const RegisterSite = Norn.action({
  id: "location.site.register",
  title: "Register a physical site",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterSiteInput,
  output: Schema.Struct({ site_code: Norn.ref("core.code") }),
  preconditions: [
    Norn.expression(
      RegisterSiteInput,
      (x) =>
        x.latitude >= -90 &&
        x.latitude <= 90 &&
        x.longitude >= -180 &&
        x.longitude <= 180 &&
        x.accuracy_m >= 0,
    ),
  ],
  writes: [{ type: Site, change: "created" }],
  effect: { kind: "upsert_input_object", type: Site, objectIdField: "site_code", writeMode: { kind: "create_only" } },
})

const RegisterSpaceInput = Schema.Struct({
  space_code: Norn.ref("core.code"),
  display_name: Norn.ref("core.display_name"),
  kind: Schema.Literals(["building", "floor", "room", "zone", "aisle", "bin", "yard", "other"]),
  latitude: Norn.decimal(6),
  longitude: Norn.decimal(6),
  accuracy_m: Norn.decimal(3),
})

export const RegisterSpace = Norn.action({
  id: "location.space.register",
  title: "Register a space within a site",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterSpaceInput,
  output: Schema.Struct({ space_code: Norn.ref("core.code") }),
  preconditions: [
    Norn.expression(
      RegisterSpaceInput,
      (x) =>
        x.latitude >= -90 &&
        x.latitude <= 90 &&
        x.longitude >= -180 &&
        x.longitude <= 180 &&
        x.accuracy_m >= 0,
    ),
  ],
  writes: [{ type: Space, change: "created" }],
  effect: { kind: "upsert_input_object", type: Space, objectIdField: "space_code", writeMode: { kind: "create_only" } },
})
