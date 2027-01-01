use std::collections::{BTreeMap, VecDeque};
use std::sync::MutexGuard;

use anyhow::{anyhow, ensure};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use super::*;

const EPOCH_MS: i64 = 1_000_000;
const PUSH_MS: i64 = 50;
const SCOPE: &str = r#"["org","env"]"#;
const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const RUN_WAIT: Duration = Duration::from_secs(45);

#[derive(Clone, Copy)]
struct Order {
    due: i64,
    saved: i64,
}

#[derive(Clone, Copy)]
enum Told {
    Set(Option<i64>),
    Done(i64),
}

#[derive(Default)]
struct Engine {
    timer: Option<i64>,
    fired: Option<i64>,
}

impl Engine {
    fn until(&mut self, now: i64, late: i64) {
        if let Some(at) = self.timer.take_if(|at| at.saturating_add(late) <= now) {
            self.fired = Some(at);
        }
    }

    fn hear(&mut self, told: Told) {
        match told {
            Told::Set(at) => self.timer = at,
            Told::Done(through) => {
                let _done = self.fired.take_if(|at| *at <= through);
            }
        }
    }

    fn wakes(&self, now: i64) -> Option<i64> {
        self.fired.map(|_at| now).or(self.timer)
    }
}

#[derive(Default)]
struct Facts {
    row: Option<Row>,
    generation: i64,
    events: BTreeMap<String, i64>,
    named: u64,
    synced: bool,
    pushed: Option<i64>,
    asked: Option<i64>,
    line: VecDeque<(i64, Told)>,
    spoken: usize,
    heard: usize,
    engine: Engine,
    late: i64,
    orders: Vec<Order>,
    again: Option<i64>,
    saved: usize,
    done: usize,
    tried: i64,
    failing_turns: usize,
    counting: bool,
    steps: usize,
    kill_at: usize,
    refuse_at: usize,
    refuse_steps: usize,
    outage: Option<(usize, i64)>,
    refuses_until: i64,
    refused_until: i64,
    dead: bool,
}

impl Facts {
    fn hear(&mut self, now: i64, through: usize) {
        while self.heard < through {
            let Some((said, told)) = self.line.pop_front() else {
                break;
            };
            self.heard = self.heard.saturating_add(1);
            let at = now.min(said.saturating_add(PUSH_MS));
            self.engine.until(at, self.late);
            self.engine.hear(told);
        }
        self.engine.until(now, self.late);
    }

    fn say(&mut self, now: i64, told: Told) {
        self.spoken = self.spoken.saturating_add(1);
        self.line.push_back((now, told));
    }

    fn push(&mut self, now: i64, at: Option<i64>) {
        (self.synced, self.pushed, self.asked) = (true, at, None);
        self.say(now, Told::Set(at));
    }

    fn rings(&self) -> Option<i64> {
        let asked = self
            .asked
            .map(|at| at.saturating_add(self.late).saturating_add(PUSH_MS));
        self.events.values().copied().chain(asked).min()
    }

    fn sync(&mut self, now: i64) {
        let next = self.events.values().min().copied();
        if !self.synced || self.pushed != next {
            self.push(now, next);
        }
    }
}

struct World {
    start: Instant,
    slot: Mutex<()>,
    facts: std::sync::Mutex<Facts>,
    rearmed: Notify,
    killed: Notify,
}

