use std::collections::BTreeMap;
use std::sync::MutexGuard;

use anyhow::{anyhow, ensure};
use tokio::sync::{Notify, OwnedRwLockWriteGuard, RwLock};
use tokio::task::{Id, JoinSet, try_id};
use tokio::time::{Instant, sleep, timeout};

use super::*;

const EPOCH_MS: i64 = 1_000_000;
const BUSY_LIVES: u64 = 600;
const RESTED_LIVES: u64 = 800;
const SHAKY_LIVES: u64 = 1_000;
const SEEDS: u64 = 1_100;
const LONGEST_WAIT_MS: i64 = 60_000;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ (mixed >> 31)).checked_rem(sides).unwrap_or(0)
    }

    fn chance(&mut self, one_in: u64) -> bool {
        self.roll(one_in) == 0
    }

    fn millis(&mut self, longest: u64) -> i64 {
        i64::try_from(self.roll(longest)).unwrap_or(0)
    }

    fn wait(&mut self, longest: u64) -> Duration {
        Duration::from_millis(self.roll(longest))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cell,
    Agent,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Awake,
    FallingAsleep,
    Asleep,
    Back,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Trouble {
    #[default]
    None,
    Past,
    Fresh,
}

struct Opened;

#[derive(Debug)]
struct Panicked;

impl std::fmt::Display for Panicked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the call panics after its save")
    }
}

impl std::error::Error for Panicked {}

