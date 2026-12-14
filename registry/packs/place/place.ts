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

const PLACE_WGS84_BOUNDS_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {
        "id": 0,
        "ty": {"kind":"option","inner":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},
        "op": {"kind":"read","path":{"alias":"self","property":"latitude"}}
      },
      {"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},
      {
        "id": 72,
        "ty": {"kind":"bool"},
        "op": {
          "kind": "if",
          "cond": 1,
          "then": {
            "lets": [
              {"id":2,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"unwrap","value":0}},
              {"id":3,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"-90"}}},
              {"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":3}},
              {"id":5,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"90"}}},
              {"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":2,"rhs":5}},
              {"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":4,"rhs":6}},
              {
                "id": 40,
                "ty": {"kind":"bool"},
                "op": {
                  "kind": "if",
                  "cond": 7,
                  "then": {
                    "lets": [
                      {
                        "id": 8,
                        "ty": {"kind":"option","inner":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},
                        "op": {"kind":"read","path":{"alias":"self","property":"longitude"}}
                      },
                      {"id":9,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":8}},
                      {
                        "id": 38,
                        "ty": {"kind":"bool"},
                        "op": {
                          "kind": "if",
                          "cond": 9,
                          "then": {
                            "lets": [
                              {"id":10,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"unwrap","value":8}},
                              {
                                "id": 11,
                                "ty": {"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},
                                "op": {"kind":"const","value":{"kind":"decimal","value":"-180"}}
                              },
                              {"id":12,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":10,"rhs":11}},
                              {
                                "id": 13,
                                "ty": {"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},
                                "op": {"kind":"const","value":{"kind":"decimal","value":"180"}}
                              },
                              {"id":14,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":10,"rhs":13}},
                              {"id":15,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":12,"rhs":14}},
                              {
                                "id": 27,
                                "ty": {"kind":"bool"},
                                "op": {
                                  "kind": "if",
                                  "cond": 15,
                                  "then": {
                                    "lets": [
                                      {
                                        "id": 16,
                                        "ty": {"kind":"option","inner":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"}},
                                        "op": {"kind":"read","path":{"alias":"self","property":"accuracy_m"}}
                                      },
                                      {"id":17,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":16}},
                                      {
                                        "id": 25,
                                        "ty": {"kind":"bool"},
                                        "op": {
                                          "kind": "if",
                                          "cond": 17,
                                          "then": {
                                            "lets": [
                                              {"id":18,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"unwrap","value":16}},
                                              {
                                                "id": 19,
                                                "ty": {"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},
                                                "op": {"kind":"const","value":{"kind":"decimal","value":"0"}}
                                              },
                                              {"id":20,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":18,"rhs":19}},
                                              {
                                                "id": 23,
                                                "ty": {"kind":"bool"},
                                                "op": {
                                                  "kind": "if",
                                                  "cond": 20,
                                                  "then": {"lets":[{"id":21,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":21},
                                                  "otherwise": {"lets":[{"id":22,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":22}
                                                }
                                              }
                                            ],
                                            "result": 23
                                          },
                                          "otherwise": {"lets":[{"id":24,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":24}
                                        }
                                      }
                                    ],
                                    "result": 25
                                  },
                                  "otherwise": {"lets":[{"id":26,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":26}
                                }
                              }
                            ],
                            "result": 27
                          },
                          "otherwise": {
                            "lets": [
                              {
                                "id": 28,
                                "ty": {"kind":"option","inner":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"}},
                                "op": {"kind":"read","path":{"alias":"self","property":"accuracy_m"}}
                              },
                              {"id":29,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":28}},
                              {
                                "id": 37,
                                "ty": {"kind":"bool"},
                                "op": {
                                  "kind": "if",
                                  "cond": 29,
                                  "then": {
                                    "lets": [
                                      {"id":30,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"unwrap","value":28}},
                                      {
                                        "id": 31,
                                        "ty": {"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},
                                        "op": {"kind":"const","value":{"kind":"decimal","value":"0"}}
                                      },
                                      {"id":32,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":30,"rhs":31}},
                                      {
                                        "id": 35,
                                        "ty": {"kind":"bool"},
                                        "op": {
                                          "kind": "if",
                                          "cond": 32,
                                          "then": {"lets":[{"id":33,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":33},
                                          "otherwise": {"lets":[{"id":34,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":34}
                                        }
                                      }
                                    ],
                                    "result": 35
                                  },
                                  "otherwise": {"lets":[{"id":36,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":36}
                                }
                              }
                            ],
                            "result": 37
                          }
                        }
                      }
                    ],
                    "result": 38
                  },
                  "otherwise": {"lets":[{"id":39,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":39}
                }
              }
            ],
            "result": 40
          },
          "otherwise": {
            "lets": [
              {
                "id": 41,
                "ty": {"kind":"option","inner":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},
                "op": {"kind":"read","path":{"alias":"self","property":"longitude"}}
              },
              {"id":42,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":41}},
              {
                "id": 71,
                "ty": {"kind":"bool"},
                "op": {
                  "kind": "if",
                  "cond": 42,
                  "then": {
                    "lets": [
                      {"id":43,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"unwrap","value":41}},
                      {
                        "id": 44,
                        "ty": {"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},
                        "op": {"kind":"const","value":{"kind":"decimal","value":"-180"}}
                      },
                      {"id":45,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":43,"rhs":44}},
                      {
                        "id": 46,
                        "ty": {"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},
                        "op": {"kind":"const","value":{"kind":"decimal","value":"180"}}
                      },
                      {"id":47,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":43,"rhs":46}},
                      {"id":48,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":45,"rhs":47}},
                      {
                        "id": 60,
                        "ty": {"kind":"bool"},
                        "op": {
                          "kind": "if",
                          "cond": 48,
                          "then": {
                            "lets": [
                              {
                                "id": 49,
                                "ty": {"kind":"option","inner":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"}},
                                "op": {"kind":"read","path":{"alias":"self","property":"accuracy_m"}}
                              },
                              {"id":50,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":49}},
                              {
                                "id": 58,
                                "ty": {"kind":"bool"},
                                "op": {
                                  "kind": "if",
                                  "cond": 50,
                                  "then": {
                                    "lets": [
                                      {"id":51,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"unwrap","value":49}},
                                      {
                                        "id": 52,
                                        "ty": {"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},
                                        "op": {"kind":"const","value":{"kind":"decimal","value":"0"}}
                                      },
                                      {"id":53,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":51,"rhs":52}},
                                      {
                                        "id": 56,
                                        "ty": {"kind":"bool"},
                                        "op": {
                                          "kind": "if",
                                          "cond": 53,
                                          "then": {"lets":[{"id":54,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":54},
                                          "otherwise": {"lets":[{"id":55,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":55}
                                        }
                                      }
                                    ],
                                    "result": 56
                                  },
                                  "otherwise": {"lets":[{"id":57,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":57}
                                }
                              }
                            ],
                            "result": 58
                          },
                          "otherwise": {"lets":[{"id":59,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":59}
                        }
                      }
                    ],
                    "result": 60
                  },
                  "otherwise": {
                    "lets": [
                      {
                        "id": 61,
                        "ty": {"kind":"option","inner":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"}},
                        "op": {"kind":"read","path":{"alias":"self","property":"accuracy_m"}}
                      },
                      {"id":62,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":61}},
                      {
                        "id": 70,
                        "ty": {"kind":"bool"},
                        "op": {
                          "kind": "if",
                          "cond": 62,
                          "then": {
                            "lets": [
                              {"id":63,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"unwrap","value":61}},
                              {
                                "id": 64,
                                "ty": {"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},
                                "op": {"kind":"const","value":{"kind":"decimal","value":"0"}}
                              },
                              {"id":65,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":63,"rhs":64}},
                              {
                                "id": 68,
                                "ty": {"kind":"bool"},
                                "op": {
                                  "kind": "if",
                                  "cond": 65,
                                  "then": {"lets":[{"id":66,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":66},
                                  "otherwise": {"lets":[{"id":67,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":67}
                                }
                              }
                            ],
                            "result": 68
                          },
                          "otherwise": {"lets":[{"id":69,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":69}
                        }
                      }
                    ],
                    "result": 70
                  }
                }
              }
            ],
            "result": 71
          }
        }
      }
    ],
    "result": 72
  }
} as const

const PLACE_LAT_LON_PAIRED_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {
        "id": 0,
        "ty": {"kind":"option","inner":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},
        "op": {"kind":"read","path":{"alias":"self","property":"latitude"}}
      },
      {"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},
      {
        "id": 2,
        "ty": {"kind":"option","inner":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},
        "op": {"kind":"read","path":{"alias":"self","property":"longitude"}}
      },
      {"id":3,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":2}},
      {"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":1,"rhs":3}}
    ],
    "result": 4
  }
} as const

const LOCATION_GEOLOCATED_WGS84_BOUNDS_RULE = {
  ruleId: "wgs84_bounds",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "location.GeoLocated", key: "triggerObject" }],
  program: PLACE_WGS84_BOUNDS_PROGRAM,
} as const

const LOCATION_GEOLOCATED_LAT_LON_PAIRED_RULE = {
  ruleId: "lat_lon_paired",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "location.GeoLocated", key: "triggerObject" }],
  program: PLACE_LAT_LON_PAIRED_PROGRAM,
} as const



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
      classification: "integrity",
      rule: LOCATION_GEOLOCATED_WGS84_BOUNDS_RULE,
    },
    {
      id: "lat_lon_paired",
      message: "WGS84 latitude and longitude must be provided together or both omitted.",
      classification: "integrity",
      rule: LOCATION_GEOLOCATED_LAT_LON_PAIRED_RULE,
    },
  ],
})

export const Region = Norn.type({
  name: "location.Region",
  role: "thing",
  title: "Region",
  version: "0.1.0",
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
  version: "0.3.0",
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
      expression: Norn.expression(GeoProps, self =>
        (self.latitude ?? 0) >= -90 && (self.latitude ?? 0) <= 90 && (self.longitude ?? 0) >= -180 && (self.longitude ?? 0) <= 180 && (self.accuracy_m ?? 0) >= 0),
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
