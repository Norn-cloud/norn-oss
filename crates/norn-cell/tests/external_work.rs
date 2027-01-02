use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::engine_release::EXTERNAL_WORK_VERSION;
use norn_cell::export::Exporter;
use norn_cell::external_work::{
    ClaimAnswer, ClaimRequest, ExternalChange, ExternalStage, ReportAnswer, ReportedOutcome,
    SettleAnswer, Settlement, Settling,
};
use norn_cell::test_door::{TestCommit as _, with_earlier_queues};
use norn_cell::{CellError, CommitBatch, EffectRow, HostStore, Model, OutboxCommand, StoreOptions};
use norn_ir::RuntimeValue;
use norn_kernel::world::outbox_ledger::{OutboxLedgerRefusal, ReconciliationDecision};
use serde_json::json;

use super::common::{export_all, restore_with_source_identity};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "example/work";
const KEY: [u8; 32] = [7; 32];
const CONNECTORS: [&str; 2] = ["ledger", "mail"];
const PEOPLE: [&str; 4] = ["robot-a", "robot-b", "person", "keeper"];
const KEPT_BY_KEEPER: &str = "robot-b";
const OUTCOMES: [ReportedOutcome; 4] = [
    ReportedOutcome::Succeeded,
    ReportedOutcome::Failed,
    ReportedOutcome::TimedOut,
    ReportedOutcome::Unknown,
];

fn responsible(service: &str) -> &'static str {
    if service == KEPT_BY_KEEPER {
        "keeper"
    } else {
        "issuer"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    Waiting,
    Running,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Open,
    Compensating,
    Gone,
}

#[derive(Debug, Clone)]
struct Claimed {
    token: String,
    service: &'static str,
    request: String,
    until: u64,
}

#[derive(Debug, Clone)]
struct Round {
    work: Work,
    claim: Option<Claimed>,
    fenced: bool,
    report: Option<Told>,
    evidence: Option<ReportedOutcome>,
    after_reissue: bool,
    known: Option<bool>,
}

impl Round {
    const fn new() -> Self {
        Self {
            work: Work::Waiting,
            claim: None,
            fenced: false,
            report: None,
            evidence: None,
            after_reissue: false,
            known: None,
        }
    }

    fn running(&self, now: u64) -> bool {
        self.work == Work::Running
            && !self.fenced
            && self.claim.as_ref().is_some_and(|claim| now < claim.until)
    }

    fn over(&self) -> bool {
        self.fenced || self.work == Work::Ended
    }
}

type Told = (ReportedOutcome, u64, u64);
type Attempt = (
    Option<String>,
    bool,
    Option<Told>,
    (Option<ReportedOutcome>, bool),
    Option<bool>,
);

#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    rounds: Vec<Attempt>,
    fenced: bool,
    compensating: Option<u32>,
}

#[derive(Debug, Clone)]
struct Job {
    id: String,
    connector: &'static str,
    earlier: bool,
    place: Place,
    past: Vec<Round>,
    round: Round,
    tries: u32,
    seen: Option<(View, String)>,
}

impl Job {
    fn view(&self, now: u64) -> View {
        let rounds = self.rounds().enumerate().map(|(index, round)| {
            let active = index == self.past.len() && self.place == Place::Open;
            let closed = round.work == Work::Ended
                || (round.work == Work::Running
                    && (!active || round.claim.as_ref().is_some_and(|claim| now >= claim.until)));
            let token = round.claim.as_ref().map(|claim| claim.token.clone());
            let evidence = (round.evidence, round.after_reissue);
            (token, closed, round.report, evidence, round.known)
        });
        View {
            rounds: rounds.collect(),
            fenced: self.round.fenced,
            compensating: (self.place == Place::Compensating).then_some(self.tries),
        }
    }

    fn generation(&self) -> u64 {
        u64::try_from(self.past.len()).unwrap_or(u64::MAX)
    }

    fn rounds(&self) -> impl Iterator<Item = &Round> {
        self.past.iter().chain([&self.round])
    }

    fn done_before(&self) -> bool {
        self.past.iter().any(|round| round.known == Some(true))
    }

    fn done_late(&self) -> bool {
        self.past.iter().any(|round| {
            round.known.is_none()
                && round.after_reissue
                && round.evidence == Some(ReportedOutcome::Succeeded)
        })
    }

    fn claimed_by(&self, actor: &str) -> bool {
        self.rounds().any(|round| {
            round
                .claim
                .as_ref()
                .is_some_and(|claim| claim.service == actor || responsible(claim.service) == actor)
        })
    }

    fn stage(&self, now: u64) -> ExternalStage {
        if self.place == Place::Compensating {
            ExternalStage::NeedsCompensation
        } else if self.round.running(now) {
            ExternalStage::Claimed
        } else if self.round.work == Work::Waiting
            && !self.round.fenced
            && !self.done_before()
            && !self.done_late()
        {
            ExternalStage::Waiting
        } else {
            ExternalStage::NeedsSettlement
        }
    }

