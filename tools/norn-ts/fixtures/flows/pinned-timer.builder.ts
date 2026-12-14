import { S, X, flow, fn, perform, retry, seconds, sleep, succeed } from "../../src/builder/index.ts"

const charge = fn({
  id: "norn.classify.whatsapp-intent",
  version: "1",
  input: S.record({ invoiceId: S.text() }),
  output: S.record({ receiptId: S.text() }),
})

export default flow({ id: "billing.retry_timer", version: "1.0.0" }, [
  sleep("settle", seconds(30)),
  retry(perform("charge", charge, X.record({ invoiceId: X.lit("command-0000000000") }), { bind: "receipt" }), {
    recurs: 3,
    delay: { kind: "exponential", baseMillis: 1000, factor: 2 },
  }),
  succeed(X.record({ receipt: X.ref("receipt", "receiptId") })),
])
