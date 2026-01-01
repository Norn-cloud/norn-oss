import { Norn } from "@norn/authoring"










export const ScansConnector = Norn.connector({
  id: "docs.scans.connector",
  title: "Scanned-document extractor reads",
  version: "0.1.0",
  auth: {kind: "none"},
  resources: [
    {
      kind: "delta",
      resourceId: "extractions",
      endpoint: "/extractions",
      sinceParam: "after",
      updatedAtPath: "/version",
      itemsPath: "/rows"
    }
  ],
  mappings: [],
  pull: {
    source: "synthetic-scans",
    pipeline: "norn-pull/1+docs.scans.connector@0.1.0",
    feeds: [
      {
        dataset: "Scanned Document",
        request: {
          method: "POST",
          path: "/extractions",
          body: {after: ["{{version}}", "{{id}}"], limit: "{{size}}"}
        },
        itemsPath: "/rows",
        paging: {kind: "keyset", size: 100},
        idPath: "/id",
        versionPath: "/version",
        fields: {
          name: "/name",
          doc_number: "/doc_number",
          kind: "/kind",
          vendor: "/vendor",
          issued_on: "/issued_on",
          currency: "/currency",
          total: "/total",
          line_count: "/line_count",
          ledger_ref: "/ledger_ref",
          document_uri: "/document_uri",
          document_digest: "/document_digest",
          media_type: "/media_type",
          extractor: "/extractor",
          extractor_version: "/extractor_version",
          lines: "/lines",
          evidence: "/evidence"
        },
        initial: {version: "", id: ""}
      }
    ]
  }
})
