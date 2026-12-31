import { E, Norn, T } from "@norn/authoring/v2"

export const ledger = Norn.domain({ namespace: "ledger", version: "1.0.0", scope: ["org"], access: "ledger.desk" })

export const desk = Norn.access(ledger, { id: "desk", roles: ["clerk"] })

const amount = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }))

export const Payment = Norn.object(ledger, { name: "Payment", implements: ["ledger.Work"], properties: { bank: amount, erp: amount, crm: amount, label: T.option(T.text({ maxBytes: 32 })), fine: T.option(T.decimal({ scale: 3, lo: "0.000", hi: "100.000" })), kilos: T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00", unit: { system: "ucum", code: "kg" } })), grams: T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00", unit: { system: "ucum", code: "g" } })), paid: amount } })

export const rankedTwice = Norn.action(ledger, { id: "a1", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").fallback("bank").onConflict("review").value } } }) })

export const presentTwice = Norn.action(ledger, { id: "a2", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when(["bank", "bank"], () => true, "bank").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const undeclaredFirst = Norn.action(ledger, { id: "a3", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("crm").fallback("bank").fallback("erp").onConflict("review").value } } }) })

export const undeclaredNext = Norn.action(ledger, { id: "a4", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("crm").onConflict("review").value } } }) })

export const undeclaredPresent = Norn.action(ledger, { id: "a5", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("crm", () => true, "bank").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const undeclaredWinner = Norn.action(ledger, { id: "a6", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, "crm").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const undeclaredRead = Norn.action(ledger, { id: "a7", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", (v) => v.erp > E.dec("1.00"), "bank").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const wholeRead = Norn.action(ledger, { id: "a8", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", (v) => v === v, "bank").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const neverRanked = Norn.action(ledger, { id: "a9", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").onConflict("review").value } } }) })

export const noOrder = Norn.action(ledger, { id: "a10", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).onConflict("review").value } } }) })

export const noConflict = Norn.action(ledger, { id: "a11", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").value } } }) })

export const noHighestReason = Norn.action(ledger, { id: "a12", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onConflict("preferHighest").value } } }) })

export const blankHighestReason = Norn.action(ledger, { id: "a13", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onConflict("preferHighest", "  ").value } } }) })

export const blankReview = Norn.action(ledger, { id: "a14", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, Norn.review(" ")).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const absentWinner = Norn.action(ledger, { id: "a15", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, "erp").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const noVerdict = Norn.action(ledger, { id: "a16", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const nothingPresent = Norn.action(ledger, { id: "a17", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when([], () => true, Norn.review("differs")).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const unknownMissing = Norn.action(ledger, { id: "a18", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onMissing("skip").onConflict("review").value } } }) })

export const lateCase = Norn.action(ledger, { id: "a19", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onConflict("review").when("bank", () => true, "bank").value } } }) })

export const oneCandidate = Norn.action(ledger, { id: "a20", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank }).prefer("bank").onConflict("review").value } } }) })

export const mixedTypes = Norn.action(ledger, { id: "a21", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, label: payment.label }).prefer("bank").fallback("label").onConflict("review").value } } }) })

export const mixedScales = Norn.action(ledger, { id: "a22", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, fine: payment.fine }).prefer("bank").fallback("fine").onConflict("review").value } } }) })

export const mixedUnits = Norn.action(ledger, { id: "a23", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ kilos: payment.kilos, grams: payment.grams }).prefer("kilos").fallback("grams").onConflict("review").value } } }) })

export const unitAndPlain = Norn.action(ledger, { id: "a24", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, kilos: payment.kilos }).prefer("bank").fallback("kilos").onConflict("review").value } } }) })

export const wholeResolution = Norn.action(ledger, { id: "a25", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onConflict("review") } } }) })

export const unknownField = Norn.action(ledger, { id: "a26", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).prefer("bank").fallback("erp").onConflict("review").winner } } }) })

const inCurrency = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00", currencySource: { property: "currency" } }))

const inEuro = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00", currencySource: { property: "euro" } }))

export const Quote = Norn.object(ledger, { name: "Quote", implements: ["ledger.Work"], properties: { currency: T.enum(["EGP", "USD"]), euro: T.enum(["EUR"]), gross: inCurrency, net: inCurrency, foreign: inEuro, plain: amount, paid: amount } })

export const reviewMissing = Norn.action(ledger, { id: "a27", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, Norn.review("missing")).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const reviewConflict = Norn.action(ledger, { id: "a28", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, Norn.review("conflict")).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const reviewCurrency = Norn.action(ledger, { id: "a29", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", () => true, Norn.review("currency_mismatch")).prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const asyncPredicate = Norn.action(ledger, { id: "a30", pins: { payment: Payment }, decide: ({ payment }) => ({ write: { payment: { paid: Norn.resolve({ bank: payment.bank, erp: payment.erp }).when("bank", async () => true, "bank").prefer("bank").fallback("erp").onConflict("review").value } } }) })

export const currencyAndPlain = Norn.action(ledger, { id: "a31", pins: { quote: Quote }, decide: ({ quote }) => ({ write: { quote: { paid: Norn.resolve({ gross: quote.gross, plain: quote.plain }).prefer("gross").fallback("plain").onConflict("review").value } } }) })

export const currencyAndComputed = Norn.action(ledger, { id: "a32", pins: { quote: Quote }, decide: ({ quote }) => ({ write: { quote: { paid: Norn.resolve({ gross: quote.gross, net: E.orElse(quote.net, E.dec("0.00")) }).prefer("gross").fallback("net").onConflict("review").value } } }) })

export const onlyComputed = Norn.action(ledger, { id: "a33", pins: { quote: Quote }, decide: ({ quote }) => ({ write: { quote: { paid: Norn.resolve({ gross: E.orElse(quote.gross, E.dec("0.00")), net: E.orElse(quote.foreign, E.dec("0.00")) }).prefer("gross").fallback("net").onConflict("review").value } } }) })

export const currencyAndInput = Norn.action(ledger, { id: "a34", pins: { quote: Quote }, decide: ({ quote, input }) => ({ write: { quote: { gross: input.gross, paid: Norn.resolve({ gross: input.gross, net: quote.net }).prefer("gross").fallback("net").onConflict("review").value } } }) })

export const disjointCurrencies = Norn.action(ledger, { id: "a35", pins: { quote: Quote }, decide: ({ quote }) => ({ write: { quote: { paid: Norn.resolve({ gross: quote.gross, foreign: quote.foreign }).prefer("gross").fallback("foreign").onConflict("review").value } } }) })
