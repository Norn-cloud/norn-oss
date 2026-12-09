import { Norn, P, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "tenant"], access: "desk.staff" })

export const staff = Norn.access(desk, { id: "staff", roles: ["clerk"] })

export const Held = Norn.refusal(desk, { code: "held", status: "conflict" })

export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["desk.Work"],
  properties: { note: T.text({ maxBytes: 32 }), level: T.int({ lo: 0, hi: 9 }), urgent: T.bool(), grade: T.enum(["a", "b"]), score: T.option(T.int({ lo: 0, hi: 9 })) },
  namingSeries: { prefix: "T-", pad: 4, reset: "monthly", property: "code" },
})

export const triage = Norn.action(desk, {
  id: "triage",
  pins: { ticket: Ticket },
  refusal: [Held],
  decide: ({ ticket }) => {
    const band = Norn.match([ticket.urgent, ticket.level, ticket.grade], [{ when: [true, 9, "a"], value: 2 }, { when: [P.any(), P.any(), P.oneOf("a", "b")], value: 1 }], { hitPolicy: "first" })
    return {
      refuse: [Norn.refuseIf(ticket.note === "hold", Held), Norn.refuseIf(ticket.score === null && !ticket.urgent, Held)],
      write: { ticket: { level: ticket.score ?? band, score: null } },
    }
  },
})