    fn settle(&mut self, generation: u64, actor: &str, decision: &Settlement) -> bool {
        if self.place == Place::Gone || self.claimed_by(actor) {
            return false;
        }
        let now_open = self.place == Place::Open && generation == self.generation();
        if self.earlier {
            let fits = match decision {
                Settlement::NotDispatched => !self.round.fenced,
                Settlement::Confirm { .. } => self.round.fenced,
                Settlement::Reissue
                | Settlement::RequireCompensation
                | Settlement::Compensated { .. } => false,
            };
            let taken = now_open && fits;
            if taken {
                self.place = Place::Gone;
            }
            return taken;
        }
        match decision {
            Settlement::Confirm { ok, .. } if generation < self.generation() => {
                let Some(round) = usize::try_from(generation)
                    .ok()
                    .and_then(|index| self.past.get_mut(index))
                    .filter(|round| round.known.is_none())
                else {
                    return false;
                };
                round.known = Some(*ok);
                true
            }
            Settlement::Confirm { .. } if now_open && self.round.over() => {
                self.place = Place::Gone;
                true
            }
            Settlement::Reissue if now_open && self.round.over() => {
                self.past
                    .push(std::mem::replace(&mut self.round, Round::new()));
                for round in &mut self.past {
                    round.after_reissue = false;
                }
                true
            }
            Settlement::RequireCompensation if now_open && self.round.over() => {
                self.place = Place::Compensating;
                true
            }
            Settlement::Compensated { ok }
                if self.place == Place::Compensating && generation == self.generation() =>
            {
                if *ok {
                    self.place = Place::Gone;
                }
                self.tries = self.tries.saturating_add(1);
                true
            }
            Settlement::NotDispatched
                if now_open
                    && self.round.work == Work::Waiting
                    && !self.round.fenced
                    && self.past.iter().all(|round| round.known.is_some()) =>
            {
                self.place = Place::Gone;
                true
            }
            Settlement::Confirm { .. }
            | Settlement::Reissue
            | Settlement::RequireCompensation
            | Settlement::Compensated { .. }
            | Settlement::NotDispatched => false,
        }
    }
}

#[derive(Debug, Clone)]
struct Kept {
    export: PathBuf,
    jobs: Vec<Job>,
    rows: Vec<String>,
}

struct Desk {
    dir: tempfile::TempDir,
    path: PathBuf,
    store: HostStore,
    now: u64,
    copies: u64,
    claims: u128,
    jobs: Vec<Job>,
    kept: Option<Kept>,
    lost: Vec<Claimed>,
}

fn model() -> Outcome<Model> {
    let item = serde_json::from_value(
        json!({"name": "desk.Item", "properties": [{"id": "name", "type": {"kind": "text"}}]}),
    )?;
    Ok(Model::from_definitions(&[item], &[])?)
}

fn open(path: &Path) -> Outcome<HostStore> {
    Ok(HostStore::open(path, model()?, StoreOptions::default())?)
}

fn said(mark: u64) -> Outcome<RuntimeValue> {
    Ok(RuntimeValue::from_json(json!({"mark": mark}))?)
}

