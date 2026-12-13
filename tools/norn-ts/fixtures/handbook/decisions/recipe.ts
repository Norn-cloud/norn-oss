import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const TierRule = Norn.decision(
  {
    id: "pricing.tier.classify",
    title: "Classify order tier",
    version: "1.0.0",
    contract: "sub_decision",
    scopeRequired: ["orgId", "environmentId"],
    input: Schema.Struct({ amountMinor: Schema.Int, vip: Schema.Boolean }),
    output: Schema.Struct({ tier: Schema.Literals(["standard", "priority", "executive"]) }),
  },
  (input) => ({
    tier: input.vip || input.amountMinor >= 100_000
      ? "executive"
      : input.amountMinor >= 10_000
        ? "priority"
        : "standard",
  }),
)
