//! Connector `pull` and `webhook` extension shapes, closed member by member
//! before they lower to `norn.pull/1` and `norn.webhook/1`.

use tsrs_ast::Node;
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::DefinitionCompiler;
use super::types::CompileError;

impl DefinitionCompiler<'_> {
    pub(super) fn validate_connector_webhook(
        &self,
        checker: &mut Checker,
        webhook: P<Node>,
    ) -> Result<(), CompileError> {
        let m = self.closed_record(checker, webhook, &["bindings"], &["bindings"])?;
        for binding in self.list(checker, Self::member(&m, "bindings", webhook)?)? {
            let keys = ["resourceId", "mapping", "dataset", "idPath", "signature"];
            let b = self.closed_record(checker, binding, &keys, &keys)?;
            let mapping = ["artifactId", "version"];
            self.closed_record(
                checker,
                Self::member(&b, "mapping", binding)?,
                &mapping,
                &mapping,
            )?;
            let signature = ["algorithm", "header", "secretRef", "encoding", "prefix"];
            let required = signature.get(..4).unwrap_or(&signature);
            let node = Self::member(&b, "signature", binding)?;
            self.closed_record(checker, node, &signature, required)?;
        }
        Ok(())
    }

    pub(super) fn validate_connector_pull(
        &self,
        checker: &mut Checker,
        pull: P<Node>,
    ) -> Result<(), CompileError> {
        let m = self.closed_record(
            checker,
            pull,
            &["source", "pipeline", "feeds", "token"],
            &["source", "pipeline", "feeds"],
        )?;
        if let Some(tok) = m.get("token") {
            self.closed_record(checker, tok, &["header", "prefix"], &["header"])?;
        }
        for feed in self.list(checker, Self::member(&m, "feeds", pull)?)? {
            self.validate_connector_pull_feed(checker, feed)?;
        }
        Ok(())
    }

    fn validate_connector_pull_feed(
        &self,
        checker: &mut Checker,
        feed: P<Node>,
    ) -> Result<(), CompileError> {
        let f = self.closed_record(
            checker,
            feed,
            &[
                "dataset",
                "request",
                "itemsPath",
                "paging",
                "idPath",
                "versionPath",
                "fields",
                "initial",
                "mode",
                "versionKind",
            ],
            &[
                "dataset",
                "request",
                "itemsPath",
                "paging",
                "idPath",
                "versionPath",
                "fields",
                "initial",
            ],
        )?;
        if let Some(mode) = f.get("mode") {
            let v = self.string(checker, mode)?;
            if v != "full_snapshot" && v != "patch" {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!("unknown pull feed mode {v}"),
                    mode,
                ));
            }
        }
        if let Some(vk) = f.get("versionKind") {
            let v = self.string(checker, vk)?;
            if !matches!(
                v.as_str(),
                "lexicographical" | "int64" | "uint64" | "rfc3339"
            ) {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!("unknown pull feed versionKind {v}"),
                    vk,
                ));
            }
        }
        self.closed_record(
            checker,
            Self::member(&f, "request", feed)?,
            &["method", "path", "query", "headers", "body"],
            &["method", "path"],
        )?;
        self.validate_connector_pull_paging(checker, Self::member(&f, "paging", feed)?)?;
        let init_node = Self::member(&f, "initial", feed)?;
        let init = self.closed_record(
            checker,
            init_node,
            &["version", "id", "idDecimal"],
            &["version"],
        )?;
        if init.has("id") == init.has("idDecimal") {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "pull feed initial must declare exactly one of id or idDecimal",
                init_node,
            ));
        }
        if let Some(id_dec) = init.get("idDecimal") {
            self.string(checker, id_dec)?;
        }
        Ok(())
    }

    fn validate_connector_pull_paging(
        &self,
        checker: &mut Checker,
        paging_node: P<Node>,
    ) -> Result<(), CompileError> {
        let paging = self.closed_record(
            checker,
            paging_node,
            &[
                "kind",
                "size",
                "nextCursorPath",
                "hasNextPath",
                "cursorPath",
                "cursorParam",
                "resultsParam",
                "pageSize",
                "limitParam",
                "offsetParam",
                "pageParam",
                "pageSizeParam",
                "startPage",
            ],
            &["kind"],
        )?;
        let kind = self.string(checker, Self::member(&paging, "kind", paging_node)?)?;
        let link = ["kind", "size", "cursorParam", "resultsParam"];
        let page = [
            "kind",
            "pageSize",
            "pageParam",
            "pageSizeParam",
            "startPage",
        ];
        let (fields, required): (&[&str], usize) = match kind.as_str() {
            "keyset" | "snapshot" => (&["kind", "size"], 2),
            "cursor" => (&["kind", "size", "nextCursorPath", "hasNextPath"], 4),
            "last_item" => (&["kind", "size", "cursorPath", "hasNextPath"], 4),
            "token" => (&["kind", "size", "nextCursorPath"], 3),
            "link_header" => (&link, 3),
            "offset" => (&["kind", "pageSize", "limitParam", "offsetParam"], 4),
            "page" => (&page, 4),
            _ => {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!("unknown paging kind {kind}"),
                    paging_node,
                ));
            }
        };
        let required = fields.get(..required).unwrap_or(fields);
        self.closed_record(checker, paging_node, fields, required)?;
        Ok(())
    }
}
