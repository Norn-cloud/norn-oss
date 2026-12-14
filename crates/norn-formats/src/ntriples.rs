//! A bounded N-Triples reader (RDF 1.1 N-Triples): the input form of the OWL
//! reader. Any RDF serialization reaches it through a pinned normaliser that
//! writes canonical, sorted N-Triples, so this reader only has to read one
//! line-based grammar: no XML, no DTD, no entity expansion, no network.
//!
//! Hostile input is refused with a message, never a panic: more than
//! [`MAX_TRIPLES`] statements, a line over [`MAX_LINE_BYTES`], a relative or
//! malformed IRI, a bad escape, or trailing content after the final `.`.

use std::fmt;

/// The most statements one graph may hold.
pub const MAX_TRIPLES: usize = 2_000_000;
/// The longest admitted line, in bytes.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// The largest admitted document, in bytes.
pub const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

/// One RDF term.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Term {
    /// An absolute IRI.
    Iri(String),
    /// A blank node label (without `_:`).
    Blank(String),
    /// A literal: lexical form, datatype IRI, and language tag (for
    /// `rdf:langString`).
    Literal {
        /// The lexical form, unescaped.
        value: String,
        /// The datatype IRI (`xsd:string` when none was written).
        datatype: String,
        /// The language tag, lower-cased.
        language: Option<String>,
    },
}

/// `xsd:string`.
pub const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
/// `rdf:langString`.
pub const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

impl Term {
    /// The IRI, when the term is one.
    #[must_use]
    pub fn iri(&self) -> Option<&str> {
        match self {
            Self::Iri(iri) => Some(iri),
            Self::Blank(_) | Self::Literal { .. } => None,
        }
    }

    /// Whether the term is a blank node.
    #[must_use]
    pub const fn is_blank(&self) -> bool {
        matches!(self, Self::Blank(_))
    }
}

impl fmt::Display for Term {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Iri(iri) => write!(formatter, "<{iri}>"),
            Self::Blank(label) => write!(formatter, "_:{label}"),
            Self::Literal {
                value,
                datatype,
                language,
            } => {
                write!(formatter, "{value:?}")?;
                match language {
                    Some(language) => write!(formatter, "@{language}"),
                    None if datatype == XSD_STRING => Ok(()),
                    None => write!(formatter, "^^<{datatype}>"),
                }
            }
        }
    }
}

/// One statement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Triple {
    /// An IRI or blank node.
    pub subject: Term,
    /// An IRI.
    pub predicate: String,
    /// Any term.
    pub object: Term,
}

/// Parse an N-Triples document using `oxttl::NTriplesParser`. Comments and
/// blank lines are skipped; duplicate statements are kept once.
///
/// # Errors
///
/// A message naming the 1-based line of the first defect.
pub fn parse(bytes: &[u8]) -> Result<Vec<Triple>, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("document exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let text = std::str::from_utf8(bytes).map_err(|error| format!("not UTF-8: {error}"))?;
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("line {number}: longer than {MAX_LINE_BYTES} bytes"));
        }
    }
    let mut triples = Vec::new();
    for result in oxttl::NTriplesParser::new().for_slice(bytes) {
        let triple = result.map_err(|error| {
            let line = error.location().start.line.saturating_add(1);
            let detail = error.to_string();
            if detail.contains("No scheme found") || detail.contains("relative IRI") {
                format!("line {line}: IRI is not absolute ({detail})")
            } else {
                format!("line {line}: {detail}")
            }
        })?;
        let subject = match triple.subject {
            oxrdf::NamedOrBlankNode::NamedNode(iri) => {
                let s = iri.into_string();
                validate_absolute_iri(&s)?;
                Term::Iri(s)
            }
            oxrdf::NamedOrBlankNode::BlankNode(blank) => Term::Blank(blank.into_string()),
        };
        let predicate = triple.predicate.into_string();
        validate_absolute_iri(&predicate)?;
        let object = match triple.object {
            oxrdf::Term::NamedNode(iri) => {
                let s = iri.into_string();
                validate_absolute_iri(&s)?;
                Term::Iri(s)
            }
            oxrdf::Term::BlankNode(blank) => Term::Blank(blank.into_string()),
            oxrdf::Term::Literal(literal) => {
                let value = literal.value().to_owned();
                let datatype = literal.datatype().as_str().to_owned();
                validate_absolute_iri(&datatype)?;
                let language = literal.language().map(str::to_ascii_lowercase);
                Term::Literal {
                    value,
                    datatype,
                    language,
                }
            }
        };
        triples.push(Triple {
            subject,
            predicate,
            object,
        });
        if triples.len() > MAX_TRIPLES {
            return Err(format!("more than {MAX_TRIPLES} statements"));
        }
    }
    triples.sort();
    triples.dedup();
    Ok(triples)
}

fn validate_absolute_iri(iri: &str) -> Result<(), String> {
    let scheme = iri.split_once(':').map(|(scheme, _)| scheme);
    if !scheme.is_some_and(|scheme| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    }) {
        return Err(format!("IRI <{iri}> is not absolute"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    #[hegel::test(crate::hegel_cases(256))]
    fn printed_statements_round_trip_as_a_set(tc: hegel::TestCase) {
        let text = gs::from_regex(r#"[a-zé0-9 \n\t\r"\\]{0,24}"#);
        let pairs = hegel::tuples!(text, gs::integers::<u8>().max_value(3));
        let values = tc.draw(gs::vecs(pairs).min_size(1).max_size(15));
        let mut triples = Vec::new();
        let mut doc = String::new();
        for (value, kind) in values {
            let datatype = if kind == 2 { RDF_LANG_STRING } else { "urn:x" };
            let object = match kind {
                0 => Term::Blank("node".into()),
                1 => Term::Iri("urn:object".into()),
                _ => Term::Literal {
                    value,
                    datatype: datatype.into(),
                    language: (kind == 2).then(|| "en".into()),
                },
            };
            let subject = Term::Blank("subject".into());
            let line = format!("{subject} <urn:p> {object} .\n");
            doc.push_str(&line.repeat(2));
            triples.push(Triple {
                subject,
                predicate: "urn:p".into(),
                object,
            });
        }
        triples.sort();
        triples.dedup();
        assert_eq!(parse(doc.as_bytes()), Ok(triples));
    }
}
