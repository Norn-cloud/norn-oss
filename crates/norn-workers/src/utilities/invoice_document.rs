use std::fmt::{self, Write as _};

use jiff::civil::Date;
use serde::Serialize;

use super::{
    invoice::{Rounding, vat},
    render::{self, Bilingual, Format, Report, ReportRow, XmlEscaped},
};
use crate::{Artifact, Result, WorkerError, canonical_json, invalid};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Party {
    pub name: Bilingual,
    pub country: String,
    pub vat_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct InvoiceLine {
    pub id: String,
    pub description: Bilingual,
    pub quantity: u32,
    pub unit_price_minor: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Invoice {
    pub id: String,
    pub issue_date: Date,
    pub payment_due: Date,
    /// ISO currency with two minor-unit decimal digits.
    pub currency: String,
    pub seller: Party,
    pub buyer: Party,
    /// One VAT rate applies to every line in this invoice.
    pub vat_basis_points: u32,
    pub lines: Vec<InvoiceLine>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Totals {
    pub net_minor: i64,
    pub vat_minor: i64,
    pub gross_minor: i64,
}

impl Invoice {
    /// Validate the single-VAT-rate invoice model and compute payable totals.
    pub fn totals(&self, rounding: Rounding) -> Result<Totals> {
        if self.lines.len() > 200 {
            return Err(WorkerError::Limit("invoice lines"));
        }
        if self.id.trim().is_empty()
            || self.payment_due < self.issue_date
            || !currency_code(&self.currency, 3)
            || self.lines.is_empty()
            || self.vat_basis_points > 10_000
            || [&self.seller, &self.buyer]
                .iter()
                .any(|party| !currency_code(&party.country, 2) || party.name.en.trim().is_empty())
            || (self.vat_basis_points > 0 && self.seller.vat_id.trim().is_empty())
        {
            return Err(invalid(
                "invoice",
                "invalid identity, parties, dates, currency or VAT rate",
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        let net = self.lines.iter().try_fold(0_i64, |total, line| {
            if line.id.trim().is_empty()
                || line.description.en.trim().is_empty()
                || line.quantity == 0
                || !ids.insert(&line.id)
            {
                return Err(invalid(
                    "invoice line",
                    "expected distinct IDs, names, and positive quantities",
                ));
            }
            total
                .checked_add(line_extension(line)?)
                .ok_or_else(|| invalid("invoice", "net amount overflow"))
        })?;
        let tax = vat(net, self.vat_basis_points, rounding)?;
        let gross = net
            .checked_add(tax)
            .ok_or_else(|| invalid("invoice", "payable amount overflow"))?;
        Ok(Totals {
            net_minor: net,
            vat_minor: tax,
            gross_minor: gross,
        })
    }

    /// Render a human-readable invoice from the same totals used for UBL.
    pub fn render(&self, rounding: Rounding, format: Format<'_>) -> Result<Artifact> {
        let totals = self.totals(rounding)?;
        let mut rows = vec![
            row(("Invoice", "الفاتورة"), value(&self.id)),
            row(("Seller", "البائع"), self.seller.name.clone()),
            row(("Buyer", "المشتري"), self.buyer.name.clone()),
            row(
                ("Issued", "تاريخ الإصدار"),
                value(&self.issue_date.to_string()),
            ),
            row(
                ("Due", "تاريخ الاستحقاق"),
                value(&self.payment_due.to_string()),
            ),
        ];
        for line in &self.lines {
            let extended = line_extension(line)?;
            let amount = format!("{} · {} {}", line.quantity, Money(extended), self.currency);
            rows.push(ReportRow {
                label: line.description.clone(),
                value: value(&amount),
            });
        }
        for (en, ar, amount) in [
            ("Subtotal", "المجموع الفرعي", totals.net_minor),
            ("VAT", "الضريبة", totals.vat_minor),
            ("Amount due", "المبلغ المستحق", totals.gross_minor),
        ] {
            rows.push(row(
                (en, ar),
                value(&format!("{} {}", Money(amount), self.currency)),
            ));
        }
        render::report(
            &Report {
                title: value_pair("Invoice", "فاتورة"),
                rows,
            },
            format,
        )
    }

    /// Generate a UBL 2.1 invoice with one VAT subtotal and no allowances or
    /// charges. Jurisdiction-specific fields can be added by the caller.
    pub fn ubl(&self, rounding: Rounding) -> Result<Artifact> {
        let totals = self.totals(rounding)?;
        let mut xml = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<Invoice xmlns=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2\" ",
            "xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\" ",
            "xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">",
        ));
        let _written = write!(
            xml,
            "<cbc:UBLVersionID>2.1</cbc:UBLVersionID><cbc:ID>{}</cbc:ID><cbc:IssueDate>{}</cbc:IssueDate><cbc:DueDate>{}</cbc:DueDate><cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode><cbc:DocumentCurrencyCode>{}</cbc:DocumentCurrencyCode>",
            XmlEscaped(&self.id),
            self.issue_date,
            self.payment_due,
            self.currency
        );
        party_xml(&mut xml, "AccountingSupplierParty", &self.seller);
        party_xml(&mut xml, "AccountingCustomerParty", &self.buyer);
        xml.push_str("<cac:TaxTotal>");
        amount(&mut xml, "TaxAmount", &self.currency, totals.vat_minor);
        xml.push_str("<cac:TaxSubtotal>");
        amount(&mut xml, "TaxableAmount", &self.currency, totals.net_minor);
        amount(&mut xml, "TaxAmount", &self.currency, totals.vat_minor);
        tax_xml(&mut xml, "TaxCategory", self.vat_basis_points);
        xml.push_str("</cac:TaxSubtotal></cac:TaxTotal><cac:LegalMonetaryTotal>");
        for (tag, value) in [
            ("LineExtensionAmount", totals.net_minor),
            ("TaxExclusiveAmount", totals.net_minor),
            ("TaxInclusiveAmount", totals.gross_minor),
            ("PayableAmount", totals.gross_minor),
        ] {
            amount(&mut xml, tag, &self.currency, value);
        }
        xml.push_str("</cac:LegalMonetaryTotal>");
        for line in &self.lines {
            let _written = write!(
                xml,
                "<cac:InvoiceLine><cbc:ID>{}</cbc:ID><cbc:InvoicedQuantity unitCode=\"C62\">{}</cbc:InvoicedQuantity>",
                XmlEscaped(&line.id),
                line.quantity
            );
            amount(
                &mut xml,
                "LineExtensionAmount",
                &self.currency,
                line_extension(line)?,
            );
            let _written = write!(
                xml,
                "<cac:Item><cbc:Name>{}</cbc:Name>",
                XmlEscaped(&line.description.en)
            );
            tax_xml(&mut xml, "ClassifiedTaxCategory", self.vat_basis_points);
            xml.push_str("</cac:Item><cac:Price>");
            amount(
                &mut xml,
                "PriceAmount",
                &self.currency,
                i64::from(line.unit_price_minor),
            );
            xml.push_str("</cac:Price></cac:InvoiceLine>");
        }
        xml.push_str("</Invoice>");
        let source = canonical_json("UBL invoice provenance", self)?;
        crate::limit_input(&source)?;
        let losses = vec![crate::loss(
            crate::LossKind::UnsupportedContent,
            "UBL invoice",
            "bilingual display labels use English in UBL",
        )];
        Ok(Artifact::new(&source, xml.into_bytes(), losses))
    }
}

fn line_extension(line: &InvoiceLine) -> Result<i64> {
    i64::from(line.quantity)
        .checked_mul(i64::from(line.unit_price_minor))
        .ok_or_else(|| invalid("invoice line", "line amount overflow"))
}

fn currency_code(code: &str, length: usize) -> bool {
    code.len() == length && code.bytes().all(|ch| ch.is_ascii_uppercase())
}

fn row(label: (&str, &str), value: Bilingual) -> ReportRow {
    ReportRow {
        label: value_pair(label.0, label.1),
        value,
    }
}

fn value(text: &str) -> Bilingual {
    value_pair(text, text)
}

fn value_pair(en: &str, ar: &str) -> Bilingual {
    Bilingual {
        en: en.to_owned(),
        ar: ar.to_owned(),
    }
}

struct Money(i64);

impl fmt::Display for Money {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 0 {
            formatter.write_str("-")?;
        }
        let amount = self.0.unsigned_abs();
        write!(formatter, "{}.{:02}", amount / 100, amount % 100)
    }
}

fn amount(xml: &mut String, tag: &str, currency: &str, value: i64) {
    let _written = write!(
        xml,
        "<cbc:{tag} currencyID=\"{currency}\">{}</cbc:{tag}>",
        Money(value)
    );
}

fn party_xml(xml: &mut String, tag: &str, party: &Party) {
    let _written = write!(
        xml,
        "<cac:{tag}><cac:Party><cac:PostalAddress><cac:Country><cbc:IdentificationCode>{}</cbc:IdentificationCode></cac:Country></cac:PostalAddress>",
        party.country
    );
    if !party.vat_id.is_empty() {
        let _written = write!(
            xml,
            "<cac:PartyTaxScheme><cbc:CompanyID>{}</cbc:CompanyID><cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:PartyTaxScheme>",
            XmlEscaped(&party.vat_id)
        );
    }
    let _written = write!(
        xml,
        "<cac:PartyLegalEntity><cbc:RegistrationName>{}</cbc:RegistrationName></cac:PartyLegalEntity></cac:Party></cac:{tag}>",
        XmlEscaped(&party.name.en)
    );
}

fn tax_xml(xml: &mut String, tag: &str, rate: u32) {
    let category = if rate == 0 { "Z" } else { "S" };
    let _written = write!(
        xml,
        "<cac:{tag}><cbc:ID>{category}</cbc:ID><cbc:Percent>{}</cbc:Percent><cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:{tag}>",
        Money(i64::from(rate))
    );
}
