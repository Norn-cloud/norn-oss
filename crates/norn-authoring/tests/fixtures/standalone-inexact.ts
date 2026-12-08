import { Norn } from "@norn/authoring"
export const BadSetting = Norn.setting({ id: "demo.setting.bad_rate", title: "Bad Rate", version: "1.0.0", settingKey: "tax.bad", valueType: "number", value: "1e-5", effectiveFrom: "2026-01-01T00:00:00Z", review: { state: "active" }, scopeRequired: ["orgId"] })
