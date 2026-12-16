module hosted_timers {
  type Mut = {
    noGuard: bool,
    laterAlarmReplaces: bool,
    noRecoveryWake: bool,
    dropRecoveryWhileWriting: bool,
    noOpenArm: bool,
    splitExpiry: bool,
    noFirstWins: bool,
    activeRuleTimer: bool,
    scheduledRuleTimer: bool,
    failureStopsPass: bool,
    advisoryRetry: bool,
    deferOverflow: bool,
  }
  pure val NOMUT: Mut = {
    noGuard: false, laterAlarmReplaces: false, noRecoveryWake: false,
    dropRecoveryWhileWriting: false, noOpenArm: false, splitExpiry: false,
    noFirstWins: false, activeRuleTimer: false, scheduledRuleTimer: false,
    failureStopsPass: false, advisoryRetry: false, deferOverflow: false,
  }

  pure val ITEMS = Set(1, 2, 3)
  pure val REQS = Set(1)
  pure val KINDS = Set("reservation", "timer", "decision")
  pure val RULES = Set(1, 2)
  pure val BUDGET = 2
  pure val RECOVERY = 1
  pure val FAIR = 1
  pure val FAULTS = 1
  pure val MAX_TIME = 7
  pure val LEGACY_DEADLINES = Set(0, 1, 2, 3)
  pure val NONE = -1
  pure val LATENESS = 3

  pure def backoff(a: int): int = if (a <= 1) 1 else if (a == 2) 2 else if (a == 3) 4 else 8
  pure def kindRank(k: str): int = if (k == "reservation") 0 else if (k == "timer") 1 else 2
  pure def minWake(a: int, b: int): int =
    if (a == NONE) b else if (b == NONE) a else if (a < b) a else b
  pure def max(a: int, b: int): int = if (a > b) a else b

  var now: int
  var opened: bool
  var live: int -> bool
  var dl: int -> int
  var kind: int -> str
  var healthy: int -> bool
  var attempts: int -> int
  var retryAt: int -> int
  var pinned: int -> int
  var ruleAtWrite: int -> int
  var firedRule: int -> int
  var activeAtFire: int -> int
  var dec: int -> str
  var decRec: int -> str
  var firstRec: int -> str
  var decRes: int -> str
  var resumed: int -> bool
  var wake: int
  var activeRule: int
  var seenRules: Set[int]
  var phase: str
  var req: int -> str
  var faults: int
  var skipped: int -> int
  var everSkipped: int -> bool
  var doneAt: int -> int
  var firstFail: int -> int
  var lostIsolate: bool

  def eligible(i: int): int = max(dl.get(i), retryAt.get(i))
  def writing: bool = REQS.exists(r => req.get(r) != "none")
  def dueOf(i: int): int = if (live.get(i)) eligible(i) else NONE
  def nextDue: int = minWake(minWake(dueOf(1), dueOf(2)), dueOf(3))
  def earliest(at: int): int = if (at == NONE) wake else minWake(wake, max(at, now))
  def exactly(at: int): int = if (at == NONE) wake else max(at, now)

  def cand: Set[int] = ITEMS.filter(i => live.get(i) and eligible(i) <= now)
  def before(j: int, i: int): bool =
    dl.get(j) < dl.get(i)
      or (dl.get(j) == dl.get(i) and (kindRank(kind.get(j)) < kindRank(kind.get(i))
        or (kindRank(kind.get(j)) == kindRank(kind.get(i)) and j < i)))
  pure def b2i(b: bool): int = if (b) 1 else 0
  def inCand(i: int): bool = live.get(i) and eligible(i) <= now
  def rank(i: int): int =
    b2i(inCand(1) and before(1, i)) + b2i(inCand(2) and before(2, i)) + b2i(inCand(3) and before(3, i))
  def chosen: Set[int] = cand.filter(i => rank(i) < BUDGET)
  def ok(i: int, cf: int): bool = healthy.get(i) and cf != i
  def tried(cut: int, lost: bool, cf: int, m: Mut): Set[int] =
    val upto = chosen.filter(i => not(lost) or rank(i) < cut)
    if (m.failureStopsPass)
      upto.filter(i => upto.forall(j => rank(j) < rank(i) implies ok(j, cf)))
    else upto

  action runDue(cut: int, lost: bool, cf: int, m: Mut): bool = {
    val t = tried(cut, lost, cf, m)
    val handled = t.filter(i => ok(i, cf))
    val failed = t.filter(i => not(ok(i, cf)))
    val recorded = t.filter(i => kind.get(i) == "decision" and healthy.get(i))
    val persist = not(m.advisoryRetry or m.failureStopsPass)
    all {
      live' = ITEMS.mapBy(i =>
        if (handled.contains(i)) false
        else if (m.splitExpiry and recorded.contains(i)) false
        else live.get(i)),
      attempts' = ITEMS.mapBy(i =>
        if (handled.contains(i)) 0
        else if (failed.contains(i) and persist) attempts.get(i) + 1
        else attempts.get(i)),
      retryAt' = ITEMS.mapBy(i =>
        if (handled.contains(i)) 0
        else if (failed.contains(i) and persist) now + backoff(attempts.get(i) + 1)
        else retryAt.get(i)),
      firedRule' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "timer")
          (if (m.activeRuleTimer) activeRule
           else if (m.scheduledRuleTimer) ruleAtWrite.get(i)
           else pinned.get(i))
        else firedRule.get(i)),
      activeAtFire' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "timer") activeRule else activeAtFire.get(i)),
      dec' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision") "resolved"
        else if (recorded.contains(i)) "recorded"
        else dec.get(i)),
      decRec' = ITEMS.mapBy(i =>
        if (recorded.contains(i) and dec.get(i) == "open") "expired" else decRec.get(i)),
      firstRec' = ITEMS.mapBy(i =>
        if (recorded.contains(i) and firstRec.get(i) == "") "expired" else firstRec.get(i)),
      decRes' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision")
          (if (dec.get(i) == "open") "expired" else decRec.get(i))
        else decRes.get(i)),
      resumed' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision" and dec.get(i) == "recorded") true
        else resumed.get(i)),
      doneAt' = doneAt, firstFail' = firstFail, skipped' = skipped, everSkipped' = everSkipped,
    }
  }
  pure def finalWake(n: int, nx: int, w: bool, m: Mut): int =
    if (w and not(m.dropRecoveryWhileWriting))
      (if (nx != NONE and max(nx, n) < n + RECOVERY) max(nx, n) else n + RECOVERY)
    else if (nx != NONE) max(nx, n) else NONE

  action initWith(d0: int -> int, kd: int -> str, hl: int -> bool, op: bool,
                  pn: int -> int, rw: int -> int, ar: int, m: Mut): bool = all {
    now' = 0,
    opened' = op,
    live' = ITEMS.mapBy(i => d0.get(i) != NONE),
    dl' = d0,
    kind' = kd,
    healthy' = hl,
    attempts' = ITEMS.mapBy(_ => 0),
    retryAt' = ITEMS.mapBy(_ => 0),
    pinned' = pn,
    ruleAtWrite' = rw,
    firedRule' = ITEMS.mapBy(_ => 0),
    activeAtFire' = ITEMS.mapBy(_ => 0),
    dec' = ITEMS.mapBy(i => if (d0.get(i) != NONE and kd.get(i) == "decision") "open" else "none"),
    decRec' = ITEMS.mapBy(_ => ""),
    firstRec' = ITEMS.mapBy(_ => ""),
    decRes' = ITEMS.mapBy(_ => ""),
    resumed' = ITEMS.mapBy(_ => false),
    wake' = if (op and not(m.noOpenArm))
        minWake(minWake(d0.get(1), d0.get(2)), d0.get(3))
      else NONE,
    activeRule' = ar,
    seenRules' = if (pn == ITEMS.mapBy(_ => 1) and rw == pn and ar == 1) Set(1) else RULES,
    phase' = "idle",
    req' = REQS.mapBy(_ => "none"),
    faults' = 0,
    skipped' = ITEMS.mapBy(_ => 0),
    everSkipped' = ITEMS.mapBy(_ => false),
    doneAt' = ITEMS.mapBy(_ => NONE),
    firstFail' = ITEMS.mapBy(_ => NONE),
    lostIsolate' = false,
  }
  action initAs(op: bool, m: Mut): bool = {
    nondet d0 = ITEMS.setOfMaps(LEGACY_DEADLINES.union(Set(NONE))).oneOf()
    nondet kd = ITEMS.setOfMaps(KINDS).oneOf()
    nondet hl = ITEMS.setOfMaps(Set(true, false)).oneOf()
    nondet pn = ITEMS.setOfMaps(RULES).oneOf()
    nondet rw = ITEMS.setOfMaps(RULES).oneOf()
    nondet ar = RULES.oneOf()
    initWith(d0, kd, hl, op, pn, rw, ar, m)
  }
  action init = initAs(false, NOMUT)
  action initOpened = initAs(true, NOMUT)
  action initConform = {
    nondet d0 = ITEMS.setOfMaps(LEGACY_DEADLINES.union(Set(NONE))).oneOf()
    nondet hl = ITEMS.setOfMaps(Set(true, false)).oneOf()
    initWith(d0, ITEMS.mapBy(i => if (hl.get(i)) "timer" else (if (i == 2) "reservation" else "timer")),
      hl, true, ITEMS.mapBy(_ => 1), ITEMS.mapBy(_ => 1), 1, NOMUT)
  }

  action open(m: Mut): bool = all {
    phase == "idle",
    opened' = true,
    wake' = if (m.noOpenArm) wake else if (m.laterAlarmReplaces) exactly(nextDue) else earliest(nextDue),
    now' = now, live' = live, dl' = dl, kind' = kind, healthy' = healthy, attempts' = attempts,
    retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite, firedRule' = firedRule,
    activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec, firstRec' = firstRec,
    decRes' = decRes, resumed' = resumed, activeRule' = activeRule, seenRules' = seenRules,
    phase' = phase, req' = req, faults' = faults, skipped' = skipped, everSkipped' = everSkipped,
    doneAt' = doneAt, firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action guard(r: int, m: Mut): bool = all {
    opened,
    req.get(r) == "none",
    req' = req.set(r, "guarded"),
    wake' = if (m.noGuard) wake else earliest(now + RECOVERY),
    now' = now, opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, activeRule' = activeRule,
    seenRules' = seenRules, phase' = phase, faults' = faults, skipped' = skipped,
    everSkipped' = everSkipped, doneAt' = doneAt, firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action commit(r: int, i: int, off: int, k: str, h: bool, pin: int): bool = all {
    val d = now + off
    all {
    req.get(r) == "guarded",
    not(live.get(i)),
    d <= MAX_TIME,
    seenRules.contains(pin),
    req' = req.set(r, "committed"),
    live' = live.set(i, true),
    dl' = dl.set(i, d),
    kind' = kind.set(i, k),
    healthy' = healthy.set(i, h),
    attempts' = attempts.set(i, 0),
    retryAt' = retryAt.set(i, 0),
    pinned' = pinned.set(i, pin),
    ruleAtWrite' = ruleAtWrite.set(i, activeRule),
    firedRule' = firedRule.set(i, 0),
    activeAtFire' = activeAtFire.set(i, 0),
    dec' = dec.set(i, if (k == "decision") "open" else "none"),
    decRec' = decRec.set(i, ""),
    firstRec' = firstRec.set(i, ""),
    decRes' = decRes.set(i, ""),
    resumed' = resumed.set(i, false),
    skipped' = skipped.set(i, 0),
    everSkipped' = everSkipped.set(i, false),
    doneAt' = doneAt.set(i, NONE),
    firstFail' = firstFail.set(i, NONE),
    lostIsolate' = lostIsolate,
    now' = now, opened' = opened, wake' = wake, activeRule' = activeRule, seenRules' = seenRules,
    phase' = phase, faults' = faults,
    }
  }

  action rearm(r: int, okSet: bool, m: Mut): bool = all {
    req.get(r) != "none",
    req' = req.set(r, "none"),
    wake' = if (not(okSet)) wake else if (m.laterAlarmReplaces) exactly(nextDue) else earliest(nextDue),
    now' = now, opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, activeRule' = activeRule,
    seenRules' = seenRules, phase' = phase, faults' = faults, skipped' = skipped,
    everSkipped' = everSkipped, doneAt' = doneAt, firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action decide(i: int, m: Mut): bool = all {
    live.get(i),
    kind.get(i) == "decision",
    dec.get(i) == "open" or (m.noFirstWins and dec.get(i) == "recorded"),
    live' = live.set(i, false),
    dec' = dec.set(i, "resolved"),
    decRec' = decRec.set(i, "decided"),
    firstRec' = firstRec.set(i, if (firstRec.get(i) == "") "decided" else firstRec.get(i)),
    decRes' = decRes.set(i, "decided"),
    now' = now, opened' = opened, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, resumed' = resumed, wake' = wake,
    activeRule' = activeRule, seenRules' = seenRules, phase' = phase, req' = req,
    faults' = faults, skipped' = skipped, everSkipped' = everSkipped, doneAt' = doneAt,
    firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action tick(t: int): bool = all {
    phase == "idle",
    t > now, t <= MAX_TIME,
    wake == NONE or t <= wake + FAIR,
    now' = t,
    opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, wake' = wake,
    activeRule' = activeRule, seenRules' = seenRules, phase' = phase, req' = req,
    faults' = faults, skipped' = skipped, everSkipped' = everSkipped, doneAt' = doneAt,
    firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action fire(cut: int, lost: bool, cf: int, m: Mut): bool = all {
    phase == "idle",
    wake != NONE,
    now >= wake,
    faults + b2i(lost) + b2i(cf != NONE) <= FAULTS,
    cf == NONE or (live.get(cf) and kind.get(cf) == "decision" and healthy.get(cf)),
    runDue(cut, lost, cf, m),
    wake' = if (m.noRecoveryWake) NONE else now + RECOVERY,
    phase' = if (lost) "idle" else "ran",
    req' = if (lost) REQS.mapBy(_ => "none") else req,
    faults' = faults + b2i(lost) + b2i(cf != NONE),
    lostIsolate' = (lostIsolate or lost),
    now' = now, opened' = true, dl' = dl, kind' = kind, healthy' = healthy, pinned' = pinned,
    ruleAtWrite' = ruleAtWrite, activeRule' = activeRule, seenRules' = seenRules,
  }

  action finish(m: Mut): bool = all {
    phase == "ran",
    phase' = "idle",
    wake' = finalWake(now, nextDue, writing, m),
    now' = now, opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, activeRule' = activeRule,
    seenRules' = seenRules, req' = req, faults' = faults, skipped' = skipped,
    everSkipped' = everSkipped, doneAt' = doneAt, firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action lose: bool = all {
    phase == "ran" or writing,
    faults < FAULTS,
    phase' = "idle",
    req' = REQS.mapBy(_ => "none"),
    faults' = faults + 1,
    lostIsolate' = true,
    now' = now, opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, wake' = wake,
    activeRule' = activeRule, seenRules' = seenRules, skipped' = skipped,
    everSkipped' = everSkipped, doneAt' = doneAt, firstFail' = firstFail,
  }

  action changeRule(r: int): bool = all {
    r != activeRule,
    activeRule' = r,
    seenRules' = seenRules.union(Set(r)),
    now' = now, opened' = opened, live' = live, dl' = dl, kind' = kind, healthy' = healthy,
    attempts' = attempts, retryAt' = retryAt, pinned' = pinned, ruleAtWrite' = ruleAtWrite,
    firedRule' = firedRule, activeAtFire' = activeAtFire, dec' = dec, decRec' = decRec,
    firstRec' = firstRec, decRes' = decRes, resumed' = resumed, wake' = wake, phase' = phase,
    req' = req, faults' = faults, skipped' = skipped, everSkipped' = everSkipped,
    doneAt' = doneAt, firstFail' = firstFail,
    lostIsolate' = lostIsolate,
  }

  action stepWith(m: Mut): bool = {
    nondet r = REQS.oneOf()
    nondet i = ITEMS.oneOf()
    nondet d = 1.to(MAX_TIME).oneOf()
    nondet off = 1.to(3).oneOf()
    nondet k = KINDS.oneOf()
    nondet h = Set(true, false).oneOf()
    nondet b = Set(true, false).oneOf()
    nondet rule = RULES.oneOf()
    nondet cut = 0.to(BUDGET).oneOf()
    nondet cf = ITEMS.union(Set(NONE)).oneOf()
    any {
      open(m),
      guard(r, m),
      commit(r, i, off, k, h, rule),
      rearm(r, b, m),
      decide(i, m),
      tick(d),
      fire(cut, b, cf, m),
      finish(m),
      lose,
      changeRule(rule),
    }
  }

  action round(t: int, cut: int, lost: bool, cf: int, m: Mut): bool = all {
    phase == "idle",
    wake != NONE,
    t >= now, t >= wake, t <= wake + FAIR, t <= MAX_TIME,
    now' = t,
    faults + b2i(lost) + b2i(cf != NONE) <= FAULTS,
    cf == NONE or (live.get(cf) and kind.get(cf) == "decision" and healthy.get(cf)),
    roundAt(t, cut, lost, cf, m),
  }
  action roundAt(t: int, cut: int, lost: bool, cf: int, m: Mut): bool = {
    val ct = ITEMS.filter(i => live.get(i) and eligible(i) <= t)
    def inCt(j: int): bool = live.get(j) and eligible(j) <= t
    val rk = ITEMS.mapBy(i =>
      b2i(inCt(1) and before(1, i)) + b2i(inCt(2) and before(2, i)) + b2i(inCt(3) and before(3, i)))
    val ctCount = b2i(inCt(1)) + b2i(inCt(2)) + b2i(inCt(3))
    val ch = ct.filter(i => rk.get(i) < BUDGET)
    val upto = ch.filter(i => not(lost) or rk.get(i) < cut)
    val tr = if (m.failureStopsPass)
        upto.filter(i => upto.forall(j => rk.get(j) < rk.get(i) implies ok(j, cf)))
      else upto
    val handled = tr.filter(i => ok(i, cf))
    val failed = tr.filter(i => not(ok(i, cf)))
    val recorded = tr.filter(i => kind.get(i) == "decision" and healthy.get(i))
    val persist = not(m.advisoryRetry or m.failureStopsPass)
    val live2 = ITEMS.mapBy(i =>
      if (handled.contains(i)) false
      else if (m.splitExpiry and recorded.contains(i)) false
      else live.get(i))
    val ra2 = ITEMS.mapBy(i =>
      if (handled.contains(i)) 0
      else if (failed.contains(i) and persist) t + backoff(attempts.get(i) + 1)
      else retryAt.get(i))
    val stopped = m.failureStopsPass and ch.exists(i => not(tr.contains(i)))
    def due2(i: int): int = if (live2.get(i)) max(dl.get(i), ra2.get(i)) else NONE
    val nx = if (ctCount > BUDGET or stopped) (if (m.deferOverflow) t + RECOVERY else t)
      else minWake(minWake(due2(1), due2(2)), due2(3))
    all {
      live' = live2,
      retryAt' = ra2,
      attempts' = ITEMS.mapBy(i =>
        if (handled.contains(i)) 0
        else if (failed.contains(i) and persist) attempts.get(i) + 1
        else attempts.get(i)),
      dec' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision") "resolved"
        else if (recorded.contains(i)) "recorded"
        else dec.get(i)),
      decRec' = ITEMS.mapBy(i =>
        if (recorded.contains(i) and dec.get(i) == "open") "expired" else decRec.get(i)),
      firstRec' = ITEMS.mapBy(i =>
        if (recorded.contains(i) and firstRec.get(i) == "") "expired" else firstRec.get(i)),
      decRes' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision")
          (if (dec.get(i) == "open") "expired" else decRec.get(i))
        else decRes.get(i)),
      resumed' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "decision" and dec.get(i) == "recorded") true
        else resumed.get(i)),
      firedRule' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "timer") pinned.get(i) else firedRule.get(i)),
      activeAtFire' = ITEMS.mapBy(i =>
        if (handled.contains(i) and kind.get(i) == "timer") activeRule else activeAtFire.get(i)),
      doneAt' = ITEMS.mapBy(i => if (handled.contains(i)) t else doneAt.get(i)),
      firstFail' = ITEMS.mapBy(i =>
        if (failed.contains(i) and firstFail.get(i) == NONE) t else firstFail.get(i)),
      skipped' = ITEMS.mapBy(i =>
        if (failed.contains(i)) 0
        else if (handled.contains(i)) skipped.get(i)
        else if (not(lost) and ct.contains(i)) skipped.get(i) + 1
        else skipped.get(i)),
      everSkipped' = ITEMS.mapBy(i =>
        everSkipped.get(i) or (not(lost) and ct.contains(i) and not(tr.contains(i)))),
      wake' = if (lost) t + RECOVERY else finalWake(t, nx, false, m),
      faults' = faults + b2i(lost) + b2i(cf != NONE),
      lostIsolate' = (lostIsolate or lost),
      opened' = opened, dl' = dl, kind' = kind, healthy' = healthy, pinned' = pinned,
      ruleAtWrite' = ruleAtWrite, activeRule' = activeRule, seenRules' = seenRules,
      phase' = phase, req' = req,
    }
  }
  action idle(t: int): bool = all { wake == NONE or t < wake, tick(t) }

  action progressWith(m: Mut): bool = {
    nondet t = 0.to(MAX_TIME).oneOf()
    nondet cut = 0.to(BUDGET).oneOf()
    nondet lost = Set(true, false).oneOf()
    nondet cf = ITEMS.union(Set(NONE)).oneOf()
    any { idle(t), round(t, cut, lost, cf, m) }
  }

  action stepConform = {
    nondet t = 0.to(MAX_TIME).oneOf()
    any { idle(t), round(t, BUDGET, false, NONE, NOMUT) }
  }

  action step = stepWith(NOMUT)
  action stepProgress = progressWith(NOMUT)
  action stepNoGuard = stepWith({ ...NOMUT, noGuard: true })
  action stepLaterAlarmReplaces = stepWith({ ...NOMUT, laterAlarmReplaces: true })
  action stepNoRecoveryWake = stepWith({ ...NOMUT, noRecoveryWake: true })
  action stepDropRecoveryWhileWriting = stepWith({ ...NOMUT, dropRecoveryWhileWriting: true })
  action stepNoOpenArm = stepWith({ ...NOMUT, noOpenArm: true })
  action stepSplitExpiry = stepWith({ ...NOMUT, splitExpiry: true })
  action stepNoFirstWins = stepWith({ ...NOMUT, noFirstWins: true })
  action stepActiveRuleTimer = stepWith({ ...NOMUT, activeRuleTimer: true })
  action stepScheduledRuleTimer = stepWith({ ...NOMUT, scheduledRuleTimer: true })
  action stepFailureStopsPass = progressWith({ ...NOMUT, failureStopsPass: true })
  action stepAdvisoryRetry = progressWith({ ...NOMUT, advisoryRetry: true })
  action stepDeferOverflow = progressWith({ ...NOMUT, deferOverflow: true })

  def typeOk: bool = and {
    now >= 0, now <= MAX_TIME,
    ITEMS.forall(i => and {
      dl.get(i) == NONE or (dl.get(i) >= 0 and dl.get(i) <= MAX_TIME),
      live.get(i) implies dl.get(i) != NONE,
      KINDS.contains(kind.get(i)),
      attempts.get(i) >= 0, retryAt.get(i) >= 0,
      RULES.contains(pinned.get(i)),
      firedRule.get(i) == 0 or RULES.contains(firedRule.get(i)),
      Set("none", "open", "recorded", "resolved").contains(dec.get(i)),
      skipped.get(i) >= 0,
    }),
    Set("idle", "ran").contains(phase),
    REQS.forall(r => Set("none", "guarded", "committed").contains(req.get(r))),
    RULES.contains(activeRule),
    seenRules.contains(activeRule),
    faults >= 0, faults <= FAULTS,
  }

  def wakeCovers: bool = opened implies ITEMS.forall(i => live.get(i) implies and {
    wake != NONE,
    wake <= max(eligible(i), now) + RECOVERY,
  })

  def expiryRecoverable: bool = ITEMS.forall(i =>
    (kind.get(i) == "decision" and dec.get(i) == "recorded") implies live.get(i))

  def expiryAtomic: bool = ITEMS.forall(i => and {
    decRec.get(i) == firstRec.get(i),
    decRes.get(i) == "" or decRes.get(i) == decRec.get(i),
  })

  def timerRunsPinnedRule: bool = ITEMS.forall(i =>
    firedRule.get(i) != 0 implies firedRule.get(i) == pinned.get(i))

  def dueProgress: bool = ITEMS.forall(i => skipped.get(i) <= 2 + faults)

  def lateBound(i: int): int = dl.get(i) + LATENESS + faults * (RECOVERY + FAIR + 1)
  def healthyNotStarved: bool = ITEMS.forall(i => healthy.get(i) implies and {
    live.get(i) implies now <= lateBound(i),
    doneAt.get(i) != NONE implies doneAt.get(i) <= lateBound(i),
  })

  def safety: bool = and { typeOk, wakeCovers, expiryRecoverable, expiryAtomic, timerRunsPinnedRule }
  def progress: bool = and { typeOk, dueProgress, healthyNotStarved }

  def witnessDecisionResolved: bool = not(ITEMS.exists(i => decRes.get(i) == "expired"))
  def witnessExpiryResumed: bool = not(ITEMS.exists(i => resumed.get(i) and decRes.get(i) == "expired"))
  def witnessPinnedAfterChange: bool = not(ITEMS.exists(i =>
    firedRule.get(i) != 0 and firedRule.get(i) == pinned.get(i) and activeAtFire.get(i) != pinned.get(i)))
  def witnessPinnedBeforeScheduling: bool = not(ITEMS.exists(i =>
    firedRule.get(i) != 0 and firedRule.get(i) == pinned.get(i) and ruleAtWrite.get(i) != pinned.get(i)))
  def witnessRetried: bool = not(ITEMS.exists(i => attempts.get(i) >= 2))
  def witnessLateCovered: bool = not(opened and wake != NONE and ITEMS.exists(i =>
    live.get(i) and wake > eligible(i)))
  def witnessLostWithDueWork: bool =
    not(lostIsolate and phase == "idle" and ITEMS.exists(i => live.get(i) and eligible(i) <= now))
  def witnessHealthyAfterSkip: bool = not(ITEMS.exists(j =>
    healthy.get(j) and everSkipped.get(j) and doneAt.get(j) != NONE and ITEMS.exists(i =>
      not(healthy.get(i)) and firstFail.get(i) != NONE and firstFail.get(i) <= doneAt.get(j)
        and dl.get(i) <= dl.get(j))))
  def witnessHealthyAtLateBound: bool = not(ITEMS.exists(i =>
    healthy.get(i) and doneAt.get(i) != NONE and skipped.get(i) == 3 and doneAt.get(i) == lateBound(i)))
}