fn settled(result: Result<SettleAnswer, CellError>) -> Result<bool, Box<dyn std::error::Error>> {
    match result {
        Ok(SettleAnswer::Settled { .. }) => Ok(true),
        Ok(SettleAnswer::Unknown)
        | Err(CellError::OutboxLedgerRefused { .. } | CellError::ComputeRefused(_)) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl Desk {
    fn new() -> Outcome<Self> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("first.sqlite");
        let mut store = open(&path)?;
        store.bind("scope", SCOPE)?;
        Ok(Self {
            dir,
            path,
            store,
            now: 1_000,
            copies: 0,
            claims: 0,
            jobs: Vec::new(),
            kept: None,
            lost: Vec::new(),
        })
    }

    fn head(&mut self, connector: &str) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|job| !job.earlier && job.connector == connector && job.place == Place::Open)
    }

    fn listed<'a>(&'a self, connector: &'a str, earlier: bool) -> impl Iterator<Item = &'a Job> {
        let placed = move |place: Place| {
            self.jobs.iter().filter(move |job| {
                (job.connector, job.earlier, job.place) == (connector, earlier, place)
            })
        };
        placed(Place::Open).chain(placed(Place::Compensating))
    }

    fn expire(&mut self, connector: &str) {
        let now = self.now;
        if let Some(job) = self.head(connector)
            && job.round.work == Work::Running
            && !job.round.fenced
            && !job.round.running(now)
        {
            job.round.work = Work::Ended;
        }
    }

    fn enqueue(&mut self, connector: &'static str, earlier: bool) -> Outcome<()> {
        let id = format!("job-{}", self.jobs.len());
        let command = RuntimeValue::from_json(json!({
            "id": id, "generation": 0,
            "payload": {
                "type": "norn.connector.command/v1", "connector": connector, "operation": "send",
                "doctype": "Note", "name": id, "actionId": "a", "actionCall": "c",
                "fields": {"body": id},
            },
        }))?;
        let batch = CommitBatch {
            world: "main".to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: self.now,
            effects: vec![EffectRow::Enqueue {
                command: OutboxCommand {
                    enqueue_position: None,
                    command_id: id.clone(),
                    generation: 0,
                    idempotency_key: id.clone(),
                    deadline: None,
                    command,
                },
            }],
            ..CommitBatch::default()
        };
        if earlier {
            with_earlier_queues(|| self.store.commit(&batch))?;
        } else {
            self.store.commit(&batch)?;
        }
        self.jobs.push(Job {
            id,
            connector,
            earlier,
            place: Place::Open,
            past: Vec::new(),
            round: Round::new(),
            tries: 0,
            seen: None,
        });
        Ok(())
    }

    fn claim(
        &mut self,
        connector: &'static str,
        service: &'static str,
        ask: u64,
        lease: u64,
    ) -> Outcome<()> {
        let request = format!("{connector}/{service}/{ask}");
        self.claims = self.claims.saturating_add(1);
        let answer = self.store.claim_external(
            SCOPE,
            self.now,
            &KEY,
            &ClaimRequest {
                connector,
                service,
                responsible: responsible(service),
                nonce: self.claims.to_be_bytes(),
                request_key: &format!("ask-{ask}"),
                lease_millis: lease,
            },
        )?;
        self.expire(connector);
        let now = self.now;
        let earlier = self.jobs.iter().find_map(|job| {
            let asked = |round: &&Round| {
                round
                    .claim
                    .as_ref()
                    .is_some_and(|claim| claim.request == request)
            };
            job.rounds().find(asked).map(|round| {
                let current = std::ptr::eq(round, &raw const job.round);
                (current && job.place == Place::Open && round.running(now))
                    .then(|| round.claim.clone())
                    .flatten()
            })
        });
        if let Some(live) = earlier {
            match (live, answer) {
                (Some(claim), ClaimAnswer::Claimed(again)) => {
                    assert_eq!((again.token, again.expires_at), (claim.token, claim.until));
                }
                (None, ClaimAnswer::Ended) => {}
                (expected, answer) => panic!("repeat {expected:?} answered {answer:?}"),
            }
            return Ok(());
        }
        let Some(job) = self.head(connector) else {
            assert_eq!(answer, ClaimAnswer::Empty);
            return Ok(());
        };
        match job.stage(now) {
            ExternalStage::Waiting => {
                let ClaimAnswer::Claimed(claim) = answer else {
                    panic!("{} was free but answered {answer:?}", job.id);
                };
                assert_eq!(claim.name, RuntimeValue::from(job.id.as_str()));
                assert_eq!(claim.expires_at, now.saturating_add(lease));
                job.round.work = Work::Running;
                job.round.claim = Some(Claimed {
                    token: claim.token,
                    service,
                    request,
                    until: claim.expires_at,
                });
            }
            ExternalStage::Claimed => {
                let until = job.round.claim.as_ref().map_or(0, |claim| claim.until);
                assert_eq!(answer, ClaimAnswer::Busy { until });
            }
            ExternalStage::NeedsSettlement
            | ExternalStage::NeedsCompensation
            | ExternalStage::NotServed => assert_eq!(answer, ClaimAnswer::NeedsSettlement),
        }
        Ok(())
    }

    fn report(
        &mut self,
        (job, round): (usize, usize),
        connector: &'static str,
        service: &'static str,
        (outcome, mark): (ReportedOutcome, u64),
    ) -> Outcome<()> {
        let claim = self
            .jobs
            .get(job)
            .and_then(|job| job.rounds().nth(round))
            .and_then(|round| round.claim.clone());
        let (token, owned) = claim.as_ref().map_or_else(
            || ("none".to_owned(), false),
            |claim| {
                let mine = self
                    .jobs
                    .get(job)
                    .is_some_and(|job| job.connector == connector);
                (claim.token.clone(), mine && claim.service == service)
            },
        );
        let answer = self.store.report_external(
            SCOPE,
            self.now,
            (connector, service),
            &token,
            (outcome, &said(mark)?),
        )?;
        if !owned {
            assert_eq!(answer, ReportAnswer::Refused);
            return Ok(());
        }
        let now = self.now;
        let Some(held) = self.jobs.get_mut(job) else {
            return Ok(());
        };
        let current = round == held.past.len();
        let open = held.place == Place::Open;
        let live = current && open && held.round.running(now);
        let known = if current {
            &mut held.round
        } else {
            let Some(past) = held.past.get_mut(round) else {
                return Ok(());
            };
            past
        };
        if let Some((kept, said, at)) = known.report
            && (kept, said) == (outcome, mark)
        {
            assert_eq!(answer, ReportAnswer::Recorded { at, repeated: true });
        } else if live {
            assert_eq!(
                answer,
                ReportAnswer::Recorded {
                    at: now,
                    repeated: false
                }
            );
            known.report = Some((outcome, mark, now));
            match outcome {
                ReportedOutcome::Succeeded | ReportedOutcome::Failed => held.place = Place::Gone,
                ReportedOutcome::TimedOut | ReportedOutcome::Unknown => known.work = Work::Ended,
            }
        } else {
            let differs = known.report.is_some();
            let done = ReportedOutcome::Succeeded;
            let news = known
                .evidence
                .is_none_or(|kept| outcome == done && kept != done);
            if news {
                known.evidence = Some(outcome);
                known.after_reissue = !current;
                self.expire(connector);
            }
            let expected = if differs {
                ReportAnswer::Differs
            } else {
                ReportAnswer::Refused
            };
            assert_eq!(answer, expected);
        }
        Ok(())
    }

    fn settle(
        &mut self,
        index: usize,
        (back, as_seen_before): (u64, bool),
        actor: &'static str,
        decision: &Settlement,
    ) -> Outcome<()> {
        let Some(job) = self.jobs.get(index) else {
            return Ok(());
        };
        let (connector, generation) = (job.connector, job.generation().saturating_sub(back));
        let listed = self.store.read().external_list(connector, self.now, 100)?;
        let mut entries = listed.work;
        entries.extend(listed.compensating);
        entries.extend(listed.earlier);
        let place = self
            .listed(connector, job.earlier)
            .position(|other| other.id == job.id);
        let before = entries
            .iter()
            .filter(|entry| (entry.stage == ExternalStage::NotServed) == job.earlier);
        let Some((operation_key, listed)) = place
            .and_then(|place| before.clone().nth(place))
            .map(|entry| (entry.operation_key.clone(), entry.revision.clone()))
        else {
            return Ok(());
        };
        let withdrawn = self.store.reconcile_outbox(
            SCOPE,
            self.now,
            &job.id,
            generation,
            ReconciliationDecision::NotDispatched,
            None,
        );
        assert!(withdrawn.is_err(), "{} left by another way", job.id);
        let now_seen = (job.view(self.now), listed.clone());
        let (view, revision) = job
            .seen
            .clone()
            .filter(|_| as_seen_before)
            .unwrap_or_else(|| now_seen.clone());
        assert!(
            view == job.view(self.now) || revision != listed,
            "{}",
            job.id
        );
        let taken = settled(self.store.settle_external(
            SCOPE,
            self.now,
            &Settling {
                connector,
                operation_key: &operation_key,
                generation,
                revision: &revision,
                actor,
                decision,
                note: "checked with the other side",
            },
        ))?;
        let Some(job) = self.jobs.get_mut(index) else {
            return Ok(());
        };
        job.seen = Some(now_seen);
        if revision != listed {
            assert!(!taken, "{decision:?} by {actor} on an earlier listing");
            return Ok(());
        }
        self.expire(connector);
        let expected = self
            .jobs
            .get_mut(index)
            .is_some_and(|job| job.settle(generation, actor, decision));
        assert_eq!(taken, expected, "{decision:?} by {actor} at {generation}");
        Ok(())
    }

    fn fence(&mut self) -> Outcome<()> {
        let fenced = self.store.fence_external(SCOPE, self.now, "person")?;
        let mut expected = 0_u64;
        for job in &mut self.jobs {
            if job.place == Place::Open {
                job.round.fenced = true;
                expected = expected.saturating_add(1);
            }
        }
        assert_eq!(fenced, expected);
        Ok(())
    }

    fn restart(&mut self) -> Outcome<()> {
        self.store = HostStore::open_in_memory(model()?)?;
        self.store = open(&self.path)?;
        Ok(())
    }

    fn rows(store: &HostStore) -> Outcome<Vec<String>> {
        let mut image: BTreeMap<String, Vec<String>> = store.read().dump()?;
        Ok(image.remove("_norn_external_work").unwrap_or_default())
    }

    fn running<T>(work: impl Future<Output = Outcome<T>>) -> Outcome<T> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(work)
    }

    fn keep(&mut self) -> Outcome<Kept> {
        self.copies = self.copies.saturating_add(1);
        let export = self.dir.path().join(format!("export-{}", self.copies));
        Self::running(async {
            export_all(&self.store, &mut Exporter::local(&export)?).await;
            Ok(())
        })?;
        Ok(Kept {
            export,
            jobs: self.jobs.clone(),
            rows: Self::rows(&self.store)?,
        })
    }

    fn late_from_a_lost_history(&mut self, which: usize) -> Outcome<()> {
        let Some(claim) = self.lost.get(which).cloned() else {
            return Ok(());
        };
        for connector in CONNECTORS {
            let answer = self.store.report_external(
                SCOPE,
                self.now,
                (connector, claim.service),
                &claim.token,
                (ReportedOutcome::Succeeded, &said(0)?),
            )?;
            assert_eq!(answer, ReportAnswer::Refused, "{connector}");
        }
        Ok(())
    }

    fn restore(&mut self, earlier: bool) -> Outcome<()> {
        let kept = match self.kept.clone() {
            Some(kept) if earlier => kept,
            Some(_) | None => self.keep()?,
        };
        self.copies = self.copies.saturating_add(1);
        let target = self.dir.path().join(format!("copy-{}.sqlite", self.copies));
        let scoped = model()?;
        Self::running(async {
            let mut exporter = Exporter::local(&kept.export)?;
            restore_with_source_identity(&mut exporter, &target, scoped, SCOPE).await?;
            Ok(())
        })?;
        let copy = open(&target)?;
        assert_eq!(Self::rows(&copy)?, kept.rows);
        (self.store, self.path) = (copy, target);
        let before = std::mem::replace(&mut self.jobs, kept.jobs);
        let claims = |jobs: &[Job]| -> Vec<Claimed> {
            jobs.iter()
                .flat_map(Job::rounds)
                .filter_map(|round| round.claim.clone())
                .collect()
        };
        let known = claims(&self.jobs);
        self.lost.extend(
            claims(&before)
                .into_iter()
                .filter(|claim| known.iter().all(|other| other.token != claim.token)),
        );
        for job in &mut self.jobs {
            let seen = before.iter().find(|other| other.id == job.id);
            job.seen = seen.and_then(|other| other.seen.clone());
            if job.place == Place::Open {
                job.round.fenced = true;
            }
        }
        Ok(())
    }

    fn check(&self) -> Outcome<()> {
        let reader = self.store.read();
        for connector in CONNECTORS {
            let expected = self
                .listed(connector, false)
                .map(|job| {
                    let kept = job.round.report.map(|(outcome, _, at)| (outcome, at));
                    let evidence = job.round.evidence;
                    let past = job.past.iter().map(|round| round.evidence);
                    let past = past.collect::<Vec<_>>();
                    (job.generation(), job.stage(self.now), kept, evidence, past)
                })
                .collect::<Vec<_>>();
            let listed = reader.external_list(connector, self.now, 100)?;
            let entries = listed
                .work
                .into_iter()
                .chain(listed.compensating)
                .map(|entry| {
                    let kept = entry.report.map(|report| (report.outcome, report.at));
                    let evidence = entry.evidence.map(|told| told.outcome);
                    let past = entry.attempts.into_iter();
                    let past = past.map(|round| round.evidence.map(|told| told.outcome));
                    let past = past.collect::<Vec<_>>();
                    (entry.generation, entry.stage, kept, evidence, past)
                })
                .collect::<Vec<_>>();
            assert_eq!(entries, expected, "{connector}");
            assert_eq!(listed.earlier.len(), self.listed(connector, true).count());
        }
        Ok(())
    }

    fn versions(&self) -> Outcome<()> {
        for seq in 1..=self.store.export_commit_count()? {
            let record = self
                .store
                .export_record(seq)?
                .ok_or("a commit is missing")?;
            let outside = record.batch.effects.iter().any(|effect| match effect {
                EffectRow::External { change } => {
                    assert!(
                        !matches!(change, ExternalChange::Claim { token, .. } if token.is_empty())
                    );
                    true
                }
                EffectRow::Enqueue { command } => self
                    .jobs
                    .iter()
                    .any(|job| job.id == command.command_id && !job.earlier),
                _ => false,
            });
            assert_eq!(
                record.storage_version.effective() >= EXTERNAL_WORK_VERSION,
                outside,
                "commit {seq}"
            );
        }
        Ok(())
    }
}

