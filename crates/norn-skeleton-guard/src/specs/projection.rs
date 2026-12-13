use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Projections {
    evidence_level: &'static str,
    projection: &'static [Projection],
}

#[derive(Serialize)]
pub(super) struct Projection {
    id: &'static str,
    from_pack: &'static str,
    to_pack: &'static str,
    counts: Counts,
    evidence: &'static [&'static str],
    mappings: &'static [Mappings],
    system_specific: &'static [&'static str],
    canon_gap: &'static [&'static str],
    non_conforming: &'static [&'static str],
}

#[derive(Serialize)]
pub(super) struct Mappings {
    from: &'static str,
    relation: &'static str,
    to: &'static [&'static str],
}

#[derive(Serialize)]
pub(super) struct Counts {
    terms: u64,
    mapped: u64,
    system_specific: u64,
    canon_gaps: u64,
    non_conforming: u64,
}

pub(super) const PROJECTIONS: Projections = Projections {
    evidence_level: "declared",
    projection: &[
        Projection {
            id: "norn.link.erpnext.canon",
            from_pack: "norn.ontology-pack.erpnext",
            to_pack: "norn.ontology-pack.canon",
            counts: Counts {
                terms: 59,
                mapped: 40,
                system_specific: 8,
                canon_gaps: 11,
                non_conforming: 0,
            },
            evidence: &[
                "registry/packs/erpnext/erpnext.link.ts",
                "registry/packs/erpnext/artifacts/norn.link.erpnext.canon.json",
                "registry/packs/erpnext/artifacts/norn.ontology-pack.erpnext.json",
                "registry/packs/canon/artifacts/norn.ontology-pack.canon.json",
            ],
            mappings: &[
                Mappings {
                    from: "norn.erpnext.customer",
                    relation: "subsumed_by",
                    to: &["norn.core.agent"],
                },
                Mappings {
                    from: "norn.erpnext.delivery.note",
                    relation: "subsumed_by",
                    to: &["norn.core.event.transfer"],
                },
                Mappings {
                    from: "norn.erpnext.guard.accounting.period.closed",
                    relation: "equivalent",
                    to: &["norn.finance.guard.period.closed"],
                },
                Mappings {
                    from: "norn.erpnext.guard.customer.disabled",
                    relation: "subsumed_by",
                    to: &["norn.finance.guard.party.disabled"],
                },
                Mappings {
                    from: "norn.erpnext.guard.journal.unbalanced",
                    relation: "subsumed_by",
                    to: &["norn.finance.guard.entry.unbalanced"],
                },
                Mappings {
                    from: "norn.erpnext.guard.supplier.on.hold",
                    relation: "subsumed_by",
                    to: &["norn.finance.guard.party.disabled"],
                },
                Mappings {
                    from: "norn.erpnext.item",
                    relation: "subsumed_by",
                    to: &["norn.core.resource.type"],
                },
                Mappings {
                    from: "norn.erpnext.journal.entry",
                    relation: "subsumed_by",
                    to: &["norn.finance.accounting.transaction"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.cancel",
                    relation: "subsumes",
                    to: &["norn.finance.payment.reverse"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.currency",
                    relation: "subsumes",
                    to: &["norn.finance.payment.currency"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.paid.amount",
                    relation: "subsumes",
                    to: &["norn.finance.payment.amount"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.party",
                    relation: "subsumes",
                    to: &["norn.finance.payment.party"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.payment.type",
                    relation: "subsumes",
                    to: &["norn.finance.payment.direction"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.posting.date",
                    relation: "subsumes",
                    to: &["norn.finance.payment.date.posting"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.reference",
                    relation: "subsumes",
                    to: &["norn.finance.payment.allocation"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.reference.allocated.amount",
                    relation: "subsumes",
                    to: &["norn.finance.payment.allocation.amount"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.reference.reference.name",
                    relation: "subsumes",
                    to: &["norn.finance.payment.allocation.invoice"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.submit",
                    relation: "subsumes",
                    to: &["norn.finance.payment.post"],
                },
                Mappings {
                    from: "norn.erpnext.payment.entry.unallocated.amount",
                    relation: "subsumes",
                    to: &["norn.finance.payment.amount.unallocated"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.cancel",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.reverse"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.currency",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.currency"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.customer",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.party"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.due.date",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.date.due"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.grand.total",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.total"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.is.return",
                    relation: "derived",
                    to: &["norn.finance.invoice.amount.total"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.item",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.line"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.item.amount",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.line.amount"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.item.item.code",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.line.resource"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.item.qty",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.line.quantity"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.net.total",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.net"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.outstanding.amount",
                    relation: "derived",
                    to: &[
                        "norn.finance.invoice.amount.total",
                        "norn.finance.payment.allocation.amount",
                    ],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.posting.date",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.date.posting"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.submit",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.post"],
                },
                Mappings {
                    from: "norn.erpnext.sales.invoice.total.taxes",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.tax"],
                },
                Mappings {
                    from: "norn.erpnext.sales.order",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order"],
                },
                Mappings {
                    from: "norn.erpnext.sales.order.customer",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order.party"],
                },
                Mappings {
                    from: "norn.erpnext.sales.order.grand.total",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order.amount.total"],
                },
                Mappings {
                    from: "norn.erpnext.stock.entry",
                    relation: "subsumed_by",
                    to: &["norn.core.event"],
                },
                Mappings {
                    from: "norn.erpnext.supplier",
                    relation: "subsumed_by",
                    to: &["norn.core.agent"],
                },
            ],
            system_specific: &[
                "norn.erpnext.customer.customer.group",
                "norn.erpnext.delivery.note.is.return",
                "norn.erpnext.item.has.variants",
                "norn.erpnext.journal.entry.voucher.type",
                "norn.erpnext.sales.invoice.is.pos",
                "norn.erpnext.sales.invoice.update.stock",
                "norn.erpnext.stock.entry.purpose",
                "norn.erpnext.supplier.supplier.group",
            ],
            canon_gap: &[
                "norn.erpnext.customer.customer.type",
                "norn.erpnext.delivery.note.customer",
                "norn.erpnext.item.stock.uom",
                "norn.erpnext.item.valuation.method",
                "norn.erpnext.journal.entry.total.credit",
                "norn.erpnext.journal.entry.total.debit",
                "norn.erpnext.payment.entry",
                "norn.erpnext.sales.invoice.status",
                "norn.erpnext.sales.order.per.billed",
                "norn.erpnext.sales.order.per.delivered",
                "norn.erpnext.sales.order.status",
            ],
            non_conforming: &[],
        },
        Projection {
            id: "norn.link.odoo.canon",
            from_pack: "norn.ontology-pack.odoo",
            to_pack: "norn.ontology-pack.canon",
            counts: Counts {
                terms: 42,
                mapped: 27,
                system_specific: 3,
                canon_gaps: 11,
                non_conforming: 1,
            },
            evidence: &[
                "registry/packs/odoo/odoo.link.ts",
                "registry/packs/odoo/artifacts/norn.link.odoo.canon.json",
                "registry/packs/odoo/artifacts/norn.ontology-pack.odoo.json",
                "registry/packs/canon/artifacts/norn.ontology-pack.canon.json",
            ],
            mappings: &[
                Mappings {
                    from: "norn.odoo.account.move",
                    relation: "subsumes",
                    to: &["norn.finance.invoice"],
                },
                Mappings {
                    from: "norn.odoo.account.move.action.post",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.post"],
                },
                Mappings {
                    from: "norn.odoo.account.move.amount.residual",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.amount.outstanding"],
                },
                Mappings {
                    from: "norn.odoo.account.move.amount.tax",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.amount.tax"],
                },
                Mappings {
                    from: "norn.odoo.account.move.amount.total",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.amount.total"],
                },
                Mappings {
                    from: "norn.odoo.account.move.amount.untaxed",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.amount.net"],
                },
                Mappings {
                    from: "norn.odoo.account.move.currency.id",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.currency"],
                },
                Mappings {
                    from: "norn.odoo.account.move.date",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.date.posting"],
                },
                Mappings {
                    from: "norn.odoo.account.move.gives.rise.to",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.gives.rise.to"],
                },
                Mappings {
                    from: "norn.odoo.account.move.invoice.date.due",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.date.due"],
                },
                Mappings {
                    from: "norn.odoo.account.move.line",
                    relation: "equivalent",
                    to: &["norn.finance.ledger.entry"],
                },
                Mappings {
                    from: "norn.odoo.account.move.partner.id",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.party"],
                },
                Mappings {
                    from: "norn.odoo.account.move.posting",
                    relation: "subsumed_by",
                    to: &["norn.finance.accounting.transaction"],
                },
                Mappings {
                    from: "norn.odoo.account.move.reverse",
                    relation: "subsumes",
                    to: &["norn.finance.invoice.reverse"],
                },
                Mappings {
                    from: "norn.odoo.account.payment.action.post",
                    relation: "subsumes",
                    to: &["norn.finance.payment.post"],
                },
                Mappings {
                    from: "norn.odoo.account.payment.amount",
                    relation: "subsumes",
                    to: &["norn.finance.payment.amount"],
                },
                Mappings {
                    from: "norn.odoo.account.payment.date",
                    relation: "subsumes",
                    to: &["norn.finance.payment.date.posting"],
                },
                Mappings {
                    from: "norn.odoo.account.payment.partner.id",
                    relation: "subsumes",
                    to: &["norn.finance.payment.party"],
                },
                Mappings {
                    from: "norn.odoo.account.payment.payment.type",
                    relation: "subsumes",
                    to: &["norn.finance.payment.direction"],
                },
                Mappings {
                    from: "norn.odoo.product.product",
                    relation: "subsumed_by",
                    to: &["norn.core.resource.type"],
                },
                Mappings {
                    from: "norn.odoo.res.partner",
                    relation: "subsumes",
                    to: &["norn.core.agent"],
                },
                Mappings {
                    from: "norn.odoo.sale.order",
                    relation: "subsumes",
                    to: &["norn.commerce.order"],
                },
                Mappings {
                    from: "norn.odoo.sale.order.amount.total",
                    relation: "subsumes",
                    to: &["norn.commerce.order.amount.total"],
                },
                Mappings {
                    from: "norn.odoo.sale.order.partner.id",
                    relation: "subsumes",
                    to: &["norn.commerce.order.party"],
                },
                Mappings {
                    from: "norn.odoo.stock.move",
                    relation: "subsumed_by",
                    to: &["norn.core.event"],
                },
                Mappings {
                    from: "norn.odoo.stock.move.product.uom.qty",
                    relation: "subsumed_by",
                    to: &["norn.core.resource.quantity"],
                },
                Mappings {
                    from: "norn.odoo.stock.picking",
                    relation: "subsumed_by",
                    to: &["norn.core.event.transfer"],
                },
            ],
            system_specific: &[
                "norn.odoo.account.move.move.type",
                "norn.odoo.res.partner.type",
                "norn.odoo.stock.picking.picking.type.id",
            ],
            canon_gap: &[
                "norn.odoo.account.move.invoice.date",
                "norn.odoo.account.move.line.credit",
                "norn.odoo.account.move.line.debit",
                "norn.odoo.account.move.payment.state",
                "norn.odoo.account.move.state",
                "norn.odoo.account.payment",
                "norn.odoo.product.product.default.code",
                "norn.odoo.res.partner.is.company",
                "norn.odoo.sale.order.invoice.status",
                "norn.odoo.sale.order.state",
                "norn.odoo.stock.picking.partner.id",
            ],
            non_conforming: &["norn.odoo.account.move.button.draft"],
        },
        Projection {
            id: "norn.link.shopify.canon",
            from_pack: "norn.ontology-pack.shopify",
            to_pack: "norn.ontology-pack.canon",
            counts: Counts {
                terms: 35,
                mapped: 14,
                system_specific: 5,
                canon_gaps: 16,
                non_conforming: 0,
            },
            evidence: &[
                "registry/packs/shopify/shopify.link.ts",
                "registry/packs/shopify/artifacts/norn.link.shopify.canon.json",
                "registry/packs/shopify/artifacts/norn.ontology-pack.shopify.json",
                "registry/packs/canon/artifacts/norn.ontology-pack.canon.json",
            ],
            mappings: &[
                Mappings {
                    from: "norn.shopify.customer",
                    relation: "subsumed_by",
                    to: &["norn.core.agent"],
                },
                Mappings {
                    from: "norn.shopify.fulfillment",
                    relation: "subsumed_by",
                    to: &["norn.core.event.transfer"],
                },
                Mappings {
                    from: "norn.shopify.order",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order"],
                },
                Mappings {
                    from: "norn.shopify.order.customer",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order.party"],
                },
                Mappings {
                    from: "norn.shopify.order.gives.rise.to",
                    relation: "subsumed_by",
                    to: &["norn.core.commitment.gives.rise.to"],
                },
                Mappings {
                    from: "norn.shopify.order.receivable",
                    relation: "subsumed_by",
                    to: &["norn.core.claim"],
                },
                Mappings {
                    from: "norn.shopify.order.receivable.currency.code",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.currency"],
                },
                Mappings {
                    from: "norn.shopify.order.receivable.subtotal.price",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.net"],
                },
                Mappings {
                    from: "norn.shopify.order.receivable.total.outstanding",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.outstanding"],
                },
                Mappings {
                    from: "norn.shopify.order.receivable.total.tax",
                    relation: "subsumed_by",
                    to: &["norn.finance.invoice.amount.tax"],
                },
                Mappings {
                    from: "norn.shopify.order.total.price",
                    relation: "subsumed_by",
                    to: &["norn.commerce.order.amount.total"],
                },
                Mappings {
                    from: "norn.shopify.product",
                    relation: "subsumed_by",
                    to: &["norn.core.resource.type"],
                },
                Mappings {
                    from: "norn.shopify.product.variant",
                    relation: "subsumed_by",
                    to: &["norn.core.resource.type"],
                },
                Mappings {
                    from: "norn.shopify.refund",
                    relation: "subsumed_by",
                    to: &["norn.core.event.transfer"],
                },
            ],
            system_specific: &[
                "norn.shopify.customer.state",
                "norn.shopify.fulfillment.status",
                "norn.shopify.product.product.type",
                "norn.shopify.transaction.kind",
                "norn.shopify.transaction.status",
            ],
            canon_gap: &[
                "norn.shopify.customer.email",
                "norn.shopify.fulfillment.create",
                "norn.shopify.order.cancel",
                "norn.shopify.order.cancelled.at",
                "norn.shopify.order.created.at",
                "norn.shopify.order.display.fulfillment.status",
                "norn.shopify.order.line.item",
                "norn.shopify.order.line.item.original.total",
                "norn.shopify.order.line.item.quantity",
                "norn.shopify.order.line.item.variant",
                "norn.shopify.order.mark.as.paid",
                "norn.shopify.order.receivable.display.financial.status",
                "norn.shopify.product.variant.sku",
                "norn.shopify.refund.create",
                "norn.shopify.transaction",
                "norn.shopify.transaction.amount",
            ],
            non_conforming: &[],
        },
    ],
};
