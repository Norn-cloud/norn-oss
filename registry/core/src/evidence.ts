import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const SourceEvidence = Norn.interfaceType({
  name: "norn.SourceEvidence",
  title: "Source document evidence",
  version: "0.1.0",
  description: "Where one extracted value was read: the document (its URI and the SHA-256 of its exact bytes), the page and box, the text span the extractor read, and which extractor at which version read it, with its own confidence.",
  properties: Schema.Struct({
    subject_property: Schema.String,
    subject_type: Schema.NullOr(Schema.String),
    subject_key: Schema.NullOr(Schema.String),
    document_uri: Schema.String,
    document_digest: Schema.String,
    media_type: Schema.String,
    page: Schema.Int,
    bbox_x: Norn.decimal(4),
    bbox_y: Norn.decimal(4),
    bbox_w: Norn.decimal(4),
    bbox_h: Norn.decimal(4),
    text: Schema.String,
    extractor: Schema.String,
    extractor_version: Schema.String,
    confidence_bp: Schema.NullOr(Schema.Int),
  }),
})

/**
 * Where a document came from and how it was read: the bytes (URI and
 * SHA-256), their media type, and the extractor at its version. This is scan
 * provenance, not what the document says; a renderer shows it with the
 * evidence and in technical views, not among the document's facts.
 */
export const SourceDocument = Norn.interfaceType({
  name: "norn.SourceDocument",
  title: "Scanned source provenance",
  version: "0.1.0",
  description: "The document bytes a record was read from (URI, SHA-256 and media type) and the extractor and version that read them.",
  properties: Schema.Struct({
    document_uri: Schema.String,
    document_digest: Schema.String,
    media_type: Schema.String,
    extractor: Schema.String,
    extractor_version: Schema.String,
  }),
})
