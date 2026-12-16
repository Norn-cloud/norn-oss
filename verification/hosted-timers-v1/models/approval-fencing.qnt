module approval_fencing {
  type Def = str -> int
  type Auth = { grant: bool, gen: int }
  type Mut = {
    unfencedCheck: bool,
    consumeSuperseded: bool,
    narrowDigest: bool,
    decideExecutes: bool,
    parkedAuthority: bool,
    readBeforeReplace: bool,
  }
  pure val NOMUT: Mut = {
    unfencedCheck: false,
    consumeSuperseded: false,
    narrowDigest: false,
    decideExecutes: false,
    parkedAuthority: false,
    readBeforeReplace: false,
  }

  pure val CALLS = Set(1, 2)
  pure val PARTS = Set("action", "writer", "defaults", "laws", "gate")
  pure val NARROW = Set("action", "writer")
  pure val CHANGES = PARTS.union(Set("unrelated"))
  pure val MAX_REVISIONS = 2
  pure val MAX_ISSUER_CHANGES = 2
  pure val MAX_TOKENS = 3
  pure val STATES = Set("none", "parked", "approved", "checking", "executed")

  pure val FIRST_TOKEN: Auth = { grant: true, gen: 0 }

  var active: Def
  var revisions: int
  var issuer: bool
  var issuerChanges: int
  var token: Auth
  var tokenIssues: int
  var slot: Auth
  var readers: Set[int]
  var state: int -> str
  var parked: int -> Def
  var parkedAuth: int -> Auth
  var superseded: int -> Def
  var hasSuperseded: int -> bool
  var matched: int -> bool
  var requestAuth: int -> Auth
  var usedAuth: int -> Auth
  var allowed: int -> bool
  var ran: int -> Def
  var consumed: int -> Def
  var ranAuth: int -> Auth
  var ranRequest: int -> Auth
  var issuerAtRun: int -> bool
  var parkedAt: int -> int
  var ranAt: int -> int
  var reparks: int -> int
  var denials: int -> int

  pure def digest(d: Def, m: Mut): Def = (if (m.narrowDigest) NARROW else PARTS).mapBy(p => d.get(p))

  pure val INITIAL: Def = PARTS.mapBy(_ => 0)

  action init = all {
    active' = INITIAL,
    revisions' = 0,
    issuer' = true,
    issuerChanges' = 0,
    token' = FIRST_TOKEN,
    tokenIssues' = 0,
    slot' = FIRST_TOKEN,
    readers' = Set(),
    state' = CALLS.mapBy(_ => "none"),
    parked' = CALLS.mapBy(_ => INITIAL),
    parkedAuth' = CALLS.mapBy(_ => FIRST_TOKEN),
    superseded' = CALLS.mapBy(_ => INITIAL),
    hasSuperseded' = CALLS.mapBy(_ => false),
    matched' = CALLS.mapBy(_ => false),
    requestAuth' = CALLS.mapBy(_ => FIRST_TOKEN),
    usedAuth' = CALLS.mapBy(_ => FIRST_TOKEN),
    allowed' = CALLS.mapBy(_ => false),
    ran' = CALLS.mapBy(_ => INITIAL),
    consumed' = CALLS.mapBy(_ => INITIAL),
    ranAuth' = CALLS.mapBy(_ => FIRST_TOKEN),
    ranRequest' = CALLS.mapBy(_ => FIRST_TOKEN),
    issuerAtRun' = CALLS.mapBy(_ => true),
    parkedAt' = CALLS.mapBy(_ => 0),
    ranAt' = CALLS.mapBy(_ => 0),
    reparks' = CALLS.mapBy(_ => 0),
    denials' = CALLS.mapBy(_ => 0),
  }

  action park(c: int): bool = all {
    state.get(c) == "none",
    token.grant,
    state' = state.set(c, "parked"),
    parked' = parked.set(c, active),
    parkedAuth' = parkedAuth.set(c, token),
    parkedAt' = parkedAt.set(c, revisions),
    slot' = token,
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    token' = token, tokenIssues' = tokenIssues, readers' = readers, superseded' = superseded,
    hasSuperseded' = hasSuperseded, matched' = matched, requestAuth' = requestAuth,
    usedAuth' = usedAuth, allowed' = allowed, ran' = ran, consumed' = consumed, ranAuth' = ranAuth,
    ranRequest' = ranRequest, issuerAtRun' = issuerAtRun, ranAt' = ranAt, reparks' = reparks,
    denials' = denials,
  }

  action change(p: str): bool = all {
    readers == Set(),
    revisions < MAX_REVISIONS,
    active' = if (p == "unrelated") active else active.set(p, active.get(p) + 1),
    revisions' = revisions + 1,
    issuer' = issuer, issuerChanges' = issuerChanges, token' = token, tokenIssues' = tokenIssues,
    slot' = slot, readers' = readers, state' = state, parked' = parked, parkedAuth' = parkedAuth,
    superseded' = superseded, hasSuperseded' = hasSuperseded, matched' = matched,
    requestAuth' = requestAuth, usedAuth' = usedAuth, allowed' = allowed, ran' = ran,
    consumed' = consumed, ranAuth' = ranAuth, ranRequest' = ranRequest, issuerAtRun' = issuerAtRun,
    parkedAt' = parkedAt, ranAt' = ranAt, reparks' = reparks, denials' = denials,
  }

  action issuerChange: bool = all {
    issuerChanges < MAX_ISSUER_CHANGES,
    issuer' = not(issuer),
    issuerChanges' = issuerChanges + 1,
    active' = active, revisions' = revisions, token' = token, tokenIssues' = tokenIssues,
    slot' = slot, readers' = readers, state' = state, parked' = parked, parkedAuth' = parkedAuth,
    superseded' = superseded, hasSuperseded' = hasSuperseded, matched' = matched,
    requestAuth' = requestAuth, usedAuth' = usedAuth, allowed' = allowed, ran' = ran,
    consumed' = consumed, ranAuth' = ranAuth, ranRequest' = ranRequest, issuerAtRun' = issuerAtRun,
    parkedAt' = parkedAt, ranAt' = ranAt, reparks' = reparks, denials' = denials,
  }

  action issueToken: bool = all {
    tokenIssues < MAX_TOKENS,
    token' = { grant: issuer, gen: tokenIssues + 1 },
    tokenIssues' = tokenIssues + 1,
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    slot' = slot, readers' = readers, state' = state, parked' = parked, parkedAuth' = parkedAuth,
    superseded' = superseded, hasSuperseded' = hasSuperseded, matched' = matched,
    requestAuth' = requestAuth, usedAuth' = usedAuth, allowed' = allowed, ran' = ran,
    consumed' = consumed, ranAuth' = ranAuth, ranRequest' = ranRequest, issuerAtRun' = issuerAtRun,
    parkedAt' = parkedAt, ranAt' = ranAt, reparks' = reparks, denials' = denials,
  }

  action approve(c: int, m: Mut): bool = all {
    state.get(c) == "parked",
    val fresh = digest(active, m) == digest(parked.get(c), m)
    val runs = m.decideExecutes and fresh
    all {
      state' = state.set(c, if (runs) "executed" else "approved"),
      ran' = if (runs) ran.set(c, active) else ran,
      consumed' = if (runs) consumed.set(c, parked.get(c)) else consumed,
      ranAuth' = if (runs) ranAuth.set(c, parkedAuth.get(c)) else ranAuth,
      ranRequest' = if (runs) ranRequest.set(c, token) else ranRequest,
      issuerAtRun' = if (runs) issuerAtRun.set(c, issuer) else issuerAtRun,
      ranAt' = if (runs) ranAt.set(c, revisions) else ranAt,
    },
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    token' = token, tokenIssues' = tokenIssues, slot' = slot, readers' = readers,
    parked' = parked, parkedAuth' = parkedAuth, superseded' = superseded,
    hasSuperseded' = hasSuperseded, matched' = matched, requestAuth' = requestAuth,
    usedAuth' = usedAuth, allowed' = allowed, parkedAt' = parkedAt, reparks' = reparks,
    denials' = denials,
  }

  action retry(c: int, m: Mut): bool = all {
    state.get(c) == "approved",
    val used = if (m.parkedAuthority) parkedAuth.get(c) else if (m.readBeforeReplace) slot else token
    all {
      usedAuth' = usedAuth.set(c, used),
      allowed' = allowed.set(c, used.grant),
    },
    state' = state.set(c, "checking"),
    matched' = matched.set(c, digest(active, m) == digest(parked.get(c), m)),
    requestAuth' = requestAuth.set(c, token),
    slot' = token,
    readers' = if (m.unfencedCheck) readers else readers.union(Set(c)),
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    token' = token, tokenIssues' = tokenIssues, parked' = parked, parkedAuth' = parkedAuth,
    superseded' = superseded, hasSuperseded' = hasSuperseded, ran' = ran, consumed' = consumed,
    ranAuth' = ranAuth, ranRequest' = ranRequest, issuerAtRun' = issuerAtRun,
    parkedAt' = parkedAt, ranAt' = ranAt, reparks' = reparks, denials' = denials,
  }

  action dispatch(c: int): bool = all {
    state.get(c) == "checking",
    val denied = not(allowed.get(c))
    val runs = allowed.get(c) and matched.get(c)
    val reparked = allowed.get(c) and not(matched.get(c))
    all {
      state' = state.set(c, if (denied) "approved" else if (runs) "executed" else "parked"),
      ran' = if (runs) ran.set(c, active) else ran,
      consumed' = if (runs) consumed.set(c, parked.get(c)) else consumed,
      ranAuth' = if (runs) ranAuth.set(c, usedAuth.get(c)) else ranAuth,
      ranRequest' = if (runs) ranRequest.set(c, requestAuth.get(c)) else ranRequest,
      issuerAtRun' = if (runs) issuerAtRun.set(c, issuer) else issuerAtRun,
      ranAt' = if (runs) ranAt.set(c, revisions) else ranAt,
      parked' = if (reparked) parked.set(c, active) else parked,
      parkedAuth' = if (reparked) parkedAuth.set(c, requestAuth.get(c)) else parkedAuth,
      parkedAt' = if (reparked) parkedAt.set(c, revisions) else parkedAt,
      superseded' = if (reparked) superseded.set(c, parked.get(c)) else superseded,
      hasSuperseded' = if (reparked) hasSuperseded.set(c, true) else hasSuperseded,
      reparks' = if (reparked) reparks.set(c, reparks.get(c) + 1) else reparks,
      denials' = if (denied) denials.set(c, denials.get(c) + 1) else denials,
    },
    readers' = readers.exclude(Set(c)),
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    token' = token, tokenIssues' = tokenIssues, slot' = slot, matched' = matched,
    requestAuth' = requestAuth, usedAuth' = usedAuth, allowed' = allowed,
  }

  action consumeSuperseded(c: int, m: Mut): bool = all {
    m.consumeSuperseded,
    hasSuperseded.get(c),
    token.grant,
    state.get(c) == "parked" or state.get(c) == "approved",
    state' = state.set(c, "executed"),
    ran' = ran.set(c, active),
    consumed' = consumed.set(c, superseded.get(c)),
    ranAuth' = ranAuth.set(c, token),
    ranRequest' = ranRequest.set(c, token),
    issuerAtRun' = issuerAtRun.set(c, issuer),
    ranAt' = ranAt.set(c, revisions),
    slot' = token,
    active' = active, revisions' = revisions, issuer' = issuer, issuerChanges' = issuerChanges,
    token' = token, tokenIssues' = tokenIssues, readers' = readers, parked' = parked,
    parkedAuth' = parkedAuth, superseded' = superseded, hasSuperseded' = hasSuperseded,
    matched' = matched, requestAuth' = requestAuth, usedAuth' = usedAuth, allowed' = allowed,
    parkedAt' = parkedAt, reparks' = reparks, denials' = denials,
  }

  action stepWith(m: Mut): bool = {
    nondet c = CALLS.oneOf()
    nondet p = CHANGES.oneOf()
    any {
      park(c), change(p), issuerChange, issueToken, approve(c, m), retry(c, m), dispatch(c),
      consumeSuperseded(c, m),
    }
  }

  action step = stepWith(NOMUT)
  action stepConform = {
    nondet c = CALLS.oneOf()
    nondet p = Set("action", "unrelated").oneOf()
    any {
      park(c),
      all { p == "unrelated" or active.get("action") == 0, change(p) },
      issuerChange,
      issueToken,
      approve(c, NOMUT),
      retry(c, NOMUT),
      dispatch(c),
    }
  }
  action stepUnfencedCheck = stepWith({ ...NOMUT, unfencedCheck: true })
  action stepConsumeSuperseded = stepWith({ ...NOMUT, consumeSuperseded: true })
  action stepNarrowDigest = stepWith({ ...NOMUT, narrowDigest: true })
  action stepDecideExecutes = stepWith({ ...NOMUT, decideExecutes: true })
  action stepParkedAuthority = stepWith({ ...NOMUT, parkedAuthority: true })
  action stepReadBeforeReplace = stepWith({ ...NOMUT, readBeforeReplace: true })

  def typeOk: bool = and {
    revisions >= 0, revisions <= MAX_REVISIONS,
    issuerChanges >= 0, issuerChanges <= MAX_ISSUER_CHANGES,
    tokenIssues >= 0, tokenIssues <= MAX_TOKENS, token.gen == tokenIssues,
    readers.subseteq(CALLS),
    CALLS.forall(c => STATES.contains(state.get(c))),
    PARTS.forall(p => active.get(p) >= 0 and active.get(p) <= MAX_REVISIONS),
  }

  def noStaleApprovedExecution: bool = CALLS.forall(c =>
    state.get(c) == "executed" implies and {
      ran.get(c) == consumed.get(c),
      ranAuth.get(c).grant,
      ranAuth.get(c) == ranRequest.get(c),
    })

  def safety: bool = and { typeOk, noStaleApprovedExecution }

  def witnessExecuted: bool = not(CALLS.exists(c => state.get(c) == "executed"))
  def witnessReparkedAfterChange: bool = not(CALLS.exists(c => reparks.get(c) >= 1))
  def witnessUnrelatedRevisionKeepsApproval: bool = not(CALLS.exists(c =>
    state.get(c) == "executed" and ranAt.get(c) > parkedAt.get(c) and ran.get(c) == parked.get(c)))
  def witnessReparkedThenExecuted: bool = not(CALLS.exists(c =>
    state.get(c) == "executed" and reparks.get(c) >= 1 and parkedAt.get(c) >= 1))
  def witnessDeniedStaysApproved: bool = not(CALLS.exists(c =>
    state.get(c) == "approved" and denials.get(c) >= 1 and not(token.grant)))
  def witnessRestoredThenExecuted: bool = not(CALLS.exists(c =>
    state.get(c) == "executed" and denials.get(c) >= 1))
  def witnessOutstandingTokenExecutes: bool = not(CALLS.exists(c =>
    state.get(c) == "executed" and not(issuerAtRun.get(c))))
}