impl World {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            slot: Mutex::new(()),
            facts: std::sync::Mutex::default(),
            rearmed: Notify::new(),
            killed: Notify::new(),
        }
    }

    fn restarted(&self) -> Self {
        let mut facts = std::mem::take(&mut *self.facts());
        facts.synced = false;
        facts.line.clear();
        facts.heard = facts.spoken;
        Self {
            start: self.start,
            facts: std::sync::Mutex::new(facts),
            ..Self::new()
        }
    }

    fn facts(&self) -> MutexGuard<'_, Facts> {
        self.facts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn time(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis())
            .unwrap_or(i64::MAX)
            .saturating_add(EPOCH_MS)
    }

    async fn step(&self) -> Result<()> {
        let (dead, refused) = {
            let mut facts = self.facts();
            if facts.counting {
                facts.steps = facts.steps.saturating_add(1);
                facts.dead |= facts.steps == facts.kill_at;
            }
            let now = self.time();
            let refusal = facts.outage.filter(|(at, _)| facts.steps == *at);
            if facts.counting
                && let Some((_, lasting)) = refusal
            {
                let until = now.saturating_add(lasting).saturating_add(1);
                facts.refuses_until = facts.refuses_until.max(until);
                facts.refused_until = until;
            }
            let last = facts.refuse_at.saturating_add(facts.refuse_steps);
            let refused = facts.counting && (facts.refuse_at..last).contains(&facts.steps);
            (facts.dead, refused || now < facts.refuses_until)
        };
        if dead {
            self.killed.notify_one();
            std::future::pending::<()>().await;
        }
        sleep(Duration::from_millis(1)).await;
        let now = self.time();
        let mut facts = self.facts();
        let old = facts
            .line
            .iter()
            .take_while(|(said, _)| now >= said.saturating_add(PUSH_MS))
            .count();
        let through = facts.heard.saturating_add(old);
        facts.hear(now, through);
        drop(facts);
        ensure!(!refused, "the database refuses");
        Ok(())
    }

    async fn gap(&self) {
        let _refused = self.step().await;
        let mut facts = self.facts();
        let spoken = facts.spoken;
        facts.hear(self.time(), spoken);
    }

    async fn write<T>(&self, change: impl FnOnce(&mut Facts) -> T) -> Result<T> {
        self.step().await?;
        let (spoken, changed) = {
            let mut facts = self.facts();
            (facts.spoken, change(&mut facts))
        };
        self.step().await?;
        self.facts().hear(self.time(), spoken);
        Ok(changed)
    }

    async fn sync(&self) -> Result<()> {
        self.step().await?;
        self.facts().sync(self.time());
        self.rearmed.notify_one();
        Ok(())
    }

    async fn insert(&self, at: i64) -> Result<String> {
        let named = self
            .write(|facts| {
                facts.named = facts.named.saturating_add(1);
                let name = facts.named.to_string();
                facts.events.insert(name.clone(), at);
                name
            })
            .await?;
        self.sync().await?;
        Ok(named)
    }

    async fn cancel_except(&self, kept: &[String]) -> Result<()> {
        self.step().await?;
        let named: Vec<String> = self.facts().events.keys().cloned().collect();
        for name in named {
            if kept.contains(&name) {
                continue;
            }
            self.write(|facts| facts.events.remove(&name)).await?;
            self.sync().await?;
        }
        Ok(())
    }
}

struct Model(Arc<World>);

#[async_trait::async_trait]
impl WakeEvents for Model {
    async fn insert(&self, at: i64) -> Result<String> {
        self.0.insert(at).await
    }

    async fn cancel_except(&self, kept: &[String]) -> Result<()> {
        self.0.cancel_except(kept).await
    }
}

#[async_trait::async_trait]
impl AlarmSchedule for Model {
    async fn arm_trigger(&self, at: i64) -> Result<i64> {
        arm(self, at, self.0.time()).await
    }

    async fn add_trigger(&self, at: i64) -> Result<()> {
        self.insert(at).await.map(drop)
    }
}

#[async_trait::async_trait]
impl AlarmHost for Model {
    fn now(&self) -> i64 {
        self.0.time()
    }

    async fn row(&self) -> Result<Option<Row>> {
        self.0.step().await?;
        Ok(self.0.facts().row)
    }

    async fn write(&self, at: i64, retries: i64) -> Result<i64> {
        self.0
            .write(|facts| {
                facts.generation = facts.generation.saturating_add(1);
                facts.row = Some(Row {
                    at,
                    retries,
                    generation: facts.generation,
                });
                facts.generation
            })
            .await
    }

    async fn clear(&self) -> Result<bool> {
        self.0.write(|facts| facts.row = None).await?;
        Ok(true)
    }

    async fn disarm(&self) -> Result<()> {
        self.0.cancel_except(&[]).await
    }

    async fn keep_scope(&self, scope: &str) -> Result<()> {
        ensure!(scope == SCOPE, "another scope");
        self.0.write(|_facts| ()).await
    }

    fn wake_at(&self, at: i64) -> Result<()> {
        self.0.facts().push(self.0.time(), Some(at));
        Ok(())
    }

    fn call_back(&self, at: i64) -> Result<()> {
        self.wake_at(at)?;
        self.0.facts().asked = Some(at);
        self.0.rearmed.notify_one();
        Ok(())
    }
}

