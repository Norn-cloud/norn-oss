use super::search::{imports_only, owned_body, same_method};
use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

const RUNTIME: &str = "crates/norn-api/src/runtime.rs";
const AUTHORITY: &str = "crates/norn-api/src/runtime/disclosure.rs";
const CACHE: &str = "crates/norn-cell-rivet/src/disclosure_cache.rs";
const ACCESS: &str = "crates/norn-cell-rivet/src/access.rs";
const ACTOR: &str = "crates/norn-cell-rivet/src/search_actor.rs";
const MEANING: &str = "crates/norn-cell-rivet/src/meaning.rs";
const FOLLOW: &str = "crates/norn-cell-rivet/src/search_follow.rs";
const FIELDS: &str = "crates/norn-cell/src/search/types.rs";

fn exact(file: &syn::File, name: &'static str, template: &str) -> bool {
    body(file, name).is_some_and(|block| {
        syn::parse_str::<syn::Block>(template).is_ok_and(|wanted| wanted == *block)
    })
}

fn ends_with(block: &syn::Block, template: &str) -> bool {
    syn::parse_str::<syn::Block>(template).is_ok_and(|wanted| block.stmts.ends_with(&wanted.stmts))
}

fn binds_projection_batch(file: &syn::File) -> bool {
    syn::parse_str::<syn::Item>("pub const MAX_PROJECTION_KEYS: usize = 64;")
        .is_ok_and(|limit| file.items.contains(&limit))
        && exact(
            file,
            "valid_projection_key",
            r#"{
        !matches!(ty, "" | "." | "..") && !matches!(id, "" | "." | "..")
    }"#,
        )
        && exact(
            file,
            "project_batch",
            r#"{
        use crate::authz::{AccessRequest, Authorizer, Operation, read_denied};
        use crate::live::LiveCell as _;
        let actor = actor
            .filter(|a| a.verified && a.is_valid())
            .ok_or_else(read_denied)?;
        let _one_time = self.clock.hold();
        let scope = self.scope();
        if request.query
            != format!(
                "orgId={}&environmentId={}",
                scope.org_id, scope.environment_id
            )
        {
            return Err(read_denied());
        }
        with_actor(Some(actor), || {
            PolicyEngine::new().authorize(&AccessRequest {
                scope,
                actor: Some(&actor.user_id),
                operation: Operation::QueryStorage,
            })?;
            self.host.cell().map(drop)
        })?;
        let keys: Vec<(String, String)> = serde_json::from_str(&request.body)
            .map_err(|_err| Refusal::invalid("invalid projection keys"))?;
        if keys.is_empty()
            || keys.len() > MAX_PROJECTION_KEYS
            || keys.iter().any(|(ty, id)| !valid_projection_key(ty, id))
        {
            return Err(Refusal::invalid("invalid projection batch size"));
        }
        let revision = || -> Result<(ProjectionRevision, Option<String>), Refusal> {
            with_actor(Some(actor), || {
                let rules = self.rules();
                let unavailable = || Refusal::host("projection revision unavailable");
                let head = self.host.cell()?.owner().read().head_commit_seq();
                let pin = (
                    head.map_err(|_err| unavailable())?,
                    rules.model.ok_or_else(unavailable)?,
                    rules.policy.ok_or_else(unavailable)?,
                );
                Ok((pin, self.disclosure_authority(actor)))
            })
        };
        let pin = revision()?;
        let query = ScopeQuery {
            org_id: Some(scope.org_id.clone()),
            environment_id: Some(scope.environment_id.clone()),
        };
        let mut rows = Vec::with_capacity(keys.len());
        for (ty, id) in keys {
            rows.push(match self.get_object(&query, Some(actor), &ty, &id) {
                Ok(row) => Some(row),
                Err(error) if matches!(error.status, 403 | 404) => None,
                Err(error) => return Err(error),
            });
        }
        if pin != revision()? {
            return Err(crate::object_routes::snapshot_moved());
        }
        let (pin, authority) = pin;
        Ok(disclosure::with_authority(
            encode_json_result(Ok((pin, rows))),
            authority,
        ))
    }"#,
        )
}

fn binds_admission(file: &syn::File) -> bool {
    exact(
        file,
        "admission",
        r#"{
        let actor = actor
            .filter(|actor| actor.verified && actor.is_valid())
            .ok_or_else(crate::authz::read_denied)?;
        let authority = with_actor(Some(actor), || {
            self.host.cell().map(drop)?;
            Ok::<_, Refusal>(self.disclosure_authority(actor))
        })?;
        Ok(disclosure::with_authority(
            HttpResponse::json(200, "{}".to_owned()),
            authority,
        ))
    }"#,
    )
}

fn binds_authority_digest(file: &syn::File) -> bool {
    exact(
        file,
        "disclosure_authority",
        "{
        if !actor.verified {
            return None;
        }
        let opening = self.opening.0.as_ref()?;
        let _epoch = self.host.definition_read().ok()?;
        let cell = self.host.cell().ok()?;
        let day = match self.host.standing(&cell, actor).ok()? {
            Standing::Emergency => return None,
            Standing::Open => None,
            Standing::Member(day) => Some(day),
        };
        let owner = cell.owner();
        digest(&Inputs {
            opening,
            actor,
            scope: self.scope(),
            cell_id: owner.cell_id().ok()??.as_str(),
            head: &owner.ledger_head().ok()??,
            model: owner.read().active_definitions_version().ok()??,
            policy: &self.host.authorizer.authority_identity()?,
            day: day.as_deref(),
        })
    }",
    ) && exact(
        file,
        "digest",
        "{
    let Inputs {
        opening,
        actor,
        scope,
        cell_id,
        head,
        model,
        policy,
        day,
    } = inputs;
    let LocalActor {
        user_id,
        actor_kind,
        roles,
        represents,
        attributes,
        auth_method,
        responsible,
        verified,
    } = actor;
    let CellScope {
        org_id,
        environment_id,
    } = scope;
    let mut out = Encoder(Sha256::new());
    out.0.update(DOMAIN);
    out.0.update(opening);
    out.text(user_id)?;
    out.text(actor_kind.as_str())?;
    out.count(roles.len())?;
    for role in roles {
        out.text(role)?;
    }
    out.flag(represents.is_some());
    if let Some(represented) = represents {
        let norn_ir::entitlement::ObjectRef { object_type, key } = represented;
        out.text(object_type.as_str())?;
        out.text(key)?;
    }
    out.count(attributes.len())?;
    for (name, value) in attributes {
        out.text(name)?;
        out.attribute(value)?;
    }
    out.optional(auth_method.as_deref())?;
    out.optional(responsible.as_deref())?;
    out.flag(*verified);
    out.text(org_id)?;
    out.text(environment_id)?;
    out.text(cell_id)?;
    out.number(head.0);
    out.text(&head.1)?;
    out.number(*model);
    out.number(policy.0);
    out.text(&policy.1)?;
    out.optional(*day)?;
    Some(hex(&out.0.finalize()))
}",
    ) && encodes_every_part(file)
}

