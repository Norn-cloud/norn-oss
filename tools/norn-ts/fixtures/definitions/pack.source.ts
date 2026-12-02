import { Norn } from "@norn/authoring"
import { Account, Contact, CrmAccess, UpsertContact } from "./crm.source.ts"

export const CrmPack = Norn.pack({
  id: "crm.pack.core",
  title: "CRM core pack",
  version: "0.1.0",
  provides: ["crm.contacts"],
  artifacts: [
    Account,
    Contact,
    UpsertContact,
    CrmAccess,
    { artifactId: "crm.contact.active_only.law", version: "0.1.0", kind: "law" },
  ],
})