async fn turn(world: &World, pause: i64) -> Result<Option<i64>> {
    let slot = world.slot.lock().await;
    let now = world.time();
    world.facts().tried = now;
    let fails = {
        let mut facts = world.facts();
        let fails = facts.failing_turns > 0;
        facts.failing_turns = facts.failing_turns.saturating_sub(1);
        fails
    };
    world.step().await?;
    if fails {
        return Err(anyhow!("the turn fails"));
    }
    world
        .write(|facts| {
            let before = facts.orders.len();
            facts.orders.retain(|order| order.due > now);
            let delivered = before.saturating_sub(facts.orders.len());
            facts.done = facts.done.saturating_add(delivered);
            if delivered > 0
                && let Some(due_in) = facts.again.take()
            {
                let due = now.saturating_add(due_in);
                facts.orders.push(Order { due, saved: now });
                facts.saved = facts.saved.saturating_add(1);
            }
        })
        .await?;
    drop(slot);
    sleep(Duration::from_millis(u64::try_from(pause).unwrap_or(0))).await;
    let slot = world.slot.lock().await;
    let next = world.facts().orders.iter().map(|order| order.due).min();
    drop(slot);
    sleep(Duration::from_millis(1)).await;
    Ok(next)
}

async fn run(world: Arc<World>, alarm: Arc<Alarm>, wake: Wake, pause: i64) {
    let host = Model(Arc::clone(&world));
    if Alarm::or_call_back_on(&host, world.step()).await.is_ok() {
        let handler = |_delivery| turn(&world, pause);
        let _fired = alarm.fire_on(&host, wake, world.time(), handler).await;
    }
}

async fn pass(world: Arc<World>, alarm: Arc<Alarm>, pause: i64, due: usize, now: i64) {
    let mut runs = JoinSet::new();
    for _event in 0..due {
        let wake = alarm.enter();
        runs.spawn(run(Arc::clone(&world), Arc::clone(&alarm), wake, pause));
        let _late = tokio::time::timeout(RUN_WAIT, runs.join_next()).await;
    }
    world.facts().say(world.time(), Told::Done(now));
    while runs.join_next().await.is_some() {}
}