fn decision(tc: &TestCase, mark: u64) -> Outcome<Settlement> {
    Ok(match draw(tc, 0_u8..7) {
        0 | 1 => Settlement::Reissue,
        2 => Settlement::RequireCompensation,
        3 => Settlement::Compensated {
            ok: draw(tc, 0_u8..2) == 0,
        },
        4 => Settlement::NotDispatched,
        _ => Settlement::Confirm {
            ok: draw(tc, 0_u8..2) == 0,
            value: said(mark)?,
        },
    })
}

fn history(tc: &TestCase) -> Outcome<()> {
    let mut desk = Desk::new()?;
    desk.enqueue("ledger", false)?;
    for mark in 0..draw(tc, 4_u64..40) {
        let connector = CONNECTORS[draw(tc, 0_usize..2)];
        let service = PEOPLE[draw(tc, 0_usize..4)];
        let job = draw(tc, 0_usize..desk.jobs.len());
        match draw(tc, 0_u8..22) {
            0..=2 => desk.enqueue(connector, draw(tc, 0_u8..6) == 0)?,
            3..=7 => desk.claim(connector, service, draw(tc, 0_u64..12), draw(tc, 1_u64..40))?,
            8..=11 => {
                let rounds = desk.jobs[job].past.len();
                let round = draw(tc, 0_usize..=rounds);
                let (connector, service) = match desk.jobs[job].rounds().nth(round) {
                    Some(Round {
                        claim: Some(claim), ..
                    }) if draw(tc, 0_u8..5) > 0 => (desk.jobs[job].connector, claim.service),
                    _ => (connector, service),
                };
                let outcome = OUTCOMES[draw(tc, 0_usize..4)];
                let report = (outcome, draw(tc, 0_u64..2));
                desk.report((job, round), connector, service, report)?;
            }
            12..=15 => {
                let decision = decision(tc, mark)?;
                let back = u64::from(draw(tc, 0_u8..4) == 0);
                desk.settle(job, (back, draw(tc, 0_u8..3) == 0), service, &decision)?;
            }
            16 | 17 => desk.now = desk.now.saturating_add(draw(tc, 1_u64..60)),
            18 if draw(tc, 0_u8..2) == 0 => desk.fence()?,
            18 => desk.restart()?,
            19 => {
                desk.kept = Some(desk.keep()?);
            }
            20 => desk.late_from_a_lost_history(draw(tc, 0_usize..4))?,
            _ => desk.restore(draw(tc, 0_u8..2) == 0)?,
        }
        desk.check()?;
    }
    desk.versions()
}