fn encodes_every_part(file: &syn::File) -> bool {
    exact(
        file,
        "attribute",
        r#"{
        match value {
            AttrValue::Bool(value) => {
                self.text("bool")?;
                self.flag(*value);
            }
            AttrValue::Long(value) => {
                self.text("long")?;
                self.0.update(value.to_le_bytes());
            }
            AttrValue::String(value) => {
                self.text("string")?;
                self.text(value)?;
            }
            AttrValue::Set(values) => {
                self.text("set")?;
                self.count(values.len())?;
                for value in values {
                    self.attribute(value)?;
                }
            }
            AttrValue::Entity(_) | AttrValue::Record(_) => return None,
        }
        Some(())
    }"#,
    ) && exact(
        file,
        "optional",
        "{
        self.flag(value.is_some());
        value.map_or(Some(()), |value| self.text(value))
    }",
    ) && exact(
        file,
        "text",
        "{
        self.count(value.len())?;
        self.0.update(value.as_bytes());
        Some(())
    }",
    ) && exact(
        file,
        "with_authority",
        "{
    if let Some(authority) = authority {
        response
            .headers
            .push((DISCLOSURE_AUTHORITY_HEADER.to_owned(), authority));
    }
    response
}",
    )
}

fn binds_kept_size(file: &syn::File) -> bool {
    exact(
        file,
        "weight",
        "{
        const PER_DOCUMENT: usize = 320;
        const PER_FIELD: usize = 128;
        let keyed = |sum: usize, (ty, id): &(String, String)| {
            sum.saturating_add(PER_DOCUMENT)
                .saturating_add(ty.len().saturating_add(id.len()).saturating_mul(2))
        };
        let documents = self.all.allowed_docs.iter().fold(0_usize, keyed);
        if self.restricted.is_empty() {
            return documents;
        }
        let fields = self
            .restricted
            .values()
            .chain(self.all.allowed_fields.values())
            .flatten()
            .fold(0_usize, |sum, field| {
                sum.saturating_add(PER_FIELD).saturating_add(field.len())
            });
        self.restricted
            .keys()
            .fold(documents.saturating_mul(2).saturating_add(fields), keyed)
    }",
    )
}

fn binds_admission_answer(file: &syn::File) -> bool {
    exact(
        file,
        "admission",
        r#"{
    if !scope_part(&scope.org_id, 128) || !scope_part(&scope.environment_id, 64) {
        return Admission::Denied;
    }
    let Ok(handle) = cell_handle(scope) else {
        return Admission::Unanswered;
    };
    let path = format!(
        "{ADMISSION}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let auth = build_governance_headers(headers, scope);
    let Ok(response) = handle.fetch(&path, Method::GET, auth, None).await else {
        return Admission::Unanswered;
    };
    let status = response.status();
    let authority = authority_of(response.headers());
    let Ok(bytes) = response.bytes().await else {
        return Admission::Unanswered;
    };
    admission_of(status, &bytes, authority)
}"#,
    ) && exact(
        file,
        "admission_of",
        r#"{
    if status == StatusCode::OK {
        return Admission::Open(SearchPass { authority });
    }
    if status == StatusCode::UNAUTHORIZED {
        return Admission::SignedOut;
    }
    if status != StatusCode::FORBIDDEN {
        return Admission::Unanswered;
    }
    let told = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
    match (
        told.get("code").and_then(serde_json::Value::as_str),
        told.get("message").and_then(serde_json::Value::as_str),
    ) {
        (Some(NO_ACTIVE_ACCESS), Some(message)) => Admission::Ended(message.to_owned()),
        _ => Admission::Denied,
    }
}"#,
    )
}

fn binds_kept_disclosures(file: &syn::File) -> bool {
    same_method(
        file,
        "impl Disclosures { pub(crate) fn whole(&self) -> Arc<VisibilitySet> { Arc::clone(&self.whole) } }",
    ) && exact(
        file,
        "gather",
        "{
        let mut all = VisibilitySet::empty();
        let mut restricted = BTreeMap::new();
        for disclosure in readable.into_values() {
            let hidden = disclosure.hidden(docs);
            if !hidden.is_empty() {
                restricted.insert(
                    (
                        disclosure.row.object_type.clone(),
                        disclosure.row.id.clone(),
                    ),
                    hidden.clone(),
                );
            }
            disclosure.bind(docs, &hidden, &mut all);
        }
        let all = Arc::new(all);
        let whole = if restricted.is_empty() {
            Arc::clone(&all)
        } else {
            let mut whole = all.as_ref().clone();
            for (ty, id) in restricted.keys() {
                whole.revoke_doc(ty, id);
            }
            Arc::new(whole)
        };
        Self {
            whole,
            all,
            restricted,
        }
    }",
    ) && exact(
        file,
        "visible",
        "{
        if query.mode != SearchMode::Trigram {
            return Arc::clone(&self.whole);
        }
        let mut narrowed = None;
        for ((ty, id), hidden) in &self.restricted {
            if query
                .filters
                .iter()
                .any(|predicate| hidden.contains(predicate.field()))
            {
                narrowed
                    .get_or_insert_with(|| self.all.as_ref().clone())
                    .revoke_doc(ty, id);
            }
        }
        narrowed.map_or_else(|| Arc::clone(&self.all), Arc::new)
    }",
    ) && exact(
        file,
        "stamp",
        "{
        Some(Stamp {
            scope: digest_of(&sha256_hex(scope.key().as_bytes()))?,
            manifest: digest_of(manifest_sha256)?,
            authority: self.authority,
        })
    }",
    ) && exact(
        file,
        "authority_of",
        "{
    let mut named = headers.get_all(DISCLOSURE_AUTHORITY_HEADER).iter();
    let authority = digest_of(named.next()?.to_str().ok()?)?;
    named.next().is_none().then_some(authority)
}",
    ) && exact(
        file,
        "digest_of",
        "{
    if text.len() != 64
        || !text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let (high, low) = text.split_at_checked(32)?;
    Some(Digest {
        high: u128::from_str_radix(high, 16).ok()?,
        low: u128::from_str_radix(low, 16).ok()?,
    })
}",
    )
}

