use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::NativeEngine;
use norn_kernel::authz::ActorKind;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};

const CONNECTORS: [&str; 2] = ["sample.mail", "sample.books"];
const OUTCOMES: [&str; 4] = ["succeeded", "failed", "timed_out", "unknown"];
const KEEPER: usize = 2;
const KEPT: usize = 6;
const SECOND: usize = 7;
const UNKEPT: usize = 9;
const COMMANDS: &str = "/payload/extensions/norn.v2~11.0.0/action";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    List,
    Claim,
    Report,
    Settle,
}

impl Order {
    const ALL: [Self; 4] = [Self::List, Self::Claim, Self::Report, Self::Settle];

    const fn path(self) -> &'static str {
        match self {
            Self::List => "",
            Self::Claim => ":claim",
            Self::Report => ":report",
            Self::Settle => ":settle",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Queue,
    Wait {
        millis: u64,
    },
    Restart,
    Ask {
        who: usize,
        lane: usize,
        order: Order,
        choice: usize,
        broken: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    Waiting,
    Claimed {
        token: String,
        until: u64,
        by: usize,
    },
    Closed {
        token: String,
        by: usize,
        said: Option<&'static str>,
    },
}

#[derive(Debug, Clone)]
struct Work {
    label: String,
    generation: u64,
    stage: Stage,
    keepers_own: bool,
}

struct World {
    stored: PathBuf,
    documents: Vec<Value>,
    runtime: CellRuntime<NativeEngine>,
    now: u64,
    asked: usize,
    lanes: [VecDeque<Work>; 2],
}

fn actors() -> [LocalActor; 10] {
    let person = |name: &str, roles: &[&str]| {
        LocalActor::new(
            format!("user:{name}"),
            roles.iter().map(|role| (*role).to_owned()).collect(),
        )
        .attested()
    };
    let service = |name: &str, role: &str| LocalActor {
        actor_kind: ActorKind::Service,
        responsible: Some("user:issuer".to_owned()),
        ..LocalActor::new(format!("service:{name}"), vec![role.to_owned()])
            .with_auth_method("api_key")
            .attested()
    };
    [
        service("mail", "mail_worker"),
        service("books", "books_worker"),
        person("keeper", &["keeper"]),
        person("owner", &["owner", "admin", "mail_worker"]),
        service("other", "keeper"),
        LocalActor {
            auth_method: Some("legacy_static_key".to_owned()),
            ..service("old", "mail_worker")
        },
        LocalActor {
            responsible: Some("user:keeper".to_owned()),
            ..service("kept", "mail_worker")
        },
        person("second", &["keeper"]),
        LocalActor {
            verified: false,
            ..person("keeper", &["keeper"])
        },
        LocalActor {
            responsible: None,
            ..service("unkept", "mail_worker")
        },
    ]
}

fn nth<T>(all: &[T], place: usize) -> Result<&T, Failure> {
    Ok(all.get(place).ok_or("no such entry")?)
}

fn actor(who: usize) -> Result<LocalActor, Failure> {
    Ok(actors().into_iter().nth(who).ok_or("no such actor")?)
}

fn at<'a>(told: &'a Value, name: &str) -> &'a Value {
    told.get(name).unwrap_or(&Value::Null)
}

const fn permitted(who: usize, lane: usize, order: Order) -> bool {
    match order {
        Order::Claim | Order::Report => who == lane || (matches!(who, KEPT | UNKEPT) && lane == 0),
        Order::List | Order::Settle => (who == KEEPER || who == SECOND) && lane == 0,
    }
}

