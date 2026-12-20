use serde::{Deserialize, Serialize};

use super::{
    BTreeMap, BTreeSet, CellError, OriginalPostingState, QuantityError, QuantityOperation,
    QuantityPosting, QuantityRequest, QuantityReservation, QuantityResult, QuantityState, Receipt,
    SqlEngine, SqlValue, canonical_json, prepare_quantity, to_i64,
};

impl<T> std::ops::Deref for crate::store::QuantityBatch<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}
impl<T> From<T> for crate::store::QuantityBatch<T> {
    fn from(value: T) -> Self {
        Self(vec![value])
    }
}
impl<T: Serialize> Serialize for crate::store::QuantityBatch<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0.as_slice() {
            [one] => one.serialize(s),
            many => many.serialize(s),
        }
    }
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for crate::store::QuantityBatch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Shape<T> {
            One(T),
            Many(Vec<T>),
        }
        Ok(Self(match Shape::deserialize(d)? {
            Shape::One(one) => vec![one],
            Shape::Many(many) => many,
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ValidatedQuantityPairs<'a> {
    requests: &'a [QuantityRequest],
    results: &'a [QuantityResult],
}

impl<'a> ValidatedQuantityPairs<'a> {
    pub(super) const fn requests(self) -> &'a [QuantityRequest] {
        self.requests
    }

    pub(super) fn iter(self) -> impl Iterator<Item = (&'a QuantityRequest, &'a QuantityResult)> {
        self.requests.iter().zip(self.results.iter())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ValidatedQuantityReceipt<'a> {
    body: &'a crate::store::ReceiptBody,
    pairs: Option<ValidatedQuantityPairs<'a>>,
}

impl<'a> ValidatedQuantityReceipt<'a> {
    pub(crate) fn requests(self) -> Option<&'a [QuantityRequest]> {
        self.pairs.map(ValidatedQuantityPairs::requests)
    }

    pub(crate) fn verify_expiry_schedules(self) -> Result<(), CellError> {
        let mut scheduled = self
            .body
            .scheduled
            .iter()
            .filter(|id| id.starts_with(super::EXPIRY_TIMER_PREFIX));
        if let Some(pairs) = self.pairs {
            for (request, result) in pairs.iter() {
                if let Some((id, reservation)) = &result.reservation
                    && reservation.status.is_open()
                    && scheduled.next()
                        != Some(&super::expiry_timer_id(
                            &self.body.world,
                            &request.ledger_id,
                            id,
                        )?)
                {
                    return Err(QuantityError::Corrupt.into());
                }
            }
        }
        if scheduled.next().is_some() {
            return Err(QuantityError::Corrupt.into());
        }
        Ok(())
    }
}

impl crate::store::ReceiptBody {
    pub(crate) fn validate_quantity(&self) -> Result<ValidatedQuantityReceipt<'_>, QuantityError> {
        let pairs = match (self.quantity.as_ref(), self.quantity_result.as_ref()) {
            (None, None) if self.quantity_intent.is_none() => None,
            (Some(requests), Some(results))
                if requests.len() == results.len() && super::distinct_batch(requests) =>
            {
                Some(ValidatedQuantityPairs {
                    requests: requests.0.as_slice(),
                    results: results.0.as_slice(),
                })
            }
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) | (None, None) => {
                return Err(QuantityError::Corrupt);
            }
        };
        Ok(ValidatedQuantityReceipt { body: self, pairs })
    }

    pub(super) fn require_quantity_pairs(&self) -> Result<ValidatedQuantityPairs<'_>, CellError> {
        let checked = self.validate_quantity()?;
        checked.verify_expiry_schedules()?;
        checked.pairs.ok_or_else(super::corrupt)
    }

    pub(crate) fn quantity_result(&self, ledger: &str) -> Option<&QuantityResult> {
        self.require_quantity_pairs()
            .ok()?
            .iter()
            .find_map(|(q, r)| (q.ledger_id == ledger).then_some(r))
    }
}

type Rows = BTreeMap<Vec<String>, Vec<SqlValue>>;

#[derive(Default)]
struct Ledger {
    state: QuantityState,
    reservations: BTreeMap<String, (QuantityReservation, i64)>,
    postings: BTreeMap<String, QuantityPosting>,
    reversed: BTreeSet<String>,
    defined_at: i64,
}

fn key(row: &[SqlValue], count: usize) -> Result<Vec<String>, CellError> {
    row.iter()
        .take(count)
        .map(|v| match v {
            SqlValue::Text(t) => Ok(t.clone()),
            SqlValue::Integer(n) => Ok(n.to_string()),
            SqlValue::Null | SqlValue::Real(_) | SqlValue::Blob(_) => {
                Err(QuantityError::Corrupt.into())
            }
        })
        .collect()
}