fn binds_reuse(file: &syn::File) -> bool {
    exact(
        file,
        "get",
        "{
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let found = held.iter().position(|entry| reusable(entry.stamp, now))?;
        let entry = held.remove(found);
        let value = Arc::clone(&entry.value);
        held.push(entry);
        Some(value)
    }",
    ) && exact(
        file,
        "insert",
        "{
        let bytes = bytes.saturating_add(ENTRY_BYTES);
        if !reusable(stamp, stamp) || bytes > self.max_bytes {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|entry| entry.stamp.manifest == stamp.manifest && entry.stamp != stamp);
        held.push(Held {
            stamp,
            bytes,
            value: Arc::clone(value),
        });
        let mut total = held
            .iter()
            .fold(0_usize, |sum, entry| sum.saturating_add(entry.bytes));
        while total > self.max_bytes && !held.is_empty() {
            total = total.saturating_sub(held.remove(0).bytes);
        }
    }",
    )
}

fn binds_projection_request(file: &syn::File) -> bool {
    exact(
        file,
        "projection_request",
        r"{
        let mut end = offset;
        let mut body = Vec::new();
        body.push(b'[');
        for (key, _) in candidates
            .get(offset..)
            .ok_or(())?
            .iter()
            .take(MAX_PROJECTION_KEYS)
        {
            let start = body.len();
            if end != offset {
                body.push(b',');
            }
            norn_canonical::meter_json_verbatim(&mut body, key).map_err(|_err| ())?;
            if body.len() >= norn_api::route_table::DEFAULT_MAX_BODY_BYTES {
                body.truncate(start);
                break;
            }
            end = end.checked_add(1).ok_or(())?;
        }
        if end == offset {
            return Err(());
        }
        body.push(b']');
        Ok((offset..end, body))
    }",
    )
}

fn binds_disclosed_record(file: &syn::File) -> bool {
    body(file, "read_projection").is_some_and(|block| {
        ends_with(
            block,
            "{
        match response.status() {
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => return Ok(None),
            StatusCode::OK => {}
            _ => return Err(()),
        }
        let bytes = response.bytes().await.map_err(|_err| ())?;
        let row: NornQueriedRecord = serde_json::from_slice(&bytes).map_err(|_err| ())?;
        Ok(matches_projection(&row, &scope.key(), ty, id).then_some(row))
    }",
        )
    }) && exact(
        file,
        "matches_projection",
        "{
        row.object_type == ty && row.id == id && row.scope == scope
            && row.version.is_some() && !row.withheld
    }",
    ) && exact(
        file,
        "answers_key",
        "{
        row.object_type == ty && row.id == id && row.scope == scope
            && (row.withheld || (row.version.is_some() && row.values.is_some()))
    }",
    ) && exact(
        file,
        "read_object",
        "{
        Ok(read_projection(scope, headers, ty, id).await?
            .filter(|row| row.withheld_properties.is_empty() && row.masked.is_empty()))
    }",
    ) && exact(
        file,
        "search_disclosure",
        "{
    if row.version != Some(version) || row.values.is_none() {
        return None;
    }
    let restricted: BTreeSet<_> = row
        .withheld_properties
        .iter()
        .chain(row.masked.keys())
        .cloned()
        .collect();
    Some(SearchDisclosure {
        row,
        restricted,
        version,
        location,
    })
}",
    ) && binds_projection_request(file)
        && binds_one_revision(file)
        && binds_exact_document_location(file)
}

fn binds_one_revision(file: &syn::File) -> bool {
    exact(
        file,
        "search_disclosures",
        r#"{
    let unavailable = || SearchError::Storage("cell disclosure unavailable".to_owned());
    if latest.is_empty()
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(Disclosed::default());
    }
    let (_, client, _) = ACCESS.get().ok_or_else(unavailable)?;
    let handle = client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        )
        .map_err(|_err| unavailable())?;
    let path = format!(
        "{PROJECTIONS}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let auth = build_governance_headers(headers, scope);
    let scope_key = scope.key();
    let candidates: Vec<_> = latest
        .into_iter()
        .filter(|((ty, id), _)| valid_projection_key(ty, id))
        .collect();
    'attempt: for _ in 0..3 {
        let mut readable = BTreeMap::new();
        let mut pin = None;
        let mut agreed = None;
        let mut known = true;
        let mut offset = 0;
        while offset < candidates.len() {
            let (range, body) =
                projection_request(&candidates, offset).map_err(|()| unavailable())?;
            let response = handle
                .fetch(&path, Method::POST, auth.clone(), Some(body.into()))
                .await
                .map_err(|_err| unavailable())?;
            if response.status() == StatusCode::FORBIDDEN {
                return Ok(Disclosed::default());
            }
            if response.status() == StatusCode::CONFLICT {
                continue 'attempt;
            }
            if response.status() != StatusCode::OK {
                return Err(unavailable());
            }
            let authority = authority_of(response.headers());
            let bytes = response.bytes().await.map_err(|_err| unavailable())?;
            let (revision, rows): Projections =
                serde_json::from_slice(&bytes).map_err(|_err| unavailable())?;
            offset = range.end;
            let batch = candidates.get(range).ok_or_else(unavailable)?;
            if rows.len() != batch.len() {
                return Err(unavailable());
            }
            if pin.as_ref().is_some_and(|prior| prior != &revision) {
                continue 'attempt;
            }
            pin = Some(revision);
            match (authority, agreed) {
                (Some(now), Some(before)) if now != before => continue 'attempt,
                (Some(now), _) => agreed = Some(now),
                (None, _) => known = false,
            }
            for (((ty, id), live), row) in batch.iter().zip(rows) {
                let Some(row) = row else {
                    continue;
                };
                known = known && answers_key(&row, &scope_key, ty, id);
                if !matches_projection(&row, &scope_key, ty, id) {
                    continue;
                }
                let location = (live.segment_idx, live.doc_id);
                if let Some(disclosure) = search_disclosure(row, live.version, location) {
                    readable.insert(location, disclosure);
                }
            }
        }
        return Ok(Disclosed {
            readable,
            authority: agreed.filter(|_| known),
        });
    }
    Err(SearchError::SnapshotMoved)
}"#,
    )
}

fn binds_exact_document_location(file: &syn::File) -> bool {
    exact(
        file,
        "bind",
        "{
        let candidate = (self.row.object_type, self.row.id);
        let Some(indexed) = docs.get(&self.location) else {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        };
        let Some(values) = self.row.values.as_ref() else {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        };
        if self.row.version != Some(self.version) || indexed.doc_id != self.location.1 {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        }
        visibility.bind_projection(
            candidate,
            self.location,
            self.version,
            indexed,
            values,
            hidden,
        );
    }",
    ) && same_method(
        file,
        "impl SearchDisclosure {
    fn hidden(&self, docs: &BTreeMap<(usize, u32), StoredDocFields>) -> BTreeSet<String> {
        docs.get(&self.location)
            .into_iter()
            .flat_map(|indexed| {
                indexed
                    .text_fields
                    .keys()
                    .chain(indexed.filter_fields.keys())
            })
            .filter(|field| self.restricted.contains(*field))
            .cloned()
            .collect()
    }}",
    )
}