fn documents() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/members.json"))?;
    for document in &mut documents {
        if document["artifactId"] == "sample.relabel.action" {
            let action = document.pointer_mut(COMMANDS).ok_or("no action")?;
            action["commands"] = CONNECTORS
                .map(|connector| {
                    json!({
                        "connector": connector, "operation": "update", "doctype": "Note",
                        "name": "ids.card", "fields": {"text": "input.label"}
                    })
                })
                .to_vec()
                .into();
        }
        if document["kind"] == "policy" {
            let rules = document
                .pointer_mut("/payload/rules")
                .and_then(Value::as_array_mut)
                .ok_or("no rules")?;
            for (action, role) in [
                ("norn.serve:sample.mail", "mail_worker"),
                ("norn.serve:sample.books", "books_worker"),
                ("norn.settle:sample.mail", "keeper"),
            ] {
                rules.push(json!({
                    "ruleId": action.replace([':', '.'], "_"), "actions": [action],
                    "resourceType": "norn.Connector", "allOf": [{"role": {"anyOf": [role]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
            }
        }
    }
    Ok(documents)
}

impl World {
    fn open(stored: &Path) -> Result<Self, Failure> {
        let documents = documents()?;
        let now = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        let rows = vec![put_row("sample.Card", "c1", [("label", "one".into())])];
        filled(stored, &documents, &writes(demo_scope().key(), now, rows))?;
        let runtime = opened(stored, &documents)?;
        let now = runtime.advance_clock_to(now);
        Ok(Self {
            stored: stored.to_owned(),
            documents,
            runtime,
            now,
            asked: 0,
            lanes: [VecDeque::new(), VecDeque::new()],
        })
    }

    fn send(&self, by: &LocalActor, path: &str, body: &str) -> Result<(u16, Value), Failure> {
        let request = HttpRequest {
            method: if body.is_empty() { "GET" } else { "POST" }.to_owned(),
            path: path.to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: BTreeMap::new(),
            body: body.to_owned(),
        };
        let answer = self.runtime.dispatch(&request, Some(by));
        Ok((answer.status, serde_json::from_str(&answer.body)?))
    }

    fn queue(&mut self) -> Result<(), Failure> {
        let label = format!("label-{}", self.asked);
        let body =
            json!({"ids": {"card": "c1"}, "input": {"label": label}, "idempotencyKey": label});
        let owner = &actor(3)?;
        let (status, told) = self.send(owner, "/v2/actions/sample.relabel", &body.to_string())?;
        assert_eq!(status, 200, "{told}");
        for lane in &mut self.lanes {
            lane.push_back(Work {
                label: label.clone(),
                generation: 0,
                stage: Stage::Waiting,
                keepers_own: false,
            });
        }
        Ok(())
    }

    fn lane(&mut self, lane: usize) -> Result<&mut VecDeque<Work>, Failure> {
        Ok(self.lanes.get_mut(lane).ok_or("no such lane")?)
    }

    fn close_expired(&mut self, lane: usize) -> Result<(), Failure> {
        let now = self.now;
        if let Some(work) = self.lane(lane)?.front_mut()
            && let Stage::Claimed { token, until, by } = &work.stage
            && now >= *until
        {
            work.stage = Stage::Closed {
                token: token.clone(),
                by: *by,
                said: None,
            };
        }
        Ok(())
    }

    fn listed(&self) -> Result<Vec<Value>, Failure> {
        let path = format!("/v1/connectors/{}/work", CONNECTORS[0]);
        let (status, told) = self.send(&actor(KEEPER)?, &path, "")?;
        assert_eq!(status, 200, "{told}");
        assert_eq!(
            (
                at(&told, "compensating"),
                at(&told, "earlier"),
                at(&told, "partial")
            ),
            (&json!([]), &json!([]), &json!(false))
        );
        Ok(at(&told, "work").as_array().ok_or("no list")?.clone())
    }

    fn check_list(&self) -> Result<(), Failure> {
        let listed = self.listed()?;
        assert_eq!(listed.len(), self.lanes[0].len());
        for (at, (entry, work)) in listed.iter().zip(&self.lanes[0]).enumerate() {
            let stage = match &work.stage {
                Stage::Claimed { until, .. } if self.now < *until => "claimed",
                Stage::Waiting => "waiting",
                Stage::Claimed { .. } | Stage::Closed { .. } => "needs_settlement",
            };
            assert_eq!(entry["stage"], stage, "{at}: {entry}");
            assert_eq!(entry["generation"], work.generation, "{entry}");
            assert_eq!(entry["connector"], CONNECTORS[0]);
        }
        Ok(())
    }

    fn claim(&mut self, who: usize, lane: usize, lease: u64) -> Result<(), Failure> {
        let by = &actor(who)?;
        let path = format!("/v1/connectors/{}/work:claim", nth(&CONNECTORS, lane)?);
        let body = json!({"requestKey": format!("ask-{}", self.asked), "leaseMillis": lease});
        let (status, told) = self.send(by, &path, &body.to_string())?;
        assert_eq!(status, 200, "{told}");
        self.close_expired(lane)?;
        let now = self.now;
        let Some(work) = self.lane(lane)?.front().cloned() else {
            assert_eq!(told, json!({"state": "empty"}));
            return Ok(());
        };
        match &work.stage {
            Stage::Claimed { until, .. } => {
                assert_eq!(told, json!({"state": "busy", "until": until}));
            }
            Stage::Closed { .. } => assert_eq!(told, json!({"state": "needs_settlement"})),
            Stage::Waiting => {
                let until = now.saturating_add(lease);
                let given = at(&told, "work");
                let token = at(given, "token").as_str().ok_or("no token")?.to_owned();
                let expected = json!({"state": "claimed", "work": {
                    "token": token, "operationKey": at(given, "operationKey"),
                    "connector": nth(&CONNECTORS, lane)?, "operation": "update", "doctype": "Note",
                    "name": "c1", "fields": {"text": work.label}, "expiresAt": until
                }});
                assert_eq!(told, expected);
                let (again, same) = self.send(by, &path, &body.to_string())?;
                assert_eq!((again, same), (200, expected));
                if let Some(work) = self.lane(lane)?.front_mut() {
                    work.stage = Stage::Claimed {
                        token,
                        until,
                        by: who,
                    };
                    work.keepers_own |= who == KEPT;
                }
            }
        }
        Ok(())
    }

    fn report(&mut self, who: usize, lane: usize, choice: usize) -> Result<(), Failure> {
        let by = &actor(who)?;
        let path = format!("/v1/connectors/{}/work:report", nth(&CONNECTORS, lane)?);
        let outcome = *nth(&OUTCOMES, choice)?;
        self.close_expired(lane)?;
        let held = self.lane(lane)?.front().map(|work| work.stage.clone());
        let token = match &held {
            Some(Stage::Claimed { token, .. } | Stage::Closed { token, .. }) => token.as_str(),
            Some(Stage::Waiting) | None => "none",
        };
        let body = json!({"token": token, "outcome": outcome, "value": {"id": "note-1"}});
        let (status, told) = self.send(by, &path, &body.to_string())?;
        let recorded = |repeated: bool| (200, json!(repeated), Value::Null);
        let refused = |code: &str| (409, Value::Null, json!(code));
        let wanted = match held {
            Some(Stage::Claimed { by, .. } | Stage::Closed { by, .. }) if by != who => {
                refused("external.no_live_claim")
            }
            Some(Stage::Claimed { .. }) => recorded(false),
            Some(Stage::Closed {
                said: Some(said), ..
            }) if said == outcome => recorded(true),
            Some(Stage::Closed { said: Some(_), .. }) => refused("external.report_differs"),
            Some(Stage::Closed { said: None, .. } | Stage::Waiting) | None => {
                refused("external.no_live_claim")
            }
        };
        assert_eq!(
            (
                status,
                at(&told, "repeated").clone(),
                at(&told, "code").clone()
            ),
            wanted,
            "{told}"
        );
        if status == 200 && wanted.1 == json!(false) {
            if choice < 2 {
                let _done = self.lane(lane)?.pop_front();
            } else if let Some(work) = self.lane(lane)?.front_mut()
                && let Stage::Claimed { token, by, .. } = &work.stage
            {
                work.stage = Stage::Closed {
                    token: token.clone(),
                    by: *by,
                    said: Some(outcome),
                };
            }
        }
        Ok(())
    }

    fn settle(&mut self, who: usize, choice: usize) -> Result<(), Failure> {
        let by = &actor(who)?;
        let path = format!("/v1/connectors/{}/work:settle", CONNECTORS[0]);
        let decisions = [
            json!("reissue"),
            json!("not_dispatched"),
            json!({"confirm": {"ok": true, "value": null}}),
            json!({"confirm": {"ok": false, "value": null}}),
        ];
        let decision = nth(&decisions, choice)?;
        let listed = self.listed()?;
        let first = listed.first();
        let mut body = json!({
            "operationKey": first.map_or_else(|| json!("none"), |work| at(work, "operationKey").clone()),
            "generation": first.map_or_else(|| json!(0), |work| at(work, "generation").clone()),
            "revision": "earlier", "decision": decision, "note": "checked with the provider"
        });
        if let Some(work) = first {
            let (status, told) = self.send(by, &path, &body.to_string())?;
            let code = json!("external.work_changed");
            assert_eq!((status, at(&told, "code")), (409, &code), "{told}");
            if let Some(revision) = body.get_mut("revision") {
                *revision = at(work, "revision").clone();
            }
        }
        let (status, told) = self.send(by, &path, &body.to_string())?;
        self.close_expired(0)?;
        let Some(work) = self.lanes[0].front_mut() else {
            assert_eq!(
                (status, at(&told, "code")),
                (404, &json!("external.unknown_work"))
            );
            return Ok(());
        };
        if who == KEEPER && work.keepers_own {
            let code = json!("external.settled_by_its_service");
            assert_eq!((status, at(&told, "code")), (403, &code), "{told}");
            return Ok(());
        }
        let fits = match (&work.stage, choice) {
            (Stage::Closed { .. }, choice) => choice != 1,
            (Stage::Waiting, 1) => work.generation == 0,
            (Stage::Waiting | Stage::Claimed { .. }, _) => false,
        };
        if !fits {
            let code = json!("external.decision_does_not_fit");
            assert_eq!((status, at(&told, "code")), (409, &code), "{told}");
            return Ok(());
        }
        assert_eq!(status, 200, "{told}");
        if choice == 0 {
            work.stage = Stage::Waiting;
            work.generation = work.generation.saturating_add(1);
        } else {
            let _done = self.lanes[0].pop_front();
        }
        Ok(())
    }

    fn step(&mut self, step: Step) -> Result<(), Failure> {
        self.asked = self.asked.saturating_add(1);
        match step {
            Step::Queue => self.queue()?,
            Step::Wait { millis } => {
                let until = self.now.saturating_add(millis);
                self.now = self.runtime.advance_clock_to(until);
            }
            Step::Restart => {
                let other = opened(&self.stored.with_extension("spare"), &self.documents)?;
                drop(std::mem::replace(&mut self.runtime, other));
                self.runtime = opened(&self.stored, &self.documents)?;
                self.now = self.runtime.advance_clock_to(self.now);
            }
            Step::Ask {
                who,
                lane,
                order,
                choice,
                broken,
            } => {
                let by = &actor(who)?;
                if broken || !permitted(who, lane, order) {
                    let before = self.runtime.head_commit_seq();
                    let path = format!(
                        "/v1/connectors/{}/work{}",
                        nth(&CONNECTORS, lane)?,
                        order.path()
                    );
                    let body = if order == Order::List { "" } else { "{}" };
                    let (status, told) = self.send(by, &path, body)?;
                    let wanted = if (who, lane) == (UNKEPT, 0)
                        && matches!(order, Order::Claim | Order::Report)
                    {
                        (false, 403, json!("external.no_responsible_person"))
                    } else if permitted(who, lane, order) {
                        (body.is_empty(), 400, json!("request.invalid"))
                    } else {
                        (false, 403, json!("authz.denied"))
                    };
                    if !wanted.0 {
                        assert_eq!((status, at(&told, "code")), (wanted.1, &wanted.2), "{told}");
                    }
                    assert_eq!(self.runtime.head_commit_seq(), before);
                } else {
                    match order {
                        Order::List => self.check_list()?,
                        Order::Claim => {
                            self.claim(who, lane, *nth(&[1, 40, 400, 900_000], choice)?)?;
                        }
                        Order::Report => self.report(who, lane, choice)?,
                        Order::Settle => self.settle(who, choice)?,
                    }
                }
            }
        }
        self.check_list()
    }
}

fn step(tc: &hegel::TestCase) -> Step {
    match tc.draw(crate::ints(0_u8, 15)) {
        0..=2 => Step::Queue,
        3..=4 => Step::Wait {
            millis: tc.draw(crate::ints(1_u64, 60)),
        },
        5 => Step::Restart,
        6..=12 => {
            let order = tc.draw(gs::sampled_from(Order::ALL.to_vec()));
            let lane = tc.draw(crate::ints(0_usize, 1));
            let settles = matches!(order, Order::List | Order::Settle);
            Step::Ask {
                who: match (settles, tc.draw(gs::booleans())) {
                    (true, true) => SECOND,
                    (true, false) => KEEPER,
                    (false, true) if lane == 0 => KEPT,
                    (false, _) => lane,
                },
                lane: if settles { 0 } else { lane },
                order,
                choice: tc.draw(crate::ints(0_usize, 3)),
                broken: false,
            }
        }
        _ => Step::Ask {
            who: tc.draw(crate::ints(0_usize, 9)),
            lane: tc.draw(crate::ints(0_usize, 1)),
            order: tc.draw(gs::sampled_from(Order::ALL.to_vec())),
            choice: 0,
            broken: true,
        },
    }
}

fn check(steps: &[Step]) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let mut world = World::open(&directory.path().join("sample.sqlite"))?;
    for taken in steps {
        world.step(*taken)?;
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(40))]
fn connector_work_answers_only_its_service_and_its_settlers(tc: hegel::TestCase) {
    let steps = (0..tc.draw(crate::ints(1_usize, 24)))
        .map(|_| step(&tc))
        .collect::<Vec<_>>();
    let checked = check(&steps).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{steps:?}");
}