fn put(rows: &mut Rows, count: usize, row: Vec<SqlValue>) -> Result<(), CellError> {
    rows.insert(key(&row, count)?, row);
    Ok(())
}

#[derive(Default)]
pub(crate) struct QuantityReplay {
    ledgers: BTreeMap<(String, String), Ledger>,
    heads: Rows,
    balances: Rows,
    reservations: Rows,
    timers: Rows,
    history: Rows,
    postings: Rows,
    floor: u64,
}

impl QuantityReplay {
    #[allow(
        clippy::too_many_lines,
        reason = "replays one quantity request across all 6 caches atomically"
    )]
    fn apply_request(
        &mut self,
        body: &crate::store::ReceiptBody,
        request: &super::QuantityRequest,
        result: &norn_kernel::quantity::QuantityResult,
    ) -> Result<(), CellError> {
        let (world, id) = (&body.world, &request.ledger_id);
        let ledger = self.ledgers.entry((world.clone(), id.clone())).or_default();
        let state = &mut ledger.state;
        (state.reservation, state.original, state.identity_exists) =
            (None, OriginalPostingState::Absent, false);
        match &request.operation {
            QuantityOperation::Define { .. } => {}
            QuantityOperation::Post { posting_id, .. } => {
                state.identity_exists = ledger.postings.contains_key(posting_id);
            }
            QuantityOperation::Reserve { reservation_id, .. } => {
                state.identity_exists = ledger.reservations.contains_key(reservation_id);
            }
            QuantityOperation::PostReservation {
                reservation_id,
                posting_id,
                ..
            } => {
                state.reservation = ledger
                    .reservations
                    .get(reservation_id)
                    .map(|(v, _)| v.clone());
                state.identity_exists = ledger.postings.contains_key(posting_id);
            }
            QuantityOperation::Void { reservation_id, .. }
            | QuantityOperation::Expire { reservation_id } => {
                state.reservation = ledger
                    .reservations
                    .get(reservation_id)
                    .map(|(v, _)| v.clone());
            }
            QuantityOperation::Reverse {
                original_id,
                posting_id,
            } => {
                state.original = match ledger.postings.get(original_id).cloned() {
                    None => OriginalPostingState::Absent,
                    Some(p) if ledger.reversed.contains(original_id) => {
                        OriginalPostingState::AlreadyReversed(p)
                    }
                    Some(p) => OriginalPostingState::Active(p),
                };
                state.identity_exists = ledger.postings.contains_key(posting_id);
            }
        }
        let (balances, computed) = prepare_quantity(request, state, body.logical_time)
            .map_err(|_err| QuantityError::Corrupt)?
            .into_parts();
        if result != &computed {
            return Err(QuantityError::Corrupt.into());
        }
        let (version, seq) = (
            to_i64(computed.version, "quantity version")?,
            to_i64(body.commit_seq, "quantity commit seq")?,
        );
        if let QuantityOperation::Define {
            pack,
            unrestricted_accounts,
            ..
        } = &request.operation
        {
            state.pack = Some(pack.clone());
            state
                .unrestricted_accounts
                .clone_from(unrestricted_accounts);
            ledger.defined_at = seq;
        }
        state.version = computed.version;
        put(
            &mut self.heads,
            2,
            vec![
                world.into(),
                id.into(),
                version.into(),
                canonical_json(state.pack.as_ref().ok_or(QuantityError::Corrupt)?)?.into(),
                canonical_json(&state.unrestricted_accounts)?.into(),
                ledger.defined_at.into(),
            ],
        )?;
        for (bk, val) in balances {
            let mut row = vec![
                world.into(),
                id.into(),
                bk.account.clone().into(),
                bk.unit.clone().into(),
                bk.layer.clone().into(),
                val.posted.clone().into(),
                val.held.clone().into(),
                to_i64(val.version, "quantity balance version")?.into(),
            ];
            put(&mut self.balances, 5, row.clone())?;
            row.push(seq.into());
            let mut hkey = key(&row, 5)?;
            hkey.push(val.version.to_string());
            self.history.insert(hkey, row);
            state.balances.insert(bk, val);
        }
        if let Some((res_id, val)) = computed.reservation {
            let created = ledger.reservations.get(&res_id).map_or(seq, |(_, c)| *c);
            put(
                &mut self.reservations,
                3,
                vec![
                    world.into(),
                    id.into(),
                    res_id.clone().into(),
                    canonical_json(&val)?.into(),
                    version.into(),
                    seq.into(),
                    created.into(),
                ],
            )?;
            let timer_id = super::expiry_timer_id(world, id, &res_id)?;
            if val.status.is_open() {
                let timer_json =
                    canonical_json(&super::expiry_timer(world, id, &res_id, val.expires_at)?)?;
                put(
                    &mut self.timers,
                    1,
                    vec![
                        timer_id.into(),
                        to_i64(val.expires_at, "quantity expiry")?.into(),
                        timer_json.into(),
                        seq.into(),
                    ],
                )?;
            } else {
                self.timers.remove(&vec![timer_id]);
            }
            ledger.reservations.insert(res_id, (val, created));
        }
        if let Some((post_id, val)) = computed.posting {
            put(
                &mut self.postings,
                3,
                vec![
                    world.into(),
                    id.into(),
                    post_id.clone().into(),
                    canonical_json(&val)?.into(),
                    val.reverses.as_deref().into(),
                    version.into(),
                    seq.into(),
                ],
            )?;
            if let Some(orig) = &val.reverses {
                ledger.reversed.insert(orig.clone());
            }
            ledger.postings.insert(post_id, val);
        }
        Ok(())
    }

    pub(crate) fn step_receipt(&mut self, receipt: &Receipt) -> Result<(), CellError> {
        self.step_validated(receipt.body.validate_quantity()?)
    }

    pub(crate) fn step_validated(
        &mut self,
        checked: ValidatedQuantityReceipt<'_>,
    ) -> Result<(), CellError> {
        let body = checked.body;
        if body.logical_time < self.floor {
            return Err(QuantityError::Corrupt.into());
        }
        checked.verify_expiry_schedules()?;
        self.floor = body.logical_time;
        if let Some(pairs) = checked.pairs {
            for (req, res) in pairs.iter() {
                self.apply_request(body, req, res)?;
            }
        }
        Ok(())
    }

    pub(crate) fn verify_tables<S: SqlEngine>(self, engine: &S) -> Result<(), CellError> {
        super::clock_floor(engine)?;
        for (sql, count, is_history, expected) in [
            (
                r#"SELECT timer_id,due,timer,commit_seq FROM "_norn_timer" WHERE "timer_id">='norn.quantity.expiry/' AND "timer_id"<'norn.quantity.expiry0' LIMIT ?1"#,
                1,
                false,
                self.timers,
            ),
            (
                r#"SELECT world,ledger,version,pack,unrestricted,defined_at FROM "_norn_quantity_ledger" LIMIT ?1"#,
                2,
                false,
                self.heads,
            ),
            (
                r#"SELECT world,ledger,account,unit,layer,posted,held,version FROM "_norn_quantity_balance" LIMIT ?1"#,
                5,
                false,
                self.balances,
            ),
            (
                r#"SELECT world,ledger,id,record,version,commit_seq,created_at FROM "_norn_quantity_reservation" LIMIT ?1"#,
                3,
                false,
                self.reservations,
            ),
            (
                r#"SELECT world,ledger,account,unit,layer,posted,held,version,commit_seq FROM "_norn_quantity_history" LIMIT ?1"#,
                5,
                true,
                self.history,
            ),
            (
                r#"SELECT world,ledger,id,record,reverses,version,commit_seq FROM "_norn_quantity_posting" LIMIT ?1"#,
                3,
                false,
                self.postings,
            ),
        ] {
            verify_rows(engine, sql, count, is_history, expected)?;
        }
        Ok(())
    }
}

