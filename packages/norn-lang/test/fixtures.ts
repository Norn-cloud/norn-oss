export const VAULT_NORN = `domain vault version 1.0.0
  scoped_by org, environment
  access vault.desk

refusals
  | no_note

object Seal [finance.Session] affine
  weight as 0 to 1000
  note as 0 to 9?
  states starts at live
    | live -> spent by spend

object Crate [inventory.Location]
  weight as 0 to 1000, restricted to vault.secret

object Tag [inventory.Location]
  weight as 0 to 1000, restricted to vault.secret
  heavy as Bool
  link crate to Crate (one)

action spend
  consumes seal as Seal
  requires
    | seal.note is present else no_note
  set
    | seal.status = spent

action mint
  creates seal as Seal
  set
    | seal.weight = 1
    | seal.status = spent

action tag
  pins crate as Crate
  creates tag as Tag
  set
    | tag.weight = crate.weight
    | tag.heavy = declassify(crate.weight > 500, vault.secret, triage)

permissions desk
  role clerk
  role auditor
    | can reveal vault.secret
`

export const TILL_NORN = `domain till version 1.0.0
  scoped_by org, environment
  access till.desk

refusals
  | not_open as precondition

object Wallet [finance.CashContainer]
  balance as 0 to 1000000.00
  ledger cash on balance, unit minor_unit

object Order [commerce.SalesOrder] affine
  total as 0 to 1000000.00
  confirmed as Bool
  receipt_digest as Text up to 128 bytes
  states starts at open
    | open -> settled by settle
    | open -> confirmed by confirm
    | settled -> confirmed by confirm

action expire
  pins order as Order
  set
    | order.confirmed = false

action settle
  consumes order as Order
  pins buyer as Wallet, seller as Wallet
  requires
    | order.status is open else not_open
  set
    | order.status = settled
  transfer order.total on cash from buyer to seller
  timer auto_expire after "PT1H" run expire

action confirm
  pins order as Order
  accept receipt ref payment_ref manifest "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" into receipt_digest
  perform erp create Payment(order = ids.order)
  set
    | order.confirmed = true
    | order.status = confirmed

permissions desk
  role clerk
`

export const KEYED_VIEW_NORN = `domain archive version 1.0.0
  scoped_by org, environment
  access archive.desk
  timezone UTC

object Record [core.Process] restricted to archive.private
  region as Text up to 32 bytes
  reference as Text up to 64 bytes
  channel as Text up to 24 bytes?
  hidden as Text up to 32 bytes
  position as 0 to 100000
  unique (region, reference)
  unique (hidden)

action insert
  creates entry as Record
  takes
    | region as Record.region
    | reference as Record.reference
    | channel as Record.channel
    | hidden as Record.hidden
    | position as Record.position
  set
    | entry.region = input.region
    | entry.reference = input.reference
    | entry.channel = input.channel
    | entry.hidden = input.hidden
    | entry.position = input.position

action inspect
  pins entry as Record
  set
    | entry.position = entry.position

view located
  from Record
  |> only channel is present
  |> show region, reference, channel, position
  |> sort by position, region, reference
  |> limit 1 max 500

view groups
  from Record
  |> group by region, reference
  |> show region, reference, count = count()
  |> sort by region, reference
  |> limit 1 max 500

view regional
  from Record
  |> only channel is present
  |> group by region
  |> show region, count = count(), total = sum(position), first = min(position), last = max(position)
  |> sort by region
  |> limit 1 max 10

view reviewed
  from Record
  access archive.audit
  |> show region, reference, position
  |> sort by region, reference
  |> limit 10

view audited
  from Record
  access archive.audit
  |> group by position
  |> show period = position, count = count()
  |> sort by period
  |> limit 10

permissions audit
  role auditor
    | can run all
    | can reveal archive.private
  role observer

permissions desk
  role clerk
    | can run all
    | can reveal archive.private
  role assistant
  role observer
    | can reveal archive.private
`

export const LINKED_NORN = `domain store version 1.0.0
  scoped_by org, environment
  access store.desk

permissions desk
  role clerk

object Item [inventory.Item]
  ready as Bool

object Tag [inventory.Tag]
  active as Bool
  link item to Item (one)

object Batch [inventory.Batch]
  active as Bool
  link item to Item (many)

action open_batch
  creates batch as Batch
  set
    | batch.active = true

action mark_batch
  pins batch as Batch, item as Item
  set
    | item.ready = batch.active

action add
  creates item as Item
  set
    | item.ready = false

action tag
  pins item as Item
  creates tag as Tag
  set
    | tag.item = item
    | tag.active = true

action mark
  pins tag as Tag, item as Item
  set
    | item.ready = tag.active
`

export const ROWS_NORN = `domain rows version 1.0.0
  scoped_by org, environment
  access rows.desk

object InvoiceLine [billing.Line]
  row_id as Text up to 64 bytes
  position as 1 to 3
  sku as Text up to 16 bytes
  qty as 1 to 99
  link document to rows.Invoice (one)
  law line_cap for line
    require line.qty <= 50

object Slot [calendar.Slot]
  row_id as Text up to 64 bytes
  position as 1 to 2
  starts as Date
  ends as Date
  no overlap slot_overlap on starts to ends

object Invoice [finance.Receivable]
  note as Text up to 32 bytes
  payer as Text up to 32 bytes
  receipt_digest as Text up to 128 bytes
  owns lines of InvoiceLine max 3
  owns slots of Slot max 2, no_cascade

action fill
  pins invoice as Invoice
  owns invoice.lines from lines
  set
    | invoice.note = "filled"

action book
  pins invoice as Invoice
  owns invoice.slots from slots
  set
    | invoice.note = "booked"

action confirm
  pins invoice as Invoice
  accept receipt ref payment_ref manifest "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" into receipt_digest bind (payer = payer)
  set
    | invoice.note = "confirmed"

action create
  creates invoice as Invoice
  set
    | invoice.note = ""
    | invoice.payer = ""
    | invoice.receipt_digest = ""

action inspect
  pins line as InvoiceLine, invoice as Invoice
  set
    | invoice.note = line.sku
    | invoice.payer = invoice.note

permissions desk
  role clerk
`

export const MARKED_NORN = `domain store version 1.0.0
  scoped_by org, environment
  access store.desk

permissions desk
  role clerk
  role auditor
    | can run all
    | can reveal store.secret

object Item [inventory.Item]
  price as Bool, restricted to store.secret
  flag as Bool, restricted to store.private

action add
  creates item as Item
  set
    | item.price = true
    | item.flag = false
`