async fn ring(world: Arc<World>, alarm: Arc<Alarm>, pause: i64) {
    let mut passes = JoinSet::new();
    let mut opening = true;
    loop {
        let event = world.facts().rings();
        let now = world.time();
        let wait = async {
            match event {
                _ if opening => {}
                Some(at) => {
                    let wait = u64::try_from(at.saturating_sub(now)).unwrap_or(0);
                    sleep(Duration::from_millis(wait)).await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = world.rearmed.notified() => continue,
            () = wait => {}
        }
        let now = world.time();
        let taken = world
            .write(|facts| {
                let before = facts.events.len();
                facts.events.retain(|_, at| *at > now);
                before.saturating_sub(facts.events.len())
            })
            .await;
        let Ok(due) = taken else {
            sleep(Duration::from_secs(1)).await;
            continue;
        };
        opening = false;
        let _logged = world.sync().await;
        {
            let mut facts = world.facts();
            facts.asked = facts.asked.filter(|at| *at > now);
            if due > 0 {
                facts.tried = now;
            }
        }
        world.gap().await;
        passes.spawn(pass(
            Arc::clone(&world),
            Arc::clone(&alarm),
            pause,
            due,
            now,
        ));
    }
}

async fn request(world: Arc<World>, alarm: Arc<Alarm>, after: i64, due_in: i64) {
    sleep(Duration::from_millis(u64::try_from(after).unwrap_or(0))).await;
    let host = Model(Arc::clone(&world));
    let save = async {
        let _slot = world.slot.lock().await;
        let _covered = alarm.guard_on(&host, SCOPE).await?;
        let due = world.time().saturating_add(due_in);
        let clock = Arc::clone(&world);
        world
            .write(move |facts| {
                let saved = clock.time();
                facts.orders.push(Order { due, saved });
                facts.saved = facts.saved.saturating_add(1);
            })
            .await?;
        anyhow::Ok(world.facts().orders.iter().map(|order| order.due).min())
    };
    let (alarm, host) = (&alarm, &host);
    let arm = |next: Option<i64>| async move {
        let Some(at) = next else {
            return ((), Arming::NotAsked);
        };
        let kept = host.keep_scope(SCOPE).await;
        match (kept, alarm.set_earliest_on(host, at).await) {
            (Ok(()), Ok(())) => ((), Arming::Settled),
            _ => ((), Arming::Failed),
        }
    };
    let _answer = alarm.saving(save, |_error| false, arm).await;
}

async fn begin(world: &Arc<World>, tasks: &mut JoinSet<()>, pause: i64) -> Result<Arc<Alarm>> {
    let alarm = Arc::<Alarm>::default();
    let store = Arc::clone(world);
    let wanted = move || {
        let world = Arc::clone(&store);
        async move {
            let _slot = world.slot.lock().await;
            world.step().await?;
            Ok(world.facts().orders.iter().map(|order| order.due).min())
        }
    };
    alarm.start_on(Model(Arc::clone(world)), wanted).await?;
    tasks.spawn(ring(Arc::clone(world), Arc::clone(&alarm), pause));
    Ok(alarm)
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    earlier: Option<i64>,
    failing_turns: usize,
    begins: i64,
    requests: [Option<(i64, i64)>; 2],
    asleep_after: Option<i64>,
    pause: i64,
    again: Option<i64>,
    late: i64,
    outage: Option<(usize, i64)>,
    refusals: bool,
    retried: bool,
    restarts: bool,
}

impl Plan {
    fn prepare(self, world: &World) {
        let mut facts = world.facts();
        facts.late = self.late;
        if self.retried {
            let (saved, at) = (EPOCH_MS, EPOCH_MS.saturating_add(5 * SECOND));
            facts.orders.push(Order { due: at, saved });
            (facts.saved, facts.generation) = (1, 1);
            facts.row = Some(Row {
                at,
                retries: 9,
                generation: 1,
            });
        }
    }
}

fn around_a_wake(plain: Plan, late: i64, due_in: i64) -> Vec<Plan> {
    let mut plans = Vec::new();
    for failing_turns in 0..=2 {
        let every = if late == 0 && failing_turns == 0 && due_in == 3 * SECOND {
            1
        } else {
            4
        };
        for around in (-10..=60).step_by(every) {
            if due_in > MINUTE || failing_turns > 0 && (late > 0 || due_in == 0) {
                continue;
            }
            plans.push(Plan {
                earlier: Some(5 * SECOND),
                failing_turns,
                refusals: false,
                begins: (5 * SECOND).saturating_add(around),
                requests: [Some((0, due_in)), None],
                late,
                ..plain
            });
        }
    }
    plans
}

fn starts(plain: Plan) -> Vec<Plan> {
    let mut plans = Vec::new();
    for earlier in [0, 3 * SECOND, 30 * SECOND, 10 * MINUTE] {
        for begins in (1..=61).step_by(4).chain([
            2_990,
            3 * SECOND,
            3_010,
            3_060,
            20 * SECOND,
            30 * SECOND,
            30_060,
            MINUTE,
            61 * SECOND,
            91 * SECOND,
        ]) {
            for first in [None, Some((5, 0))] {
                plans.push(Plan {
                    earlier: Some(earlier),
                    begins,
                    requests: [first, None],
                    refusals: false,
                    restarts: true,
                    ..plain
                });
            }
        }
    }
    plans
}

fn long_runs(plain: Plan) -> Vec<Plan> {
    (20..=110)
        .flat_map(|at| {
            [
                (at, false, SECOND),
                (at, true, SECOND),
                (at, true, 4 * SECOND),
            ]
        })
        .filter(|(at, retried, _)| *retried || *at <= 90)
        .map(|(at, retried, after)| Plan {
            earlier: (!retried).then_some(5 * SECOND),
            retried,
            begins: (5 * SECOND).saturating_sub(20),
            requests: [Some((after, 0)), None],
            pause: 130 * SECOND,
            outage: Some((at, 0)),
            refusals: false,
            ..plain
        })
        .collect()
}

fn plans() -> Vec<Plan> {
    let plain = Plan {
        earlier: None,
        failing_turns: 0,
        begins: SECOND,
        requests: [None; 2],
        asleep_after: None,
        pause: 0,
        again: None,
        late: 0,
        outage: None,
        refusals: true,
        retried: false,
        restarts: false,
    };
    let mut plans = long_runs(plain);
    plans.extend(starts(plain));
    for late in [0, 100] {
        for due_in in [0, 3 * SECOND, 10 * MINUTE] {
            if late > 0 && due_in != 3 * SECOND {
                continue;
            }
            let first = Some((0, due_in));
            for earlier in [None, Some(30 * SECOND), Some(60 * MINUTE)] {
                if late > 0 {
                    continue;
                }
                for second in [None, Some((2, 2 * SECOND)), Some((70 * SECOND, MINUTE))] {
                    for asleep_after in [None, Some(20), Some(5 * SECOND)] {
                        plans.push(Plan {
                            earlier,
                            requests: [first, second],
                            asleep_after,
                            late,
                            ..plain
                        });
                    }
                }
            }
            plans.extend(around_a_wake(plain, late, due_in));
            for after in (30_010..=30_050).step_by(4) {
                if due_in > MINUTE {
                    continue;
                }
                for (begun, at) in [(None, 4), (first, 12)] {
                    plans.push(Plan {
                        earlier: Some(5 * SECOND),
                        begins: (5 * SECOND).saturating_sub(20),
                        requests: [begun, Some((after, due_in))],
                        late,
                        outage: Some((at, 25 * SECOND)),
                        ..plain
                    });
                }
            }
            for after in (31_000..=33_100).step_by(150) {
                plans.push(Plan {
                    earlier: Some(5 * SECOND),
                    begins: (5 * SECOND).saturating_sub(20),
                    requests: [None, Some((after, due_in))],
                    late,
                    outage: Some((4, 31 * SECOND)),
                    ..plain
                });
            }
            for pause in [2_500, 35 * SECOND, 130 * SECOND] {
                if late > 0 || due_in > MINUTE {
                    continue;
                }
                for after in [500, 2_005, 2_020, 2_400, 29_000, 32_010, 34_990] {
                    for again in [None, Some(3 * SECOND)] {
                        plans.push(Plan {
                            earlier: Some(5 * SECOND),
                            begins: (5 * SECOND).saturating_sub(20),
                            requests: [Some((after, due_in)), None],
                            pause,
                            again,
                            late,
                            ..plain
                        });
                    }
                }
            }
        }
    }
    plans
}

fn latest(facts: &Facts, order: &Order, killed: i64) -> i64 {
    let lasting = facts.outage.is_some_and(|(_, lasting)| lasting > 0);
    let after = if lasting && order.saved <= facts.refused_until {
        LAST_MS
    } else {
        30 * SECOND
    };
    order
        .due
        .max(order.saved.saturating_add(MINUTE))
        .max(facts.tried.saturating_add(MINUTE))
        .saturating_add(after)
        .max(killed)
}

async fn everything_ends(world: &World, engine: i64, end: i64) -> Result<()> {
    let wait = engine.saturating_sub(world.time());
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    let world = Arc::new(world.restarted());
    let mut tasks = JoinSet::new();
    let _alarm = begin(&world, &mut tasks, 0).await?;
    let wait = end.saturating_sub(world.time()).saturating_add(5 * SECOND);
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    {
        let facts = world.facts();
        ensure!(
            facts.orders.is_empty() && facts.done == facts.saved,
            "{} of {} timers ran after the restart",
            facts.done,
            facts.saved
        );
    }
    let quiet = LAST_MS.saturating_add(2 * MINUTE);
    sleep(Duration::from_millis(u64::try_from(quiet).unwrap_or(0))).await;
    tasks.shutdown().await;
    let now = world.time();
    let mut facts = world.facts();
    let spoken = facts.spoken;
    facts.hear(now, spoken);
    let engine = facts.engine.wakes(now);
    ensure!(
        engine.is_none() && facts.events.is_empty() && facts.row.is_none(),
        "with no timer left, the engine wakes at {engine:?}, {} events and the row {:?} stay",
        facts.events.len(),
        facts.row
    );
    Ok(())
}

async fn one_life(
    plan: Plan,
    kill_at: usize,
    (refuse_at, refuse_steps): (usize, usize),
) -> Result<bool> {
    let mut world = Arc::new(World::new());
    let mut tasks = JoinSet::new();
    plan.prepare(&world);
    let mut alarm = begin(&world, &mut tasks, plan.pause).await?;
    let born = world.time();
    if let Some(due_in) = plan.earlier {
        let first = request(Arc::clone(&world), Arc::clone(&alarm), 0, due_in);
        if plan.restarts {
            tasks.spawn(first);
        } else {
            first.await;
        }
    }
    let wait = born
        .saturating_add(plan.begins)
        .saturating_sub(world.time());
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    if plan.restarts {
        tasks.shutdown().await;
        world = Arc::new(world.restarted());
    }
    {
        let mut facts = world.facts();
        facts.failing_turns = plan.failing_turns;
        facts.again = plan.again;
        facts.kill_at = kill_at;
        facts.refuse_at = refuse_at;
        facts.refuse_steps = refuse_steps;
        facts.outage = plan.outage;
        facts.counting = true;
    }
    if plan.restarts {
        tokio::select! {
            biased;
            () = world.killed.notified() => world.killed.notify_one(),
            begun = begin(&world, &mut tasks, plan.pause) => alarm = begun?,
        }
    }
    for (after, due_in) in plan.requests.into_iter().flatten() {
        tasks.spawn(request(
            Arc::clone(&world),
            Arc::clone(&alarm),
            after,
            due_in,
        ));
    }
    let rest = async {
        let Some(after) = plan.asleep_after else {
            sleep(Duration::from_secs(150)).await;
            return;
        };
        sleep(Duration::from_millis(u64::try_from(after).unwrap_or(0))).await;
        let handed = alarm.before_sleep_on(&Model(Arc::clone(&world))).await;
        let _slot = world.slot.lock().await;
        let _told = handed.told();
        sleep(Duration::from_millis(100)).await;
    };
    tokio::select! {
        biased;
        () = world.killed.notified() => {}
        () = rest => {}
    }
    tasks.shutdown().await;
    drop(alarm);
    let (killed, engine, end) = {
        let now = world.time();
        let mut facts = world.facts();
        let through = if facts.dead {
            facts.heard
        } else {
            facts.spoken
        };
        facts.hear(now, through);
        let engine = facts.engine.wakes(now);
        for order in &facts.orders {
            let limit = latest(&facts, order, now);
            ensure!(
                engine.is_some_and(|at| at <= limit),
                "the engine wakes at {engine:?} for a timer due {} saved {}, now {now}",
                order.due,
                order.saved
            );
        }
        let end = facts
            .orders
            .iter()
            .map(|order| latest(&facts, order, now))
            .max();
        facts.counting = false;
        facts.again = None;
        facts.refuses_until = 0;
        facts.failing_turns = 0;
        (std::mem::take(&mut facts.dead), engine, end)
    };
    let engine = engine.unwrap_or_else(|| world.time().saturating_add(SECOND));
    let end = end.unwrap_or(engine);
    everything_ends(&world, engine, end).await?;
    Ok(killed)
}

async fn every_kill(plan: Plan) -> Result<[usize; 3]> {
    let mut steps = 0_usize;
    for kill_at in 1.. {
        let dead = one_life(plan, kill_at, (0, 0))
            .await
            .with_context(|| format!("{plan:?} killed at step {kill_at}"))?;
        if !dead {
            break;
        }
        steps = kill_at;
    }
    let mut kills = [steps, 0, 0];
    let [_, one, all] = &mut kills;
    for (killed, refused, before) in [(one, 1, 4), (all, 6, 6)] {
        if !plan.refusals {
            continue;
        }
        for refuse_at in 1..=steps {
            let kill_at = refuse_at.saturating_add(before);
            let dead = one_life(plan, kill_at, (refuse_at, refused))
                .await
                .with_context(|| {
                    format!("{plan:?} refused {refused} from {refuse_at}, killed at step {kill_at}")
                })?;
            *killed = killed.saturating_add(usize::from(dead));
        }
    }
    Ok(kills)
}

fn every_plan(worker: usize, workers: usize) -> Result<[usize; 3]> {
    let mut kills = [0_usize; 3];
    let plans = plans().into_iter().skip(worker).step_by(workers);
    crate::check_oracle(plans, |plan| {
        let killed = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()?
            .block_on(every_kill(plan))?;
        for (sum, killed) in kills.iter_mut().zip(killed) {
            *sum = sum.saturating_add(killed);
        }
        anyhow::Ok(())
    })?;
    Ok(kills)
}

#[test]
fn a_saved_timer_survives_a_kill_at_every_step() -> Result<()> {
    let kills = std::thread::scope(|scope| {
        let workers = [0, 1, 2, 3].map(|worker| scope.spawn(move || every_plan(worker, 4)));
        let mut kills = Vec::new();
        for worker in workers {
            let done = worker
                .join()
                .map_err(|_panic| anyhow!("a worker stopped"))?;
            kills.push(done?);
        }
        anyhow::Ok(kills)
    })?;
    crate::check_oracle(0..3, |sweep: usize| {
        let sum: usize = kills.iter().filter_map(|kills| kills.get(sweep)).sum();
        ensure!(sum > 1_000, "{sum} kills in sweep {sweep}");
        anyhow::Ok(())
    })
}