fn has_private_bound_docs(file: &syn::File) -> bool {
    file.items.iter().any(|item| {
        let syn::Item::Struct(record) = item else {
            return false;
        };
        if record.ident != "VisibilitySet" {
            return false;
        }
        let syn::Fields::Named(fields) = &record.fields else {
            return false;
        };
        fields.named.iter().any(|field| {
            field
                .ident
                .as_ref()
                .is_some_and(|name| name == "bound_docs")
                && matches!(field.vis, syn::Visibility::Inherited)
        })
    })
}

fn binds_fields(file: &syn::File) -> bool {
    has_private_bound_docs(file)
        && exact(
            file,
            "bind_projection",
            "{
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
        self.bound_docs.remove(&key);
        if indexed.doc_id != location.1 {
            return;
        }
        let mut permitted = BTreeSet::new();
        let mut evidence = Vec::new();
        for (fields, text) in [(&indexed.text_fields, true), (&indexed.filter_fields, false),] {
            for (field, stored) in fields {
                let hidden = restricted.contains(field);
                let current = !hidden
                    && values
                        .get(field)
                        .is_some_and(|value| value.as_str() == Some(stored.as_str()));
                evidence.push((hidden, current, text));
                if !hidden && !restricted.is_empty() {
                    permitted.insert(field.clone());
                }
            }
        }
        if !projected_fields_valid(&evidence) {
            return;
        }
        if !restricted.is_empty() { self.allowed_fields.insert(key.clone(), permitted); }
        self.bound_docs.insert(
            key.clone(),
            DocumentBinding {
                segment_idx: location.0,
                doc_id: location.1,
                version,
            },
        );
        self.allowed_docs.insert(key);
    }",
        )
        && exact(
            file,
            "revoke_doc",
            "{
        let key = (object_type.to_owned(), object_id.to_owned());
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
        self.bound_docs.remove(&key);
    }",
        )
        && exact(
            file,
            "allow_doc",
            "{
        let key = (object_type.into(), object_id.into());
        self.bound_docs.remove(&key);
        self.allowed_docs.insert(key);
    }",
        )
        && exact(
            file,
            "bound_document",
            "{
        self.bound_docs.get(key).copied()
    }",
        )
}

fn is_query_vector_rejection(stmt: &syn::Stmt) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), None) = stmt else {
        return false;
    };
    let vector_present = matches!(branch.cond.as_ref(), syn::Expr::MethodCall(check)
        if check.method == "is_some" && check.args.is_empty()
            && matches!(check.receiver.as_ref(), syn::Expr::Field(field)
                if matches!(field.base.as_ref(), syn::Expr::Path(path) if path.path.is_ident("query"))
                    && matches!(&field.member, syn::Member::Named(name) if name == "vector")));
    let refusal = matches!(branch.then_branch.stmts.as_slice(), [syn::Stmt::Expr(
        syn::Expr::Return(result), _)]
        if matches!(result.expr.as_deref(), Some(syn::Expr::Call(error))
            if matches!(error.func.as_ref(), syn::Expr::Path(path)
                if path.path.segments.last().is_some_and(|segment| segment.ident == "Err"))
                && error.args.len() == 1
                && matches!(error.args.first(), Some(syn::Expr::Call(mismatch))
                    if mismatch.args.len() == 1
                        && matches!(mismatch.func.as_ref(), syn::Expr::Path(path)
                            if path.path.segments.iter().map(|segment| &segment.ident)
                                .eq(["SearchError", "PinMismatch"])))))
        && branch.else_branch.is_none();
    vector_present && refusal
}

struct ManifestLoads {
    count: usize,
}

impl<'ast> Visit<'ast> for ManifestLoads {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "load_manifest" && node.args.is_empty() {
            self.count = self.count.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn query_vector_refusal_precedes_manifest(block: &syn::Block) -> bool {
    let mut loads = ManifestLoads { count: 0 };
    let mut refusal = None;
    for (index, stmt) in block.stmts.iter().enumerate() {
        loads.visit_stmt(stmt);
        if is_query_vector_rejection(stmt) {
            refusal = Some(index);
        }
        if loads.count > 0 {
            return refusal.is_some_and(|position| position < index);
        }
    }
    false
}

fn binds_disclosed_locations(file: &syn::File) -> bool {
    imports_only(file, "SearchSnapshot", &[&["norn_cell", "search"]])
        && owned_body(
            file,
            "impl SearchActorService {
    pub async fn governed_query(
        &self,
        query: &SearchQuery,
        meant: Option<&[i16]>,
        headers: &http::HeaderMap,
        pass: SearchPass,
    ) -> Result<GovernedAnswer, SearchError> {}
}",
        )
        .is_some_and(|block| {
            query_vector_refusal_precedes_manifest(block)
                && ends_with(
                    block,
                    r#"{
        let manifest = &loaded.manifest;
        manifest.check_analyzer()?;
        whole(manifest)?;
        if manifest.world != norn_cell::MAIN_WORLD {
            return Err(SearchError::InvalidSegment(
                "unsupported search world".to_owned(),
            ));
        }
        let stamp = pass
            .stamp(&self.scope, &loaded.sha256)
            .ok_or_else(|| SearchError::InvalidManifest("unreadable manifest digest".to_owned()))?;
        let snapshot = SearchSnapshot::open(self, manifest).await?;
        let readership = match self.disclosures.get(stamp) {
            Some(held) => held,
            None => self.disclose(&snapshot, headers, stamp).await?,
        };
        let (words, skipped) = if query.mode == SearchMode::Trigram {
            let visibility = readership.disclosures.visible(query);
            snapshot.find_substring(self, &visibility, query).await?
        } else {
            snapshot.answer(self, &readership.records, query).await?
        };
        self.record_wand_skips(skipped);
        let related = match meant {
            Some(meant) => {
                self.related(&snapshot, &readership, query, meant, &words.hits)
                    .await?
            }
            None => None,
        };
        Ok(GovernedAnswer {
            words,
            related,
            meaning: None,
        })
    }"#,
                )
        })
        && same_method(
            file,
            "impl SearchActorService {
    async fn disclose(
        &self,
        snapshot: &SearchSnapshot<'_>,
        headers: &http::HeaderMap,
        asked: Stamp,
    ) -> Result<Arc<Readership>, SearchError> {
        let Disclosed {
            readable,
            authority,
        } = crate::access::search_disclosures(&self.scope, headers, snapshot.live_records())
            .await?;
        let locations: Vec<_> = readable.keys().copied().collect();
        let docs = snapshot.stored_fields(self, locations).await?;
        let disclosures = Disclosures::gather(readable, &docs);
        let records = snapshot.readable(disclosures.whole());
        let live = snapshot.live_records();
        let texts = self.meanings.texts(&live, &docs, &disclosures.whole());
        let weight = texts.iter().fold(
            disclosures.weight().saturating_add(records.size()),
            |sum, text| sum.saturating_add(text.size()),
        );
        let readership = Arc::new(Readership {
            disclosures,
            records,
            texts,
        });
        self.disclosures
            .insert(Stamp { authority, ..asked }, weight, &readership);
        Ok(readership)
    }}",
        )
}