fn verify_rows<S: SqlEngine>(
    engine: &S,
    sql: &str,
    count: usize,
    is_history: bool,
    mut expected: Rows,
) -> Result<(), CellError> {
    let limit = i64::try_from(
        expected
            .len()
            .checked_add(1)
            .ok_or(QuantityError::Corrupt)?,
    )
    .map_err(|_r| QuantityError::Corrupt)?;
    for row in engine.query(sql, &[limit.into()])? {
        let mut rk = key(&row, count)?;
        if is_history {
            rk.extend(key(
                std::slice::from_ref(row.get(7).ok_or(QuantityError::Corrupt)?),
                1,
            )?);
        }
        if expected.remove(&rk).as_ref() != Some(&row) {
            return Err(QuantityError::Corrupt.into());
        }
    }
    if !expected.is_empty() {
        return Err(QuantityError::Corrupt.into());
    }
    Ok(())
}

#[allow(
    dead_code,
    reason = "kept for direct replay verification callers alongside fused streaming replay"
)]
pub(crate) fn verify<S: SqlEngine>(
    engine: &S,
    receipts: impl IntoIterator<Item = Result<Receipt, CellError>>,
) -> Result<(), CellError> {
    let mut replay = QuantityReplay::default();
    for receipt in receipts {
        replay.step_receipt(&receipt?)?;
    }
    replay.verify_tables(engine)
}