#[test]
fn outside_work_follows_its_model_through_restarts_and_restores() {
    assert_hegel(64, |tc| {
        history(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_claim_that_lost_one_of_its_columns_is_refused() -> Outcome<()> {
    let columns = [
        "service",
        "request",
        "token",
        "expires_at",
        "responsible",
        "nonce",
    ];
    norn_testkit::finite::check_oracle(columns, |column| -> Outcome<()> {
        let mut desk = Desk::new()?;
        desk.enqueue("ledger", false)?;
        desk.claim("ledger", PEOPLE[0], 0, 30)?;
        desk.store = HostStore::open_in_memory(model()?)?;
        let engine = NativeEngine::open(&desk.path, StoreOptions::default())?;
        engine.execute(
            &format!("UPDATE \"_norn_external_work\" SET \"{column}\"=NULL"),
            &[],
        )?;
        drop(engine);
        desk.store = open(&desk.path)?;
        let listed = desk.store.read().external_list("ledger", desk.now, 10);
        assert!(
            matches!(listed, Err(CellError::CorruptValue { .. })),
            "{column}"
        );
        Ok(())
    })
}

#[derive(Debug, Clone, Copy)]
enum FenceMix {
    ExternalOnly,
    EarlierOnly,
    MixedWithFifoAndCompensating,
}

fn enqueue_plain_fifo(desk: &mut Desk, id: &str) -> Outcome<()> {
    let command = RuntimeValue::from_json(json!({
        "id": id,
        "generation": 0,
        "payload": {
            "kind": "perform",
            "function": "pay.charge",
            "functionVersion": "1"
        }
    }))?;
    let batch = CommitBatch {
        world: "main".to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: desk.now,
        effects: vec![EffectRow::Enqueue {
            command: OutboxCommand {
                enqueue_position: None,
                command_id: id.to_owned(),
                generation: 0,
                idempotency_key: id.to_owned(),
                deadline: None,
                command,
            },
        }],
        ..CommitBatch::default()
    };
    desk.store.commit(&batch)?;
    Ok(())
}

fn claim_fifo_perform(desk: &mut Desk, command_id: &str) -> Result<(), CellError> {
    let batch = CommitBatch {
        world: "main".to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: desk.now,
        effects: vec![EffectRow::ClaimPerform {
            command_id: command_id.to_owned(),
            generation: 0,
        }],
        ..CommitBatch::default()
    };
    desk.store.commit(&batch).map(|_| ())
}

#[test]
fn fence_external_fences_external_and_fifo_idempotently_and_enables_confirm() -> Outcome<()> {
    let cases = [
        FenceMix::ExternalOnly,
        FenceMix::EarlierOnly,
        FenceMix::MixedWithFifoAndCompensating,
    ];
    norn_testkit::finite::check_oracle(cases, |mix| -> Outcome<()> {
        let mut desk = Desk::new()?;
        let mut expected_fenced = 0_u64;
        if matches!(
            mix,
            FenceMix::ExternalOnly | FenceMix::MixedWithFifoAndCompensating
        ) {
            desk.enqueue("ledger", false)?;
            expected_fenced = expected_fenced.saturating_add(1);
        }
        if matches!(mix, FenceMix::MixedWithFifoAndCompensating) {
            enqueue_plain_fifo(&mut desk, "plain-fifo")?;
            expected_fenced = expected_fenced.saturating_add(1);
        }
        if matches!(
            mix,
            FenceMix::EarlierOnly | FenceMix::MixedWithFifoAndCompensating
        ) {
            desk.enqueue("ledger", true)?;
            expected_fenced = expected_fenced.saturating_add(1);
        }
        if matches!(mix, FenceMix::MixedWithFifoAndCompensating) {
            desk.enqueue("mail", false)?;
            desk.claim("mail", PEOPLE[0], 0, 20)?;
            desk.now = desk.now.saturating_add(30);
            let mail_entry = desk
                .store
                .read()
                .external_list("mail", desk.now, 10)?
                .work
                .into_iter()
                .next()
                .ok_or("missing mail entry")?;
            assert!(matches!(
                desk.store.settle_external(
                    SCOPE,
                    desk.now,
                    &Settling {
                        connector: "mail",
                        operation_key: &mail_entry.operation_key,
                        generation: 0,
                        revision: &mail_entry.revision,
                        actor: "person",
                        decision: &Settlement::RequireCompensation,
                        note: "needs compensation",
                    },
                )?,
                SettleAnswer::Settled { .. }
            ));
        }
        let before_list = desk.store.read().external_list("ledger", desk.now, 10)?;
        if let Some(earlier) = before_list.earlier.first() {
            let confirm_before = desk.store.settle_external(
                SCOPE,
                desk.now,
                &Settling {
                    connector: "ledger",
                    operation_key: &earlier.operation_key,
                    generation: 0,
                    revision: &earlier.revision,
                    actor: "person",
                    decision: &Settlement::Confirm {
                        ok: true,
                        value: said(1)?,
                    },
                    note: "before fence",
                },
            );
            assert!(matches!(
                confirm_before,
                Err(CellError::OutboxLedgerRefused { .. })
            ));
        }
        let first = desk.store.fence_external(SCOPE, desk.now, "person")?;
        let second = desk.store.fence_external(SCOPE, desk.now, "person")?;
        assert_eq!(first, expected_fenced, "{mix:?}");
        assert_eq!(second, expected_fenced, "{mix:?}");
        if matches!(mix, FenceMix::MixedWithFifoAndCompensating) {
            let fifo_ledger = desk
                .store
                .read()
                .outbox_ledger("plain-fifo")?
                .ok_or("missing plain-fifo ledger")?;
            assert_eq!(fifo_ledger.fence(), Some(0));
            assert!(matches!(
                claim_fifo_perform(&mut desk, "plain-fifo"),
                Err(CellError::OutboxLedgerRefused {
                    refusal: OutboxLedgerRefusal::Fenced { fenced_at: 0 },
                    ..
                })
            ));
        }
        let after_list = desk.store.read().external_list("ledger", desk.now, 10)?;
        if let Some(work) = after_list.work.first() {
            assert_eq!(work.stage, ExternalStage::NeedsSettlement);
            assert!(matches!(
                desk.store.settle_external(
                    SCOPE,
                    desk.now,
                    &Settling {
                        connector: "ledger",
                        operation_key: &work.operation_key,
                        generation: 0,
                        revision: &work.revision,
                        actor: "person",
                        decision: &Settlement::Confirm {
                            ok: true,
                            value: said(2)?,
                        },
                        note: "confirmed external after fence",
                    },
                )?,
                SettleAnswer::Settled { .. }
            ));
        }
        if let Some(earlier) = after_list.earlier.first() {
            let not_dispatched = desk.store.settle_external(
                SCOPE,
                desk.now,
                &Settling {
                    connector: "ledger",
                    operation_key: &earlier.operation_key,
                    generation: 0,
                    revision: &earlier.revision,
                    actor: "person",
                    decision: &Settlement::NotDispatched,
                    note: "cannot withdraw once fenced",
                },
            );
            assert!(matches!(
                not_dispatched,
                Err(CellError::OutboxLedgerRefused { .. })
            ));
            let confirmed = desk.store.settle_external(
                SCOPE,
                desk.now,
                &Settling {
                    connector: "ledger",
                    operation_key: &earlier.operation_key,
                    generation: 0,
                    revision: &earlier.revision,
                    actor: "person",
                    decision: &Settlement::Confirm {
                        ok: true,
                        value: said(3)?,
                    },
                    note: "confirmed earlier after fence",
                },
            )?;
            assert!(matches!(confirmed, SettleAnswer::Settled { .. }));
        }
        let kept = desk.keep()?;
        let target = desk.dir.path().join("replayed-fence.sqlite");
        let scoped = model()?;
        Desk::running(async {
            let mut exporter = Exporter::local(&kept.export)?;
            restore_with_source_identity(&mut exporter, &target, scoped, SCOPE).await?;
            Ok(())
        })?;
        Ok(())
    })
}

#[derive(Debug, Clone, Copy)]
enum RevisionCase {
    SettleAfterExpiryDirect(bool),
    SettleAfterExpiryViaClaim(bool),
    FifoDispatchAndOutcome,
}

#[test]
fn external_revision_tracks_lease_expiry_and_fifo_ledger_changes() -> Outcome<()> {
    let cases = [
        RevisionCase::SettleAfterExpiryDirect(true),
        RevisionCase::SettleAfterExpiryDirect(false),
        RevisionCase::SettleAfterExpiryViaClaim(true),
        RevisionCase::SettleAfterExpiryViaClaim(false),
        RevisionCase::FifoDispatchAndOutcome,
    ];
    norn_testkit::finite::check_oracle(cases, |case| -> Outcome<()> {
        let mut desk = Desk::new()?;
        match case {
            RevisionCase::SettleAfterExpiryDirect(confirm)
            | RevisionCase::SettleAfterExpiryViaClaim(confirm) => {
                desk.enqueue("ledger", false)?;
                desk.claim("ledger", PEOPLE[0], 0, 30)?;
                let claimed = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .work
                    .into_iter()
                    .next()
                    .ok_or("missing claimed entry")?;
                assert_eq!(claimed.stage, ExternalStage::Claimed);
                desk.now = desk.now.saturating_add(15);
                let still_live = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .work
                    .into_iter()
                    .next()
                    .ok_or("missing live entry")?;
                assert_eq!(still_live.stage, ExternalStage::Claimed);
                assert_eq!(still_live.revision, claimed.revision);
                desk.now = desk.now.saturating_add(25);
                if matches!(case, RevisionCase::SettleAfterExpiryViaClaim(_)) {
                    let answer = desk.store.claim_external(
                        SCOPE,
                        desk.now,
                        &KEY,
                        &ClaimRequest {
                            connector: "ledger",
                            service: PEOPLE[1],
                            responsible: responsible(PEOPLE[1]),
                            nonce: [1; 16],
                            request_key: "probe-after-expiry",
                            lease_millis: 20,
                        },
                    )?;
                    assert_eq!(answer, ClaimAnswer::NeedsSettlement);
                }
                let decision = if confirm {
                    Settlement::Confirm {
                        ok: true,
                        value: said(9)?,
                    }
                } else {
                    Settlement::Reissue
                };
                let stale = desk.store.settle_external(
                    SCOPE,
                    desk.now,
                    &Settling {
                        connector: "ledger",
                        operation_key: &claimed.operation_key,
                        generation: 0,
                        revision: &claimed.revision,
                        actor: "person",
                        decision: &decision,
                        note: "stale claim revision",
                    },
                );
                assert!(
                    matches!(
                        stale,
                        Err(CellError::ComputeRefused("external.work_changed"))
                    ),
                    "{stale:?}"
                );
                let fresh = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .work
                    .into_iter()
                    .next()
                    .ok_or("missing expired entry")?;
                assert_eq!(fresh.stage, ExternalStage::NeedsSettlement);
                assert_ne!(fresh.revision, claimed.revision);
                let settled = desk.store.settle_external(
                    SCOPE,
                    desk.now,
                    &Settling {
                        connector: "ledger",
                        operation_key: &fresh.operation_key,
                        generation: 0,
                        revision: &fresh.revision,
                        actor: "person",
                        decision: &decision,
                        note: "fresh post-expiry revision",
                    },
                )?;
                assert!(matches!(settled, SettleAnswer::Settled { .. }));
            }
            RevisionCase::FifoDispatchAndOutcome => {
                desk.enqueue("ledger", true)?;
                let requested = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .earlier
                    .into_iter()
                    .next()
                    .ok_or("missing earlier entry")?;
                desk.now = desk.now.saturating_add(10);
                let requested_again = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .earlier
                    .into_iter()
                    .next()
                    .ok_or("missing repeated earlier entry")?;
                assert_eq!(requested_again.revision, requested.revision);
                claim_fifo_perform(&mut desk, "job-0")?;
                let dispatched = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .earlier
                    .into_iter()
                    .next()
                    .ok_or("missing dispatched earlier entry")?;
                assert_ne!(dispatched.revision, requested.revision);
                let stale_before_dispatch = desk.store.settle_external(
                    SCOPE,
                    desk.now,
                    &Settling {
                        connector: "ledger",
                        operation_key: &requested.operation_key,
                        generation: 0,
                        revision: &requested.revision,
                        actor: "person",
                        decision: &Settlement::NotDispatched,
                        note: "stale fifo revision",
                    },
                );
                assert!(matches!(
                    stale_before_dispatch,
                    Err(CellError::ComputeRefused("external.work_changed"))
                ));
                let recorded = desk.store.record_performed("job-0", 0, &said(4)?)?;
                assert!(recorded);
                let resolved = desk
                    .store
                    .read()
                    .external_list("ledger", desk.now, 10)?
                    .earlier
                    .into_iter()
                    .next()
                    .ok_or("missing resolved earlier entry")?;
                assert_ne!(resolved.revision, dispatched.revision);
                assert_ne!(resolved.revision, requested.revision);
            }
        }
        Ok(())
    })
}