fn binds_followed_changes(file: &syn::File) -> bool {
    imports_only(file, "Standing", &[&["crate", "home"]])
        && same_method(
            file,
            r#"impl Handler<ReadSearchChanges> for CellActor {
    async fn handle(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        action: ReadSearchChanges,
    ) -> Result<SearchChanges> {
        let standing = self.standing().await;
        let Standing::Main(main) = standing.as_ref() else {
            anyhow::bail!("the cell does not answer as main");
        };
        self.search_changes(&ctx, main, action.followed).await
    }}"#,
        )
}

fn binds_own_text(file: &syn::File) -> bool {
    same_method(
        file,
        "impl SearchActorService {
    async fn wanted(
        &self,
        endpoint: &MeaningEndpoint,
        table: &Table,
        most: usize,
    ) -> Result<Option<(String, Wanted)>, SearchError> {
        let reader = self.coordination.gate.read().await;
        let Some(loaded) = self.load_manifest().await? else {
            return Ok(None);
        };
        if self.meanings.is_filled(&loaded.sha256) || whole(&loaded.manifest).is_err() {
            return Ok(None);
        }
        let snapshot = SearchSnapshot::open(self, &loaded.manifest).await?;
        drop(reader);
        let live: Vec<_> = snapshot.live_records().into_iter().collect();
        let mut wanted = Wanted {
            live: BTreeSet::new(),
            fresh: Texts::new(),
            again: Texts::new(),
        };
        for some in live.chunks(READ_TOGETHER) {
            let places = some.iter().map(|(_, live)| (live.segment_idx, live.doc_id));
            let docs = snapshot.stored_fields(self, places).await?;
            for (name, live) in some {
                let fields = docs.get(&(live.segment_idx, live.doc_id));
                let Some(text) = fields.and_then(text_of) else {
                    continue;
                };
                let key = key_of(endpoint.pin(), name, &text);
                if !table.vectors.contains_key(&key) {
                    let (texts, place) = match self.meanings.failed_at(&key) {
                        None => (&mut wanted.fresh, 0),
                        Some(turn) => (&mut wanted.again, turn),
                    };
                    texts.insert((place, key), text);
                    if texts.len() > most {
                        texts.pop_last();
                    }
                }
                wanted.live.insert(key);
            }
        }
        Ok(Some((loaded.sha256, wanted)))
    }
}",
    ) && exact(
        file,
        "text_of",
        r#"{
    let values: Vec<&str> = fields.text_fields.values().map(String::as_str).collect();
    let text: String = values.join("\n").trim().chars().take(MOST_TEXT).collect();
    (!text.is_empty()).then_some(text)
}"#,
    ) && exact(
        file,
        "key_of",
        "{
    let mut hash = Sha256::new();
    for part in [pin, object_type, object_id, text] {
        hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().into()
}",
    )
}

fn binds_kept_refusals(file: &syn::File) -> bool {
    exact(
        file,
        "settled",
        r#"{
    match endpoint.record(scope, text, RECORD_WAITS).await {
        Err(NoVector::Refused) => {}
        answer => return answer.map(|vector| Some(vector.into())),
    }
    let other = if text == "ready" { "works" } else { "ready" };
    endpoint.record(scope, other, RECORD_WAITS).await?;
    match endpoint.record(scope, text, RECORD_WAITS).await {
        Err(NoVector::Refused) => Ok(None),
        answer => answer.map(|vector| Some(vector.into())),
    }
}"#,
    ) && same_method(
        file,
        r#"impl SearchActorService {
    async fn ask_for(
        &self,
        endpoint: &MeaningEndpoint,
        texts: Texts,
        together: usize,
        vectors: &mut Vectors,
    ) -> Result<(), SearchError> {
        let stopped = AtomicBool::new(false);
        let mut asked =
            futures_util::stream::iter(texts)
                .take_while(|_| std::future::ready(!stopped.load(Ordering::Relaxed)))
                .map(|((_, key), text)| async move {
                    (key, settled(endpoint, &self.scope, &text).await)
                })
                .buffer_unordered(together);
        let mut trouble = None;
        while let Some((key, answer)) = asked.next().await {
            match answer {
                Ok(vector) => {
                    vectors.insert(key, vector);
                }
                Err(why) => {
                    stopped.store(true, Ordering::Relaxed);
                    self.meanings.fails(key);
                    trouble = Some(why);
                }
            }
        }
        trouble.map_or(Ok(()), |why| {
            Err(SearchError::Storage(format!(
                "the embeddings endpoint: {why}"
            )))
        })
    }
}"#,
    )
}

fn binds_related(file: &syn::File) -> bool {
    imports_only(file, "related", &[&["norn_cell", "search"]])
        && same_method(
            file,
            "impl Meanings {
    pub(crate) fn texts(
        &self,
        live: &BTreeMap<(String, String), LiveDocRef>,
        docs: &BTreeMap<(usize, u32), StoredDocFields>,
        whole: &VisibilitySet,
    ) -> Vec<ReadText> {
        let Some(endpoint) = &self.endpoint else {
            return Vec::new();
        };
        live.iter()
            .filter(|(name, _)| whole.permits_key(name))
            .filter_map(|(name, live)| {
                let place = (live.segment_idx, live.doc_id);
                let text = text_of(docs.get(&place)?)?;
                Some(ReadText {
                    place,
                    object_type: name.0.clone(),
                    object_id: name.1.clone(),
                    version: live.version,
                    key: key_of(endpoint.pin(), name, &text),
                })
            })
            .collect()
    }
}",
        )
        && same_method(
            file,
            "impl SearchActorService {
    pub(crate) async fn related(
        &self,
        snapshot: &SearchSnapshot<'_>,
        readership: &Readership,
        query: &SearchQuery,
        meant: &[i16],
        found: &[SearchHit],
    ) -> Result<Option<Vec<SearchHit>>, SearchError> {
        let Some(endpoint) = &self.meanings.endpoint else {
            return Ok(None);
        };
        let Ok(table) = self.meaning_table(endpoint).await else {
            return Ok(None);
        };
        let matching = if query.filters.is_empty() {
            None
        } else {
            let whole = readership.disclosures.whole();
            Some(snapshot.matching_records(self, &whole, query).await?)
        };
        let readable = readership
            .texts
            .iter()
            .filter(|text| matching.as_ref().is_none_or(|it| it.contains(&text.place)))
            .map(|text| ReadableText {
                object_type: &text.object_type,
                object_id: &text.object_id,
                version: text.version,
                meaning: match table.vectors.get(&text.key) {
                    None => HeldMeaning::Missing,
                    Some(None) => HeldMeaning::Refused,
                    Some(Some(vector)) => HeldMeaning::Vector(vector),
                },
            });
        Ok(related(
            meant,
            endpoint.floor(),
            MOST_RELATED,
            readable,
            found,
        ))
    }
}",
        )
        && binds_own_text(file)
        && binds_kept_refusals(file)
}