#[derive(Default)]
struct Facts {
    row: Option<Row>,
    generation: i64,
    trigger: Option<i64>,
    timer: Option<i64>,
    engine: Option<i64>,
    told: Vec<(i64, i64)>,
    orders: Vec<i64>,
    broken: bool,
    trouble: Trouble,
    asking: bool,
    waited_out: bool,
    entered: usize,
    arrived: usize,
    armed_before_arrival: usize,
    handling: usize,
    failed_at: Option<i64>,
    failures: i64,
    rewrites: usize,
    crossed: usize,
    armed_generation: Option<i64>,
    watcher: Option<Id>,
    watch_armed_at: Option<i64>,
    stage: Stage,
    changed_at: i64,
    tried_at: i64,
    requests: Vec<Id>,
    requesting: usize,
    asked_unopened: usize,
    problems: Vec<(i64, &'static str)>,
}

struct World {
    kind: Kind,
    shaky: bool,
    crossing: bool,
    start: Instant,
    gate: Arc<RwLock<()>>,
    slot: Arc<Mutex<Option<Opened>>>,
    facts: std::sync::Mutex<Facts>,
    rearmed: Notify,
}

impl World {
    fn new(kind: Kind, shaky: bool, crossing: bool) -> Self {
        Self {
            kind,
            shaky,
            crossing,
            start: Instant::now(),
            gate: Arc::default(),
            slot: Arc::default(),
            facts: std::sync::Mutex::default(),
            rearmed: Notify::new(),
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

    fn problem(&self, what: &'static str) {
        let at = self.time().saturating_sub(EPOCH_MS);
        self.facts().problems.push((at, what));
    }

    async fn database(&self) -> Result<()> {
        let _shared = self.gate.read().await;
        sleep(Duration::from_millis(1)).await;
        self.check_watch_stopped();
        let mut facts = self.facts();
        if facts.broken {
            facts.trouble = Trouble::Fresh;
            return Err(anyhow!("the database refuses"));
        }
        Ok(())
    }

    async fn transaction(&self, length: Duration) -> Result<OwnedRwLockWriteGuard<()>> {
        let open = Arc::clone(&self.gate).write_owned().await;
        sleep(length).await;
        if self.facts().broken {
            return Err(anyhow!("the transaction is refused"));
        }
        Ok(open)
    }

    fn next_order(&self) -> Option<i64> {
        self.facts().orders.iter().copied().min()
    }

    fn save_row(&self) {
        let now = self.time();
        let mut facts = self.facts();
        facts.changed_at = now;
        let next = facts.orders.iter().copied().min();
        facts.generation = facts.generation.saturating_add(1);
        let generation = facts.generation;
        facts.row = next.map(|at| Row {
            at,
            retries: 0,
            generation,
        });
        if facts.handling == 0 {
            facts.failed_at = None;
            facts.failures = 0;
        }
    }

    fn check_watch_stopped(&self) {
        let facts = self.facts();
        let watch = facts.watcher.is_some() && facts.watcher == try_id();
        let left = watch && facts.stage == Stage::Asleep && !facts.waited_out;
        drop(facts);
        if left {
            self.problem("falling asleep doesn't wait for the watch");
        }
    }

    fn check_watch_reads(&self) {
        let now = self.time();
        let facts = self.facts();
        if facts.watcher.is_none() || facts.watcher != try_id() {
            return;
        }
        let ended = facts.stage == Stage::Asleep;
        let early = facts.trouble == Trouble::None
            && now > facts.changed_at.saturating_add(1_000)
            && facts
                .row
                .is_none_or(|row| row.at.saturating_add(LATE_MS) > now);
        drop(facts);
        if ended {
            self.problem("the watch reads after sleep began");
        }
        if early {
            self.problem("the watch reads although nothing is overdue or unknown");
        }
    }

    fn check_arm(&self) {
        let now = self.time();
        let mut facts = self.facts();
        let caller = try_id();
        let waking = facts.arrived > 0;
        if caller.is_some() && facts.watcher == caller {
            let soon = facts
                .watch_armed_at
                .is_some_and(|before| now < before.saturating_add(RETRY_FIRST_MS));
            facts.watch_armed_at = Some(now);
            if facts.entered > 0 && !waking {
                facts.armed_before_arrival = facts.armed_before_arrival.saturating_add(1);
            }
            drop(facts);
            if waking {
                self.problem("the watch arms while a wake runs or waits");
            }
            if soon {
                self.problem("the watch arms twice without a pause");
            }
            return;
        }
        let armed_already = facts
            .row
            .is_some_and(|row| facts.armed_generation == Some(row.generation));
        let request = caller.is_some_and(|caller| facts.requests.contains(&caller));
        drop(facts);
        if self.kind == Kind::Cell && request && waking && armed_already {
            self.problem("a request arms a kept row again while a wake runs or waits");
        }
    }
}

struct Model(Arc<World>);

#[async_trait::async_trait]
impl AlarmSchedule for Model {
    async fn arm_trigger(&self, at: i64) -> Result<i64> {
        self.0.check_arm();
        self.0.facts().armed_generation = None;
        self.0.database().await?;
        self.0.facts().trigger = Some(at);
        self.0.database().await?;
        let mut facts = self.0.facts();
        facts.trigger = Some(at);
        facts.timer = Some(at);
        facts.engine = Some(at);
        facts.armed_generation = facts.row.map(|row| row.generation);
        drop(facts);
        self.0.rearmed.notify_one();
        Ok(at.max(self.0.time()).saturating_add(BACKUP_MS))
    }

    async fn add_trigger(&self, _at: i64) -> Result<()> {
        self.0.database().await
    }
}

#[async_trait::async_trait]
impl AlarmHost for Model {
    fn now(&self) -> i64 {
        self.0.time()
    }

    async fn row(&self) -> Result<Option<Row>> {
        self.0.check_watch_reads();
        self.0.database().await?;
        Ok(self.0.facts().row)
    }

    async fn write(&self, at: i64, retries: i64) -> Result<i64> {
        self.0.database().await?;
        let now = self.0.time();
        let mut facts = self.0.facts();
        facts.changed_at = now;
        facts.generation = facts.generation.saturating_add(1);
        let generation = facts.generation;
        facts.row = Some(Row {
            at,
            retries,
            generation,
        });
        let request = try_id().is_some_and(|caller| facts.requests.contains(&caller));
        if request && facts.handling == 0 {
            facts.failed_at = None;
            facts.failures = 0;
        } else if request {
            facts.rewrites = facts.rewrites.saturating_add(1);
        }
        Ok(generation)
    }

    async fn clear(&self) -> Result<bool> {
        self.0.database().await?;
        let now = self.0.time();
        let mut facts = self.0.facts();
        facts.changed_at = now;
        facts.row = None;
        Ok(true)
    }

    async fn disarm(&self) -> Result<()> {
        self.0.database().await?;
        let mut facts = self.0.facts();
        facts.trigger = None;
        facts.timer = None;
        facts.engine = None;
        Ok(())
    }

    async fn keep_scope(&self, _scope: &str) -> Result<()> {
        self.0.database().await
    }

    fn wake_at(&self, at: i64) -> Result<()> {
        let now = self.0.time();
        let mut facts = self.0.facts();
        facts.told.push((now, at));
        facts.engine = Some(at);
        Ok(())
    }

    fn call_back(&self, at: i64) -> Result<()> {
        self.0.facts().engine = Some(at);
        Ok(())
    }
}

struct Entered {
    world: Arc<World>,
    arrived: bool,
}

impl Entered {
    fn new(world: &Arc<World>) -> Self {
        let mut facts = world.facts();
        facts.entered = facts.entered.saturating_add(1);
        Self {
            world: Arc::clone(world),
            arrived: false,
        }
    }

    fn arrive(&mut self) {
        self.arrived = true;
        let mut facts = self.world.facts();
        facts.arrived = facts.arrived.saturating_add(1);
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        let mut facts = self.world.facts();
        facts.entered = facts.entered.saturating_sub(1);
        facts.arrived = facts.arrived.saturating_sub(usize::from(self.arrived));
    }
}

struct Handling(Arc<World>);

impl Handling {
    fn new(world: &Arc<World>, delivery: Delivery) -> Self {
        let now = world.time();
        let mut facts = world.facts();
        facts.handling = facts.handling.saturating_add(1);
        facts.rewrites = 0;
        facts.watch_armed_at = None;
        facts.tried_at = now;
        let twice = facts.handling > 1;
        let early = facts
            .failed_at
            .is_some_and(|failed| now < failed.saturating_add(RETRY_FIRST_MS));
        let forgotten = facts.trouble != Trouble::Fresh && delivery.retry_count < facts.failures;
        drop(facts);
        if twice {
            world.problem("two handlers run at the same time");
        }
        if early {
            world.problem("the next try starts within two seconds of a failure");
        }
        if forgotten {
            world.problem("the failure count went back without a success");
        }
        Self(Arc::clone(world))
    }
}

impl Drop for Handling {
    fn drop(&mut self) {
        let mut facts = self.0.facts();
        facts.handling = facts.handling.saturating_sub(1);
    }
}

#[derive(Clone, Copy)]
struct Turn {
    on_its_way: Duration,
    refused_for: Duration,
    queue: Duration,
    length: Duration,
    in_transaction: bool,
    fails: bool,
    dropped_after: Option<Duration>,
}

impl Turn {
    fn draw(dice: &mut Dice) -> Self {
        let length = match dice.roll(8) {
            0..=3 => Duration::from_millis(5),
            4..=5 => dice.wait(6_000),
            6 => dice.wait(40_000),
            _ => dice.wait(120_000),
        };
        Self {
            on_its_way: Duration::ZERO,
            refused_for: Duration::ZERO,
            queue: if dice.chance(4) {
                dice.wait(20_000)
            } else {
                Duration::ZERO
            },
            length,
            in_transaction: dice.chance(2),
            fails: dice.chance(3),
            dropped_after: dice.chance(8).then(|| dice.wait(30_000)),
        }
    }

    fn crossed(dice: &mut Dice) -> Self {
        Self {
            length: dice.wait(4_000),
            fails: dice.chance(2),
            ..Self::GENTLE
        }
    }

    const GENTLE: Self = Self {
        on_its_way: Duration::ZERO,
        refused_for: Duration::ZERO,
        queue: Duration::ZERO,
        length: Duration::from_millis(5),
        in_transaction: false,
        fails: false,
        dropped_after: None,
    };
}

async fn answer_again(world: Arc<World>, after: Duration) {
    sleep(after).await;
    world.facts().broken = false;
}

async fn handle(world: Arc<World>, turn: Turn, delivery: Delivery) -> Result<Option<i64>> {
    let _handling = Handling::new(&world, delivery);
    let slot = match world.kind {
        Kind::Cell => {
            let mut slot = world.slot.lock().await;
            *slot = Some(Opened);
            Some(slot)
        }
        Kind::Agent => None,
    };
    let now = world.time();
    let worked = if turn.in_transaction {
        world.transaction(turn.length).await.map(drop)
    } else {
        sleep(turn.length).await;
        world.database().await
    };
    drop(slot);
    let ended = world.time();
    let mut facts = world.facts();
    if turn.fails || worked.is_err() {
        facts.failures = facts.failures.saturating_add(1);
        facts.crossed = facts.crossed.saturating_add(facts.rewrites.min(1));
        facts.failed_at = Some(ended);
        if !turn.refused_for.is_zero() {
            facts.broken = true;
            drop(facts);
            tokio::spawn(answer_again(Arc::clone(&world), turn.refused_for));
        }
        return Err(anyhow!("the handler fails"));
    }
    facts.orders.retain(|at| *at > now);
    facts.failures = 0;
    facts.failed_at = None;
    if facts.trouble == Trouble::Fresh {
        facts.trouble = Trouble::Past;
    }
    Ok(facts.orders.iter().copied().min())
}

async fn run_wake(world: Arc<World>, alarm: Arc<Alarm>, turn: Turn, mut entered: Entered) {
    if !turn.on_its_way.is_zero() {
        sleep(turn.on_its_way).await;
    }
    entered.arrive();
    let work = async {
        let wake = alarm.enter();
        let slot = match world.kind {
            Kind::Agent => Some(world.slot.lock().await),
            Kind::Cell => None,
        };
        sleep(turn.queue).await;
        let now = world.time();
        let host = Model(Arc::clone(&world));
        let handler = |delivery| handle(Arc::clone(&world), turn, delivery);
        let fired = alarm.fire_on(&host, wake, now, handler).await;
        drop(slot);
        fired
    };
    let Some(limit) = turn.dropped_after else {
        let _fired = work.await;
        return;
    };
    if timeout(limit, work).await.is_err() {
        let mut facts = world.facts();
        facts.trouble = Trouble::Fresh;
    }
}

async fn run_timer(world: Arc<World>, alarm: Arc<Alarm>, seed: u64) {
    let slow = seed % 2 == 1;
    let mut dice = Dice(seed);
    let mut wakes = JoinSet::new();
    loop {
        while wakes.try_join_next().is_some() {}
        let timer = world.facts().timer;
        let now = world.time();
        let ring = async {
            match timer {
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
            () = ring => {}
        }
        {
            let mut facts = world.facts();
            facts.timer = None;
            facts.asking = true;
        }
        let asked = world.database().await;
        let now = world.time();
        let mut facts = world.facts();
        facts.asking = false;
        if asked.is_err() || facts.trigger.is_none_or(|at| at > now) {
            continue;
        }
        facts.trigger = None;
        let gentle = facts.stage == Stage::Back;
        drop(facts);
        let mut turn = if gentle {
            Turn::GENTLE
        } else if world.crossing {
            Turn::crossed(&mut dice)
        } else {
            Turn::draw(&mut dice)
        };
        if slow && dice.chance(2) {
            turn.on_its_way = dice.wait(400);
        }
        if world.shaky && !gentle {
            turn.refused_for = dice.wait(3_000);
        }
        let entered = Entered::new(&world);
        wakes.spawn(run_wake(
            Arc::clone(&world),
            Arc::clone(&alarm),
            turn,
            entered,
        ));
    }
}

#[derive(Clone, Copy)]
enum Ask {
    Order(i64),
    Cancel,
    Look,
}

#[derive(Clone, Copy)]
struct Call {
    ask: Ask,
    panics: bool,
    dropped: Option<Duration>,
    arms_after: Duration,
}

impl Call {
    const fn plain(ask: Ask) -> Self {
        Self {
            ask,
            panics: false,
            dropped: None,
            arms_after: Duration::ZERO,
        }
    }
}

async fn save(world: &Arc<World>, ask: Ask) -> Result<Option<i64>> {
    let open = world.transaction(Duration::from_millis(5)).await?;
    match ask {
        Ask::Order(at) => world.facts().orders.push(at),
        Ask::Cancel => world.facts().orders.clear(),
        Ask::Look => {}
    }
    if world.kind == Kind::Agent {
        world.save_row();
    }
    drop(open);
    Ok(world.next_order())
}

async fn save_apart(world: &Arc<World>, call: Call) -> Result<Option<i64>> {
    let mut slot = Arc::clone(&world.slot).lock_owned().await;
    let worker = Arc::clone(world);
    tokio::spawn(async move {
        *slot = Some(Opened);
        let saved = save(&worker, call.ask).await;
        if call.panics {
            *slot = None;
            let mut facts = worker.facts();
            facts.trouble = Trouble::Fresh;
            return Err(Panicked.into());
        }
        saved
    })
    .await?
}

fn check_request(world: &World, at: i64) {
    let now = world.time();
    let facts = world.facts();
    let idle = facts.entered == 0 && !facts.asking && facts.timer.is_none();
    let overdue = facts.row.is_some_and(|row| row.at <= now && row.at <= at);
    drop(facts);
    if idle && overdue {
        world.problem("a request leaves an overdue row unarmed");
    }
}

async fn arm_after(world: &Arc<World>, alarm: &Alarm, next: Option<i64>) -> Result<()> {
    let host = Model(Arc::clone(world));
    match (world.kind, next) {
        (Kind::Agent, Some(_)) => alarm.resync_on(&host, Some(world.time())).await,
        (Kind::Agent, None) => alarm.delete_on(&host).await,
        (Kind::Cell, Some(at)) => {
            world.database().await?;
            alarm.set_earliest_on(&host, at).await?;
            check_request(world, at);
            Ok(())
        }
        (Kind::Cell, None) => Ok(()),
    }
}

struct Requesting(Arc<World>);

impl Requesting {
    fn new(world: &Arc<World>) -> Self {
        let mut facts = world.facts();
        facts.requesting = facts.requesting.saturating_add(1);
        Self(Arc::clone(world))
    }

    fn arrive(&self) {
        self.0.facts().requests.extend(try_id());
    }
}

impl Drop for Requesting {
    fn drop(&mut self) {
        let mut facts = self.0.facts();
        facts.requesting = facts.requesting.saturating_sub(1);
    }
}

async fn request(alarm: Arc<Alarm>, call: Call, requesting: Requesting) {
    requesting.arrive();
    let world = Arc::clone(&requesting.0);
    let work = async {
        let held = match world.kind {
            Kind::Agent => Some(world.slot.lock().await),
            Kind::Cell => None,
        };
        let saved = async {
            match world.kind {
                Kind::Agent => save(&world, call.ask).await,
                Kind::Cell => save_apart(&world, call).await,
            }
        };
        let (world, alarm) = (&world, &alarm);
        let arm = |next: Option<i64>| async move {
            if !call.arms_after.is_zero() {
                sleep(call.arms_after).await;
            }
            match arm_after(world, alarm, next).await {
                Ok(()) if next.is_none() && world.kind == Kind::Cell => ((), Arming::NotAsked),
                Ok(()) => ((), Arming::Settled),
                Err(_) => ((), Arming::Failed),
            }
        };
        let unsaved = |error: &anyhow::Error| !error.is::<Panicked>();
        let _answer = alarm.saving(saved, unsaved, arm).await;
        drop(held);
    };
    let Some(limit) = call.dropped else {
        work.await;
        return;
    };
    if timeout(limit, work).await.is_err() {
        let mut facts = world.facts();
        facts.trouble = Trouble::Fresh;
    }
}

async fn trouble(world: Arc<World>, seed: u64) {
    let mut dice = Dice(seed);
    loop {
        sleep(dice.wait(90_000)).await;
        if dice.chance(2) {
            world.facts().broken = true;
            sleep(dice.wait(70_000)).await;
            world.facts().broken = false;
        } else {
            let _open = Arc::clone(&world.gate).write_owned().await;
            sleep(dice.wait(120_000)).await;
        }
    }
}

async fn follow(world: Arc<World>, alarm: Arc<Alarm>) {
    let mut clear_since = world.time();
    let mut unlisted = 0_u32;
    let mut waits_for = (None, clear_since);
    loop {
        sleep(Duration::from_secs(1)).await;
        let now = world.time();
        let paused = alarm.known.paused_until();
        let busy = world.gate.try_read().is_err() || world.slot.try_lock().is_err();
        let facts = world.facts();
        if facts.broken
            || facts.entered > 0
            || matches!(facts.stage, Stage::FallingAsleep | Stage::Asleep)
            || busy
        {
            clear_since = now;
            unlisted = 0;
            continue;
        }
        clear_since = clear_since.max(facts.tried_at);
        let order = facts.orders.iter().copied().min();
        let settled = facts.requesting == 0 && !facts.asking && !alarm.known.lost();
        let unwritten = order.is_some_and(|order| {
            facts
                .row
                .is_none_or(|row| row.retries == 0 && row.at > order.max(now))
        });
        unlisted = if world.kind == Kind::Cell && settled && unwritten {
            unlisted.saturating_add(1)
        } else {
            0
        };
        let due = facts.row.map(|row| row.at).or(order);
        drop(facts);
        if waits_for.0 != due {
            waits_for = (due, now);
        }
        if unlisted == 3 {
            world.problem("a saved order counts as settled although no row leads to it");
        }
        let resume = paused.min(clear_since.saturating_add(LONGEST_WAIT_MS));
        let slack = 2_500;
        let row_late = due.is_some_and(|due| {
            let latest = due
                .saturating_add(LATE_MS)
                .max(clear_since)
                .max(resume)
                .max(waits_for.1);
            now > latest.saturating_add(slack)
        });
        let order_late = order.is_some_and(|order| {
            let latest = order.max(clear_since);
            now > latest.saturating_add(LONGEST_WAIT_MS.saturating_mul(2).saturating_add(10_000))
        });
        if row_late || order_late {
            world.problem("a stored wake isn't brought back although nothing is in its way");
            clear_since = now;
        }
    }
}

#[derive(Debug, Default)]
struct Tally {
    told: usize,
    silent: usize,
    behind_transaction: usize,
    lock_held: usize,
    watch_busy: usize,
    while_waking: usize,
    unknown_only: usize,
    paused: usize,
    came_back: usize,
    asked_unopened: usize,
    armed_before_arrival: usize,
    nothing_to_do: usize,
    crossed: usize,
}

async fn start(world: &Arc<World>, alarm: &Arc<Alarm>) -> Result<()> {
    let wanted = {
        let world = Arc::clone(world);
        move || {
            let world = Arc::clone(&world);
            async move {
                if world.kind == Kind::Agent {
                    return Ok(None);
                }
                let slot = world.slot.lock().await;
                world.database().await?;
                if slot.is_none() {
                    let mut facts = world.facts();
                    facts.asked_unopened = facts.asked_unopened.saturating_add(1);
                }
                Ok(next_known(slot.as_ref(), world.time(), |_opened| {
                    world.next_order()
                }))
            }
        }
    };
    alarm.start_on(Model(Arc::clone(world)), wanted).await?;
    let watcher = alarm
        .watch
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(JoinHandle::id);
    let mut facts = world.facts();
    facts.watcher = watcher;
    facts.watch_armed_at = None;
    Ok(())
}

async fn live(world: &Arc<World>, alarm: &Arc<Alarm>, dice: &mut Dice, tasks: &mut JoinSet<()>) {
    let steps = dice.roll(14).saturating_add(2);
    for _ in 0..steps {
        sleep(dice.wait(30_000)).await;
        let offset = dice.millis(90_000).saturating_sub(15_000);
        let ask = match dice.roll(8) {
            0 if world.kind == Kind::Agent => Ask::Cancel,
            1..=2 => Ask::Look,
            _ => Ask::Order(world.time().saturating_add(offset)),
        };
        let dropped = match dice.roll(6) {
            0 => Some(dice.wait(16)),
            1 => Some(dice.wait(20_000)),
            _ => None,
        };
        let call = Call {
            ask,
            panics: world.kind == Kind::Cell && dice.chance(6),
            dropped,
            arms_after: Duration::ZERO,
        };
        tasks.spawn(request(Arc::clone(alarm), call, Requesting::new(world)));
    }
}

async fn cross(world: &Arc<World>, alarm: &Arc<Alarm>, dice: &mut Dice, tasks: &mut JoinSet<()>) {
    for _ in 0..4 {
        let due = world.time().saturating_add(3_000);
        let first = Call::plain(Ask::Order(due));
        tasks.spawn(request(Arc::clone(alarm), first, Requesting::new(world)));
        sleep(dice.wait(900).saturating_add(Duration::from_secs(2))).await;
        let second = Call {
            arms_after: dice.wait(3_000),
            ..Call::plain(Ask::Order(due.saturating_add(dice.millis(1_500))))
        };
        tasks.spawn(request(Arc::clone(alarm), second, Requesting::new(world)));
        sleep(dice.wait(40_000)).await;
    }
}

async fn fall_asleep(world: &Arc<World>, alarm: &Arc<Alarm>, tally: &mut Tally) {
    let begun = world.time();
    let locked = alarm.lock.try_lock().is_err();
    let gated = world.gate.try_read().is_err();
    let (row, waking, calm) = {
        let mut facts = world.facts();
        facts.told.clear();
        facts.stage = Stage::FallingAsleep;
        let still = facts.entered == 0 && facts.requesting == 0 && !facts.asking;
        let calm = still && facts.trouble == Trouble::None && !locked && !gated;
        (facts.row, facts.entered > 0, calm)
    };
    let slot_free = world.slot.try_lock().is_ok();
    let paused = alarm.known.paused_until();
    let host = Model(Arc::clone(world));
    let handed = timeout(Duration::from_secs(60), alarm.before_sleep_on(&host)).await;
    let ended = world.time();
    let took = ended.saturating_sub(begun);
    let mut facts = world.facts();
    facts.stage = Stage::Asleep;
    facts.waited_out = took >= 3_000;
    let (told, engine, stored) = (facts.told.clone(), facts.engine, facts.row);
    drop(facts);
    let overdue = row.is_some_and(|row| row.at <= begun);
    if handed.is_err() || took > 4_000 {
        world.problem("falling asleep takes longer than its limit");
    }
    if told.len() > 1 || told.iter().any(|(when, at)| at <= when) {
        world.problem("falling asleep asks for more than one wake or for a time that has passed");
    }
    if stored == row && overdue && told.len() != 1 {
        world.problem("falling asleep keeps silent about an overdue row");
    }
    if stored == row && overdue && told.iter().any(|(_, at)| *at < paused) {
        world.problem("falling asleep ignores the pause");
    }
    let latest = stored.map(|row| {
        row.at
            .max(ended.saturating_add(LONGEST_WAIT_MS).saturating_add(4_000))
    });
    if latest.is_some_and(|latest| engine.is_none_or(|at| at <= begun || at > latest)) {
        world.problem("the engine isn't told when to start the actor again");
    }
    let needless = calm && slot_free && stored == row && !overdue;
    tally.nothing_to_do = tally.nothing_to_do.saturating_add(usize::from(needless));
    if needless && !told.is_empty() {
        world.problem("falling asleep asks for a wake that nobody needs");
    }
    let asked = usize::from(!told.is_empty());
    tally.told = tally.told.saturating_add(asked);
    tally.silent = tally.silent.saturating_add(usize::from(told.is_empty()));
    for (count, met) in [
        (&mut tally.behind_transaction, gated),
        (&mut tally.lock_held, gated && locked),
        (&mut tally.watch_busy, took >= 3_000),
        (&mut tally.while_waking, waking),
        (&mut tally.unknown_only, !overdue),
        (&mut tally.paused, paused > begun.saturating_add(2_000)),
    ] {
        *count = count.saturating_add(asked.min(usize::from(met)));
    }
}

async fn come_back(world: &Arc<World>, seed: u64, tally: &mut Tally) -> Result<()> {
    let engine = {
        let mut facts = world.facts();
        facts.stage = Stage::Back;
        facts.waited_out = false;
        facts.timer = None;
        facts.asking = false;
        facts.watcher = None;
        facts.requests.clear();
        facts.broken = false;
        facts.engine
    };
    let wait = engine.map_or(0, |at| at.saturating_sub(world.time()));
    sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(0))).await;
    let stored = world.facts().row.is_some();
    *world.slot.lock().await = None;
    let alarm = Arc::<Alarm>::default();
    start(world, &alarm).await?;
    let mut tasks = JoinSet::new();
    tasks.spawn(run_timer(Arc::clone(world), Arc::clone(&alarm), seed));
    tasks.spawn(follow(Arc::clone(world), Arc::clone(&alarm)));
    if world.kind == Kind::Cell {
        let look = Call::plain(Ask::Look);
        tasks.spawn(request(Arc::clone(&alarm), look, Requesting::new(world)));
    }
    sleep(Duration::from_secs(300)).await;
    let now = world.time();
    let left = world
        .next_order()
        .is_some_and(|at| at < now.saturating_sub(130_000));
    if left {
        world.problem("an order is never carried out");
    } else if stored {
        tally.came_back = tally.came_back.saturating_add(1);
    }
    tasks.shutdown().await;
    Ok(())
}

async fn one_life(seed: u64, tally: &mut Tally) -> Result<Vec<(i64, &'static str)>> {
    let mut dice = Dice(seed);
    let crossing = seed > SHAKY_LIVES;
    let kind = if dice.chance(2) && !crossing {
        Kind::Agent
    } else {
        Kind::Cell
    };
    let world = Arc::new(World::new(kind, seed > RESTED_LIVES && !crossing, crossing));
    let alarm = Arc::<Alarm>::default();
    start(&world, &alarm).await?;
    let mut tasks = JoinSet::new();
    tasks.spawn(run_timer(
        Arc::clone(&world),
        Arc::clone(&alarm),
        seed.wrapping_mul(3),
    ));
    tasks.spawn(follow(Arc::clone(&world), Arc::clone(&alarm)));
    if dice.chance(2) {
        tasks.spawn(trouble(Arc::clone(&world), seed.wrapping_mul(5)));
    }
    if crossing {
        cross(&world, &alarm, &mut dice, &mut tasks).await;
    } else {
        live(&world, &alarm, &mut dice, &mut tasks).await;
    }
    if seed > BUSY_LIVES {
        sleep(dice.wait(40_000)).await;
    }
    let open = if dice.chance(2) {
        let ask = Ask::Order(world.time().saturating_add(dice.millis(20_000)));
        tasks.spawn(request(
            Arc::clone(&alarm),
            Call::plain(ask),
            Requesting::new(&world),
        ));
        sleep(dice.wait(16)).await;
        let open = Arc::clone(&world.gate).write_owned().await;
        sleep(dice.wait(14_000)).await;
        Some(open)
    } else {
        None
    };
    fall_asleep(&world, &alarm, tally).await;
    sleep(Duration::from_millis(500)).await;
    tasks.shutdown().await;
    drop(open);
    sleep(Duration::from_secs(1)).await;
    drop(alarm);
    come_back(&world, seed.wrapping_mul(7), tally).await?;
    let mut facts = world.facts();
    tally.asked_unopened = tally.asked_unopened.saturating_add(facts.asked_unopened);
    tally.armed_before_arrival = tally
        .armed_before_arrival
        .saturating_add(facts.armed_before_arrival);
    tally.crossed = tally.crossed.saturating_add(facts.crossed);
    Ok(std::mem::take(&mut facts.problems))
}

#[tokio::test(start_paused = true)]
async fn a_stored_wake_comes_back_while_awake_and_after_sleep() -> Result<()> {
    let mut tally = Tally::default();
    let mut found = BTreeMap::<&str, (usize, u64, i64)>::new();
    let mut failed = Vec::new();
    for seed in 1..=SEEDS {
        let problems = one_life(seed, &mut tally).await?;
        if !problems.is_empty() {
            failed.push(seed);
        }
        for (at, what) in problems {
            let (times, ..) = found.entry(what).or_insert((0, seed, at));
            *times = times.saturating_add(1);
        }
    }
    let list = found
        .iter()
        .map(|(what, (times, seed, at))| {
            format!("\n{times} times, first in seed {seed} at {at} ms: {what}")
        })
        .collect::<Vec<_>>()
        .concat();
    ensure!(
        failed.is_empty(),
        "{} of {SEEDS} lives have problems, seeds {:?}:{list}\n{tally:?}",
        failed.len(),
        failed.iter().take(20).collect::<Vec<_>>()
    );
    let Tally {
        told,
        silent,
        behind_transaction,
        lock_held,
        watch_busy,
        while_waking,
        unknown_only,
        paused,
        came_back,
        asked_unopened,
        armed_before_arrival,
        nothing_to_do,
        crossed,
    } = tally;
    for (what, count) in [
        ("told", told),
        ("silent", silent),
        ("behind a transaction", behind_transaction),
        ("lock held", lock_held),
        ("watch busy", watch_busy),
        ("while waking", while_waking),
        ("unknown only", unknown_only),
        ("paused", paused),
        ("came back", came_back),
        ("asked while not open", asked_unopened),
        ("armed before the wake arrived", armed_before_arrival),
        ("asleep with nothing to do", nothing_to_do),
        ("a request during a failed wake", crossed),
    ] {
        ensure!(count > 0, "no life met this: {what}");
    }
    Ok(())
}
