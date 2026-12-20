import { E, Norn, T } from "@norn/authoring/v2"

export const archive = Norn.domain({
  namespace: "archive",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "archive.policy",
  timezone: "UTC",
})
const Ordinal = T.int({ lo: 1, hi: 100 })
const Pages = T.list(T.text({ maxBytes: 71 }), { maxLen: 100 })
const Key = T.record({ token: Ordinal })
const Owner = T.record({ owner: Ordinal })
const Prior = T.list(T.record({ token: Ordinal, group: Ordinal, page: Ordinal }), { maxLen: 100 })
const Links = T.list(T.record({ token: Ordinal, owner: Ordinal }), { maxLen: 100 })

export const Import = Norn.object(archive, {
  name: "Import",
  implements: ["core.Process"],
  properties: { pages: Pages, links: Links },
  invariants: {
    one_owner: row => E.distinctCount(row.links, ["token"]) === E.len(row.links),
  },
})

export const Conflict = Norn.refusal(archive, { code: "inconsistent", status: "conflict" })
export const revise = Norn.action(archive, {
  id: "revise",
  input: { before: Pages, after: Pages, prior: Prior, links: Links },
  produces: { batch: Import },
  refusal: [Conflict],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.distinctCount(ctx.input.links, ["token"]) !== E.len(ctx.input.links), Conflict),
      Norn.refuseIf(
        E.fold(ctx.input.after, E.int(0), (position, digest) => E.if(
          E.orElse(E.at(ctx.input.before, position), "") === digest,
          position + 1,
          E.if(E.hasKey(ctx.input.before, digest), position, position + 1),
        )) !== E.len(ctx.input.after),
        Conflict,
      ),
      Norn.refuseIf(
        !E.agreeBy(ctx.input.prior, ["group"], row => ({
          when: E.eq(E.at(ctx.input.before, row.page - 1), E.at(ctx.input.after, row.page - 1)),
          value: E.orElse(
            E.lookup(ctx.input.links, E.record(Key, { token: row.token }), ["owner"]),
            E.record(Owner, { owner: row.token }),
          ),
        })),
        Conflict,
      ),
    ],
    write: { batch: { pages: ctx.input.after, links: ctx.input.links } },
  }),
})
export const policy = Norn.access(archive, { id: "policy", roles: ["clerk"] })
