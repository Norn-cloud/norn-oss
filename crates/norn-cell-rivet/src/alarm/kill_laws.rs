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

#[derive(Clone, Copy)]
struct Order {
    due: i64,
    saved: i64,
}

#[derive(Default)]
struct Facts {
    row: Option<Row>,
    generation: i64,
    event: Option<i64>,
    queued: Option<(i64, Option<i64>)>,
    engine: Option<i64>,
    orders: Vec<Order>,
    saved: usize,
    done: usize,
    tried: i64,
    failing_turns: usize,
    counting: bool,
    steps: usize,
    kill_at: usize,
    refuse_at: usize,
    dead: bool,
}

impl Facts {
    fn receive(&mut self) {
        if let Some((_, at)) = self.queued.take() {
            self.engine = at;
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
        Self {
            start: self.start,
            facts: std::sync::Mutex::new(std::mem::take(&mut *self.facts())),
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
            (facts.dead, facts.counting && facts.steps == facts.refuse_at)
        };
        if dead {
            self.killed.notify_one();
            std::future::pending::<()>().await;
        }
        sleep(Duration::from_millis(1)).await;
        let now = self.time();
        let mut facts = self.facts();
        if facts
            .queued
            .is_some_and(|(pushed, _)| now >= pushed.saturating_add(PUSH_MS))
        {
            facts.receive();
        }
        drop(facts);
        ensure!(!refused, "the database refuses");
        Ok(())
    }

    async fn write<T>(&self, change: impl FnOnce(&mut Facts) -> T) -> Result<T> {
        self.step().await?;
        let (pushed, changed) = {
            let mut facts = self.facts();
            (facts.queued, change(&mut facts))
        };
        self.step().await?;
        let mut facts = self.facts();
        if pushed.is_some() && facts.queued == pushed {
            facts.receive();
        }
        Ok(changed)
    }

    fn push(&self, at: Option<i64>) {
        let now = self.time();
        self.facts().queued = Some((now, at));
    }
}

struct Model(Arc<World>);

#[async_trait::async_trait]
impl AlarmSchedule for Model {
    async fn arm_trigger(&self, at: i64) -> Result<()> {
        self.0.write(|facts| facts.event = Some(at)).await?;
        self.0.push(Some(at));
        self.0.rearmed.notify_one();
        Ok(())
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
        self.0.write(|facts| facts.event = None).await?;
        self.0.push(None);
        Ok(())
    }

    async fn keep_scope(&self, scope: &str) -> Result<()> {
        ensure!(scope == SCOPE, "another scope");
        self.0.write(|_facts| ()).await
    }

    fn wake_at(&self, at: i64) -> Result<()> {
        self.0.push(Some(at));
        Ok(())
    }
}

async fn turn(world: &World) -> Result<Option<i64>> {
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
        })
        .await?;
    let next = world.facts().orders.iter().map(|order| order.due).min();
    drop(slot);
    sleep(Duration::from_millis(1)).await;
    Ok(next)
}

