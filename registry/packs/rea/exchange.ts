/**
 * L2 REA profile additions (#1949): duality-governed exchanges and balanced
 * conversions, over the REA primitives in `rea.ts`.
 */
import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, Conversion, EconomicEvent, Exchange } from "./rea.ts"

export const DualityExchange = Norn.interfaceType({
  name: "core.DualityExchange",
  role: "happening",
  title: "Duality-governed economic exchange",
  version: "0.1.0",
  description:
    "An REA exchange (#1237) pairing reciprocal give and take transfer events between an inside agent and an outside agent (duality + participation).",
  extends: [Exchange],
  dependencies: [
    { artifactId: "core.Exchange.interface", version: "0.1.0", kind: "entity" },
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.Agent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "give_event",
      description: "The decrement transfer event given in the exchange.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "take_event",
      description: "The reciprocal increment transfer event received in the exchange.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "inside_agent",
      description: "The inside economic agent participating in the exchange.",
      target: Agent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "outside_agent",
      description: "The outside counterparty economic agent participating in the exchange.",
      target: Agent,
      cardinality: { to: "one", from: "many", required: true },
    },
  ],
})

export const BalancedConversion = Norn.interfaceType({
  name: "core.BalancedConversion",
  role: "happening",
  title: "Input/output coupled economic conversion",
  version: "0.1.0",
  description:
    "An REA conversion (#1237, #90) coupling a consumed input economic event with a produced output economic event.",
  extends: [Conversion],
  dependencies: [
    { artifactId: "core.Conversion.interface", version: "0.1.0", kind: "entity" },
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "input_event",
      description: "Consumed economic event entering this conversion.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "output_event",
      description: "Produced economic event leaving this conversion.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
  ],
})

export const DualityExchangeTransfers = Norn.law({
  id: "core.DualityExchange.duality_transfers.law",
  title: "An REA exchange pairs two transfer events, never consume/produce events",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.DualityExchange.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.EconomicEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.DualityExchange.duality_transfers",
    owner: "core",
    severity: "error",
    rationale: "REA duality (#1237): an exchange pairs a reciprocal give transfer and take transfer, never consume or produce conversion events.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/exchange.ts" },
    subject: "core.DualityExchange",
    scope: { root: { kind: "entity", id: "core.DualityExchange" }, objectTypes: ["core.DualityExchange"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression:
        "(self.give_event.action == 'transfer_ownership' or self.give_event.action == 'transfer_custody') and (self.take_event.action == 'transfer_ownership' or self.take_event.action == 'transfer_custody')",
    },
  },
})

export const DualityExchangeParticipation = Norn.law({
  id: "core.DualityExchange.participation_agents.law",
  title: "An REA exchange requires both an inside and outside agent",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.DualityExchange.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.Agent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.DualityExchange.participation_agents",
    owner: "core",
    severity: "error",
    rationale: "REA participation (#1237): every exchange links both an inside agent and an outside counterparty with non-empty identities.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/exchange.ts" },
    subject: "core.DualityExchange",
    scope: { root: { kind: "entity", id: "core.DualityExchange" }, objectTypes: ["core.DualityExchange"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: "self.inside_agent.display_name != self.outside_agent.display_name",
    },
  },
})

export const BalancedConversionCoupling = Norn.law({
  id: "core.BalancedConversion.inputs_and_outputs.law",
  title: "An REA conversion couples consumed inputs with produced outputs",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.BalancedConversion.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.EconomicEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.BalancedConversion.inputs_and_outputs",
    owner: "core",
    severity: "error",
    rationale: "REA conversion coupling (#1237, #90): a conversion must pair at least one consume event with at least one produce event.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/exchange.ts" },
    subject: "core.BalancedConversion",
    scope: { root: { kind: "entity", id: "core.BalancedConversion" }, objectTypes: ["core.BalancedConversion"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression:
        "self.input_event.action == 'consume' and self.output_event.action == 'produce'",
    },
  },
})