fn binds_pass_after_following(file: &syn::File) -> bool {
    owned_body(
        file,
        "impl Actor for SearchActor {
    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {}
}",
    )
    .is_some_and(|block| {
        ends_with(
            block,
            r#"{
        let (followed, meant) = tokio::join!(
            self.turns.caught_up(&self.service),
            self.service.asked_meaning(&req)
        );
        if let Err(behind) = followed {
            let (code, message) = match behind {
                Behind::StillCatchingUp => ("search.catching_up", CATCHING_UP),
                Behind::Failed => (
                    "search.index_unavailable",
                    "the search index can't be brought up to date; an operator finds the reason in the log",
                ),
            };
            return Ok(json_refusal_rivet_response(503, code, message).into());
        }
        let pass = match crate::access::search_pass(&self.service.scope, req.headers()).await {
            Ok(pass) => pass,
            Err(refused) => return Ok((*refused).into()),
        };
        let answer = self.service.handle_http(req, meant, pass).await;
        self.turns.merge_later(&self.service);
        self.turns.fill_later(&self.service);
        Ok(answer.into())
    }"#,
        )
    })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    if !binds_projection_batch(&parse(root, RUNTIME)?) {
        fail(
            findings,
            "cell search projections",
            "require an authorized bounded batch of disclosed objects at one cell revision",
        );
    }
    if !binds_admission(&parse(root, RUNTIME)?) || !binds_authority_digest(&parse(root, AUTHORITY)?)
    {
        fail(
            findings,
            "cell disclosure authority",
            "name every input of a disclosure under the caller's own admission, and name nothing when one is missing",
        );
    }
    if !binds_kept_disclosures(&parse(root, ACCESS)?)
        || !binds_kept_size(&parse(root, ACCESS)?)
        || !binds_admission_answer(&parse(root, ACCESS)?)
        || !binds_reuse(&parse(root, CACHE)?)
    {
        fail(
            findings,
            "actor kept disclosures",
            "keep only facts that hold for every query, and read them only under the same known authority",
        );
    }
    if !binds_followed_changes(&parse(root, FOLLOW)?) {
        fail(
            findings,
            "cell search changes",
            "hand changes to the search index only while the cell stands as main",
        );
    }
    if !binds_pass_after_following(&parse(root, ACTOR)?) {
        fail(
            findings,
            "actor search admission",
            "read the caller's authority after the index has caught up, and answer under that authority",
        );
    }
    if !binds_related(&parse(root, MEANING)?) {
        fail(
            findings,
            "actor related records",
            "offer as related only records the caller reads whole, each by the vector of its own text",
        );
    }
    if !binds_disclosed_record(&parse(root, ACCESS)?) {
        fail(
            findings,
            "actor authorized record",
            "bind the source world, identity, record version, unreadable properties and requested predicates before opening indexed fields",
        );
    }
    if !binds_fields(&parse(root, FIELDS)?) {
        fail(
            findings,
            "actor projected fields",
            "discard any previous decision and authenticate each accessible indexed field before accepting a document",
        );
    }
    if !binds_disclosed_locations(&parse(root, ACTOR)?) {
        fail(
            findings,
            "actor governed search",
            "read only authorized document locations, check their disclosed fields and pass that exact visibility into scoring",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{
        binds_admission, binds_admission_answer, binds_authority_digest, binds_disclosed_locations,
        binds_disclosed_record, binds_fields, binds_followed_changes, binds_kept_disclosures,
        binds_kept_size, binds_pass_after_following, binds_projection_batch,
        binds_projection_request, binds_related, binds_reuse,
    };

    fn rejects(source: &str, check: fn(&syn::File) -> bool, changes: &[(&str, &str)]) {
        assert!(check(&parsed(source)));
        for &(from, to) in changes {
            let mutant = source.replacen(from, to, 1);
            assert_ne!(source, mutant, "missing mutation site {from}");
            assert!(!check(&parsed(&mutant)), "accepted substitution {from}");
        }
    }

    #[test]
    fn projections_require_verified_scoped_reads_and_one_revision() {
        let source = include_str!("../../../../../../crates/norn-api/src/runtime.rs");
        rejects(
            source,
            binds_projection_batch,
            &[
                (
                    "MAX_PROJECTION_KEYS: usize = 64",
                    "MAX_PROJECTION_KEYS: usize = 65",
                ),
                ("a.verified && a.is_valid()", "a.is_valid()"),
                ("if request.query", "if other.query"),
                (
                    "operation: Operation::QueryStorage",
                    "operation: Operation::ReadDefinitions",
                ),
                ("keys.is_empty()", "false"),
                ("keys.len() > MAX_PROJECTION_KEYS", "false"),
                ("!valid_projection_key(ty, id)", "false"),
                ("head.map_err(|_err| unavailable())?", "0"),
                ("rules.model.ok_or_else(unavailable)?", "0"),
                ("rules.policy.ok_or_else(unavailable)?", "other"),
                (
                    "self.get_object(&query, Some(actor), &ty, &id)",
                    "self.get_object(&query, None, &ty, &id)",
                ),
                ("matches!(error.status, 403 | 404)", "true"),
                ("pin != revision()?", "false"),
                ("Ok((pin, rows))", "Ok((pin, raw))"),
                (
                    "Ok((pin, self.disclosure_authority(actor)))",
                    "Ok((pin, None))",
                ),
                (
                    "            })?;\n            self.host.cell().map(drop)",
                    "            })",
                ),
            ],
        );
        rejects(
            source,
            binds_admission,
            &[
                (
                    "            self.host.cell().map(drop)?;\n            Ok::<_, Refusal>",
                    "            Ok::<_, Refusal>",
                ),
                (
                    "Ok::<_, Refusal>(self.disclosure_authority(actor))",
                    "Ok::<_, Refusal>(None)",
                ),
                ("actor.verified && actor.is_valid()", "actor.is_valid()"),
            ],
        );
    }

    #[test]
    fn a_disclosure_digest_names_every_input_or_nothing() {
        let source = include_str!("../../../../../../crates/norn-api/src/runtime/disclosure.rs");
        rejects(
            source,
            binds_authority_digest,
            &[
                ("if !actor.verified", "if false"),
                (
                    "Standing::Emergency => return None",
                    "Standing::Emergency => None",
                ),
                (
                    "Standing::Member(day) => Some(day)",
                    "Standing::Member(_) => None",
                ),
                ("owner.ledger_head()", "other.ledger_head()"),
                ("owner.cell_id()", "other.cell_id()"),
                ("self.host.definition_read().ok()?", "()"),
                (
                    "let cell = self.host.cell().ok()?",
                    "let cell = self.host.locked_cell().ok()?",
                ),
                ("out.0.update(opening);", ""),
                ("out.text(user_id)?;", ""),
                ("out.text(actor_kind.as_str())?;", ""),
                ("out.count(roles.len())?;", ""),
                ("out.text(role)?;", ""),
                ("out.flag(represents.is_some());", ""),
                ("out.text(key)?;", ""),
                ("out.attribute(value)?;", ""),
                ("out.optional(auth_method.as_deref())?;", ""),
                ("out.optional(responsible.as_deref())?;", ""),
                ("out.flag(*verified);", ""),
                ("out.text(org_id)?;", ""),
                ("out.text(environment_id)?;", ""),
                ("out.text(cell_id)?;", ""),
                ("out.number(head.0);", ""),
                ("out.text(&head.1)?;", ""),
                ("out.number(*model);", ""),
                ("out.number(policy.0);", ""),
                ("out.text(&policy.1)?;", ""),
                ("out.optional(*day)?;", ""),
                ("self.count(value.len())?;", ""),
                ("self.flag(value.is_some());", ""),
                (
                    "AttrValue::Entity(_) | AttrValue::Record(_) => return None",
                    "AttrValue::Entity(_) | AttrValue::Record(_) => {}",
                ),
            ],
        );
    }

    #[test]
    fn kept_disclosures_hold_for_every_query_of_one_authority() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/access.rs");
        rejects(
            source,
            binds_kept_disclosures,
            &[
                ("query.mode != SearchMode::Trigram", "false"),
                ("hidden.contains(predicate.field())", "false"),
                (
                    "return Arc::clone(&self.whole)",
                    "return Arc::clone(&self.all)",
                ),
                ("disclosure.bind(docs, &hidden, &mut all);", ""),
                (
                    "        Arc::clone(&self.whole)\n    }\n\n    pub(crate) fn visible",
                    "        Arc::clone(&self.all)\n    }\n\n    pub(crate) fn visible",
                ),
                ("whole.revoke_doc(ty, id);", ""),
                ("!hidden.is_empty()", "false"),
                ("authority: self.authority,", "authority: None,"),
                ("digest_of(manifest_sha256)?", "digest_of(other)?"),
                ("named.next().is_none()", "true"),
                ("text.len() != 64", "false"),
            ],
        );
        rejects(
            source,
            binds_kept_size,
            &[
                ("sum.saturating_add(PER_DOCUMENT)", "sum"),
                ("PER_DOCUMENT: usize = 320", "PER_DOCUMENT: usize = 0"),
                ("PER_FIELD: usize = 128", "PER_FIELD: usize = 0"),
                ("documents.saturating_mul(2)", "0_usize"),
            ],
        );
        rejects(
            source,
            binds_admission_answer,
            &[
                (
                    "let authority = authority_of(response.headers());\n    let Ok(bytes)",
                    "let authority = authority_of(headers);\n    let Ok(bytes)",
                ),
                (
                    "build_governance_headers(headers, scope);\n    let Ok(response)",
                    "headers.clone();\n    let Ok(response)",
                ),
                ("status == StatusCode::OK", "true"),
                (
                    "return Admission::SignedOut;",
                    "return Admission::Open(SearchPass { authority });",
                ),
            ],
        );
        let source =
            include_str!("../../../../../../crates/norn-cell-rivet/src/disclosure_cache.rs");
        rejects(
            source,
            binds_reuse,
            &[
                ("reusable(entry.stamp, now)", "true"),
                ("Arc::clone(&entry.value)", "Arc::clone(&other.value)"),
                ("!reusable(stamp, stamp)", "false"),
                ("bytes > self.max_bytes", "false"),
                ("bytes.saturating_add(ENTRY_BYTES)", "bytes"),
                ("total > self.max_bytes", "false"),
            ],
        );
    }

    #[test]
    fn the_index_follows_only_main_and_answers_under_the_latest_admission() {
        rejects(
            include_str!("../../../../../../crates/norn-cell-rivet/src/search_follow.rs"),
            binds_followed_changes,
            &[
                (
                    "Standing::Main(main) = standing",
                    "Standing::Preview(main) = standing",
                ),
                (
                    "anyhow::bail!(\"the cell does not answer as main\");",
                    "return Ok(SearchChanges::default());",
                ),
                (
                    "&ctx, main, action.followed",
                    "&ctx, other, action.followed",
                ),
                ("use crate::home::Standing;", "use crate::other::Standing;"),
            ],
        );
        rejects(
            include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs"),
            binds_pass_after_following,
            &[
                (
                    "self.turns.caught_up(&self.service)",
                    "std::future::ready(Ok::<(), Behind>(()))",
                ),
                (
                    "crate::access::search_pass(&self.service.scope, req.headers()).await",
                    "Ok(pass)",
                ),
                (
                    "Err(refused) => return Ok((*refused).into()),\n        };\n        let answer",
                    "Err(_) => pass,\n        };\n        let answer",
                ),
            ],
        );
    }

    #[test]
    fn related_records_are_read_whole_and_found_by_their_own_text() {
        rejects(
            include_str!("../../../../../../crates/norn-cell-rivet/src/meaning.rs"),
            binds_related,
            &[
                ("whole.permits_key(name)", "true"),
                ("docs.get(&place)?", "docs.values().next()?"),
                (
                    "key: key_of(endpoint.pin(), name, &text)",
                    "key: key_of(endpoint.pin(), other, &text)",
                ),
                (
                    "[pin, object_type, object_id, text]",
                    "[pin, object_type, text]",
                ),
                (
                    "None => HeldMeaning::Missing",
                    "None => HeldMeaning::Refused",
                ),
                ("it.contains(&text.place)", "true"),
                ("endpoint.floor()", "0"),
                (
                    "texts.insert((place, key), text)",
                    "texts.insert((place, key), other)",
                ),
                ("self.meanings.fails(key);", "vectors.insert(key, None);"),
                ("endpoint.record(scope, other, RECORD_WAITS).await?;", ""),
            ],
        );
    }

    #[test]
    fn projection_requests_preserve_key_order_and_both_limits() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/access.rs");
        rejects(
            source,
            binds_projection_request,
            &[
                (
                    "meter_json_verbatim(&mut body, key)",
                    "meter_json_verbatim(&mut body, other)",
                ),
                (
                    "body.len() >= norn_api::route_table::DEFAULT_MAX_BODY_BYTES",
                    "false",
                ),
                ("body.truncate(start)", "body.clear()"),
                ("get(offset..)", "get(0..)"),
                ("take(MAX_PROJECTION_KEYS)", "take(usize::MAX)"),
                ("end.checked_add(1)", "end.checked_add(2)"),
                ("if end == offset", "if false"),
                ("Ok((offset..end, body))", "Ok((0..end, body))"),
            ],
        );
    }

    #[test]
    fn governed_reads_require_disclosed_values_and_exact_identity() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/access.rs");
        rejects(
            source,
            binds_disclosed_record,
            &[
                ("row.object_type == ty", "row.object_type != ty"),
                ("row.id == id", "row.id == other"),
                ("row.scope == scope", "row.scope != scope"),
                ("&scope.key(), ty, id", "&other.key(), ty, id"),
                ("let mut offset = 0", "let mut offset = 1"),
                ("offset = range.end", "offset = range.start"),
                ("candidates.get(range)", "candidates.get(..)"),
                ("rows.len() != batch.len()", "false"),
                ("prior != &revision", "false"),
                ("pin = Some(revision)", "pin = None"),
                ("matches_projection(&row, &scope_key, ty, id)", "true"),
                ("known && answers_key(&row, &scope_key, ty, id)", "known"),
                ("(row.withheld || (", "(true || ("),
                (
                    "&& row.scope == scope
        && (row.withheld",
                    "&& (row.withheld",
                ),
                ("for _ in 0..3", "for _ in 0..4"),
                ("continue 'attempt;", "break 'attempt;"),
                ("Err(SearchError::SnapshotMoved)", "Ok(BTreeMap::new())"),
                ("(live.segment_idx, live.doc_id)", "(0, 0)"),
                (
                    "search_disclosure(row, live.version, location)",
                    "search_disclosure(row, 1, other)",
                ),
                ("row.version.is_some()", "row.version.is_none()"),
                ("!row.withheld", "row.withheld"),
                ("row.withheld_properties.is_empty()", "true"),
                ("row.masked.is_empty()", "true"),
                ("row.version != Some(version)", "false"),
                ("chain(row.masked.keys())", "chain(std::iter::empty())"),
                ("now != before", "false"),
                ("(None, _) => known = false", "(None, _) => {}"),
                ("agreed.filter(|_| known)", "agreed"),
                ("self.restricted.contains(*field)", "false"),
                (
                    ".chain(indexed.filter_fields.keys())",
                    ".chain(std::iter::empty())",
                ),
                ("            hidden,\n", "            &BTreeSet::new(),\n"),
            ],
        );
    }

    #[test]
    fn every_searchable_field_needs_a_current_match_and_no_restriction() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/types.rs");
        rejects(
            source,
            binds_fields,
            &[
                (
                    "(&indexed.filter_fields, false)",
                    "(&indexed.text_fields, true)",
                ),
                ("value.as_str() == Some(stored.as_str())", "true"),
                (
                    "evidence.push((hidden, current, text))",
                    "evidence.push((false, current, text))",
                ),
                ("!projected_fields_valid(&evidence)", "false"),
                (
                    "self.allowed_fields.insert(key.clone(), permitted)",
                    "self.allowed_fields.remove(&key)",
                ),
                (
                    "bound_docs: BTreeMap<(String, String), DocumentBinding>,",
                    "pub bound_docs: BTreeMap<(String, String), DocumentBinding>,",
                ),
                (
                    "self.bound_docs.remove(&key);\n        if indexed.doc_id != location.1",
                    "if indexed.doc_id != location.1",
                ),
                ("if indexed.doc_id != location.1 {", "if false {"),
                ("segment_idx: location.0,", "segment_idx: 0,"),
                ("doc_id: location.1,", "doc_id: 0,"),
                ("version,\n            },", "version: 0,\n            },"),
                ("self.bound_docs.get(key).copied()", "None"),
                (
                    "self.allowed_fields.remove(&key);\n        self.bound_docs.remove(&key);\n    }",
                    "self.allowed_fields.remove(&key);\n    }",
                ),
                (
                    "self.bound_docs.remove(&key);\n        self.allowed_docs.insert(key);",
                    "self.allowed_docs.insert(key);",
                ),
            ],
        );
    }

    #[test]
    fn search_disclosure_must_use_the_stored_segment_and_document_location() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/access.rs");
        rejects(
            source,
            binds_disclosed_record,
            &[
                (
                    "docs.get(&self.location)",
                    "docs.get(&(0, self.location.1))",
                ),
                ("indexed.doc_id != self.location.1", "false"),
                ("self.location,", "(0, self.location.1),"),
                ("self.version,", "0,"),
            ],
        );
    }

    #[test]
    fn actor_grant_must_follow_current_row_and_index_agreement() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs");
        rejects(
            source,
            binds_disclosed_locations,
            &[
                (
                    "        if query.vector.is_some() {",
                    "        let ignored = self.load_manifest().await?; if query.vector.is_some() {",
                ),
                ("if query.vector.is_some()", "if query.text.is_some()"),
                ("query, meant, &words.hits", "query, meant, &[]"),
                (
                    "&live, &docs, &disclosures.whole()",
                    "&live, &docs, &everyone",
                ),
                (
                    "crate::access::search_disclosures(",
                    "cache::search_disclosures(",
                ),
                (
                    "&self.scope, headers, snapshot.live_records()",
                    "&other, headers, stale",
                ),
                ("readable.keys().copied()", "unfiltered.keys().copied()"),
                (
                    "Disclosures::gather(readable, &docs)",
                    "Disclosures::gather(readable, &other)",
                ),
                (
                    "snapshot.readable(disclosures.whole())",
                    "snapshot.readable(&everyone)",
                ),
                (
                    "readership.disclosures.visible(query)",
                    "other.disclosures.visible(query)",
                ),
                (
                    "self, &readership.records, query",
                    "self, &everything, query",
                ),
                ("self, &visibility, query", "self, &everyone, query"),
                (
                    "if query.mode == SearchMode::Trigram {",
                    "if query.mode != SearchMode::Trigram {",
                ),
                (
                    "SearchSnapshot::open(self, manifest)",
                    "SearchSnapshot::open(self, other)",
                ),
                (
                    "pass: SearchPass,\n    ) -> Result<GovernedAnswer",
                    "other: SearchPass,\n    ) -> Result<GovernedAnswer",
                ),
                ("impl SearchActorService {", "struct Other; impl Other {"),
                (".saturating_add(records.size())", ""),
                ("self.disclosures.get(stamp)", "self.disclosures.get(other)"),
                ("        manifest.check_analyzer()?;\n", ""),
                ("        whole(manifest)?;\n", ""),
                (
                    "SealedSegment, SearchSnapshot, SegmentHost};",
                    "SealedSegment, Loose as SearchSnapshot, SegmentHost};",
                ),
                ("Stamp { authority, ..asked }", "asked"),
            ],
        );
    }
}