async fn ring(world: Arc<World>, alarm: Arc<Alarm>) {
    let host = Model(Arc::clone(&world));
    loop {
        let event = world.facts().event;
        let now = world.time();
        let wait = async {
            match event {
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
        if world.facts().event.is_none_or(|at| at > now) {
            continue;
        }
        {
            let mut facts = world.facts();
            facts.event = None;
            facts.tried = now;
        }
        let wake = alarm.enter();
        let _fired = alarm
            .fire_on(&host, wake, now, |_delivery| turn(&world))
            .await;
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

async fn begin(world: &Arc<World>, tasks: &mut JoinSet<()>) -> Result<Arc<Alarm>> {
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
    tasks.spawn(ring(Arc::clone(world), Arc::clone(&alarm)));
    Ok(alarm)
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    earlier: Option<i64>,
    failing_turns: usize,
    begins: i64,
    requests: [Option<(i64, i64)>; 2],
    asleep_after: Option<i64>,
}

fn plans() -> Vec<Plan> {
    let mut plans = Vec::new();
    for due_in in [0, 3 * SECOND, 10 * MINUTE] {
        for earlier in [None, Some(30 * SECOND), Some(60 * MINUTE)] {
            for second in [None, Some((2, 2 * SECOND)), Some((70 * SECOND, MINUTE))] {
                for asleep_after in [None, Some(20), Some(5 * SECOND)] {
                    plans.push(Plan {
                        earlier,
                        failing_turns: 0,
                        begins: SECOND,
                        requests: [Some((0, due_in)), second],
                        asleep_after,
                    });
                }
            }
        }
        for failing_turns in 0..=2 {
            for around in -6..=14 {
                plans.push(Plan {
                    earlier: Some(5 * SECOND),
                    failing_turns,
                    begins: (5 * SECOND).saturating_add(around),
                    requests: [Some((0, due_in)), None],
                    asleep_after: None,
                });
            }
        }
    }
    plans
}

fn latest(facts: &Facts, order: &Order) -> i64 {
    order
        .due
        .max(order.saved.saturating_add(MINUTE))
        .max(facts.tried.saturating_add(MINUTE))
}

async fn one_life(plan: Plan, kill_at: usize, refuse_at: usize) -> Result<(usize, bool)> {
    let world = Arc::new(World::new());
    let mut tasks = JoinSet::new();
    let alarm = begin(&world, &mut tasks).await?;
    let born = world.time();
    if let Some(due_in) = plan.earlier {
        request(Arc::clone(&world), Arc::clone(&alarm), 0, due_in).await;
    }
    let wait = born
        .saturating_add(plan.begins)
        .saturating_sub(world.time());
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    {
        let mut facts = world.facts();
        facts.failing_turns = plan.failing_turns;
        facts.kill_at = kill_at;
        facts.refuse_at = refuse_at;
        facts.counting = true;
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
            sleep(Duration::from_secs(90)).await;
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
    let (steps, killed, engine, end) = {
        let now = world.time();
        let mut facts = world.facts();
        if !facts.dead {
            facts.receive();
        }
        for order in &facts.orders {
            let limit = latest(&facts, order);
            ensure!(
                facts.engine.is_some_and(|at| at <= limit),
                "the engine holds {:?} for a timer due {} saved {}, now {now}",
                facts.engine,
                order.due,
                order.saved
            );
        }
        let end = facts.orders.iter().map(|order| latest(&facts, order)).max();
        facts.counting = false;
        facts.queued = None;
        facts.failing_turns = 0;
        (
            facts.steps,
            std::mem::take(&mut facts.dead),
            facts.engine,
            end,
        )
    };
    let (Some(engine), Some(end)) = (engine, end) else {
        return Ok((steps, killed));
    };
    let wait = engine.saturating_sub(world.time());
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    let world = Arc::new(world.restarted());
    let mut tasks = JoinSet::new();
    let _alarm = begin(&world, &mut tasks).await?;
    let wait = end.saturating_sub(world.time()).saturating_add(5 * SECOND);
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    tasks.shutdown().await;
    let facts = world.facts();
    ensure!(
        facts.orders.is_empty() && facts.done == facts.saved,
        "{} of {} timers ran after the restart",
        facts.done,
        facts.saved
    );
    drop(facts);
    Ok((steps, killed))
}

#[tokio::test(start_paused = true)]
async fn a_saved_timer_survives_a_kill_at_every_step() -> Result<()> {
    let (mut kills, mut refusals) = (0_usize, 0_usize);
    for plan in plans() {
        let (steps, _) = one_life(plan, 0, 0)
            .await
            .with_context(|| format!("{plan:?} without a kill"))?;
        for kill_at in 1..=steps {
            let (_, killed) = one_life(plan, kill_at, 0)
                .await
                .with_context(|| format!("{plan:?} killed at step {kill_at}"))?;
            kills = kills.saturating_add(usize::from(killed));
            let (_, killed) = one_life(plan, kill_at, kill_at.saturating_sub(4))
                .await
                .with_context(|| format!("{plan:?} refused, then killed at step {kill_at}"))?;
            refusals = refusals.saturating_add(usize::from(killed));
        }
    }
    ensure!(
        kills > 1_000 && refusals > 1_000,
        "{kills} and {refusals} kills"
    );
    Ok(())
}
