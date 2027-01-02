#!/usr/bin/env node
import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { basename, delimiter, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual as eq } from "node:util";

const HERE = dirname(fileURLToPath(import.meta.url));
const SCHEMA = JSON.parse(readFileSync(join(HERE, "trace.schema.json"), "utf8"));
const PROTOCOLS = Object.fromEntries(
  SCHEMA.oneOf.map((branch) => [
    branch.properties.protocol.const,
    {
      ...branch["x-spock"],
      actions: branch.properties.action.enum,
      actors: branch.properties.actor.enum,
      outcomes: branch.properties.outcome.enum,
    },
  ]),
);

const parse = (text) =>
  text
    .split("\n")
    .map((raw, index) => ({ raw, line: index + 1 }))
    .filter(({ raw }) => raw.trim() !== "");

const stateOf = (event) => ({ ...event.after, outcome: event.outcome });

function role(protocol, action) {
  if (action === "init") return "cell";
  switch (protocol) {
    case "cell_fork":
      if (action === "cleanup") return "cell";
      return ["commit", "compact"].includes(action) ? "live" : "fork";
    case "definitions_apply":
      return action === "apply" ? "admin" : "principal";
    case "upload_worker":
      return action === "tick" ? "clock" : action === "deliver" ? "worker" : "cell";
    case "commit_reactivity":
      if (action === "commit") return "writer";
      return ["begin", "send"].includes(action) ? "pusher" : "subscriber";
  }
}

function validVectors(protocol, s) {
  const pair = (xs) => Array.isArray(xs) && xs.length === 2;
  switch (protocol) {
    case "upload_worker":
      return pair(s.jobs) && s.jobs.every((job) => job != null);
    case "commit_reactivity":
      return pair(s.subs) && Array.isArray(s.journal) && s.subs.every((sub) => Array.isArray(sub?.footprint));
    case "cell_fork":
      return [s.rows, s.live, s.prefix, s.fork_writes].every(Array.isArray);
    case "definitions_apply":
      return pair(s.receipts) && pair(s.calls) && [0, 1].includes(s.slot);
    default:
      return false;
  }
}

export function checkTrace(text) {
  const findings = [];
  const fail = (line, rule, detail) => findings.push({ line, rule, detail });
  let protocol = null;
  let prev = null;
  for (const [index, { raw, line }] of parse(text).entries()) {
    let event;
    try {
      event = JSON.parse(raw);
    } catch (error) {
      fail(line, "json", error.message);
      break;
    }
    const keys = event && typeof event === "object" && !Array.isArray(event) ? Object.keys(event).sort() : [];
    if (!eq(keys, [...SCHEMA.required].sort())) {
      fail(line, "shape", `keys must be exactly ${SCHEMA.required.join(", ")}`);
      break;
    }
    protocol ??= event.protocol;
    const spec = PROTOCOLS[protocol];
    if (!Object.hasOwn(PROTOCOLS, protocol) || event.protocol !== protocol) {
      fail(line, "protocol", `${event.protocol} is unknown or differs from ${protocol}`);
      break;
    }
    const shapeErrors = [
      [event.seq === index, `seq ${event.seq} must be ${index}`],
      [spec.actions.includes(event.action), `action ${event.action} is not in ${protocol}`],
      [spec.actors.includes(event.actor), `actor ${event.actor} is not in ${protocol}`],
      [spec.outcomes.includes(event.outcome), `outcome ${event.outcome} is not in ${protocol}`],
      [Array.isArray(event.args), "args must be an array"],
      [event.after !== null && typeof event.after === "object" && !Array.isArray(event.after), "after must be an object"],
      [index === 0 ? event.action === "init" && event.before === null : event.action !== "init", "only line 1 is init, with before null"],
      [index === 0 || eq(event.before, prev.after), "before must equal the previous line's after"],
    ].filter(([ok]) => !ok);
    for (const [, detail] of shapeErrors) fail(line, "shape", detail);
    if (shapeErrors.length > 0) break;
    if (!validVectors(protocol, event.after)) {
      fail(line, "shape", "missing or malformed protocol vectors");
      break;
    }
    if (event.actor !== role(protocol, event.action) || (index === 0 && event.args.length)) {
      fail(line, "metadata", "unexpected actor or initialization arguments");
      break;
    }
    prev = event;
  }
  if (prev === null && findings.length === 0) {
    fail(1, "empty", "trace has no events");
  }
  return { protocol, findings };
}

export const toSpockJsonl = (text) =>
  parse(text)
    .map(({ raw }) => JSON.parse(raw))
    .map((event) => JSON.stringify(event.seq === 0 ? { state: stateOf(event) } : { action: event.action, args: event.args, state: stateOf(event) }))
    .join("\n") + "\n";

const findSpock = (explicit) => {
  if (explicit) return explicit;
  if (process.env.SPOCK_BIN) return process.env.SPOCK_BIN;
  return (process.env.PATH ?? "")
    .split(delimiter)
    .map((dir) => join(dir, "spock"))
    .find((candidate) => existsSync(candidate)) ?? null;
};

const runSpock = (bin, args, input) => {
  const run = spawnSync(bin, args, { input, timeout: args[0] === "trace" ? 30000 : undefined, encoding: "utf8", maxBuffer: 64 << 20 });
  if (run.error) throw run.error;
  return { status: run.status, stdout: run.stdout, output: `${run.stdout}${run.stderr}` };
};

function traceVerdict({ status, stdout, output }, spec, model, states) {
  if (status !== 0 && status !== 14) throw new Error("unexpected Spock trace exit " + status + ": " + output);
  const report = JSON.parse(stdout);
  assert.equal(report.version, 1);
  assert.equal(report.spec, spec);
  assert.equal(report.model, model);
  assert.equal(report.trace, "<stdin>");
  assert.ok(states > 0);
  assert.equal(report.states, states);
  const accepted = status === 0;
  assert.equal(report.outcome.kind, accepted ? "matches" : "diverges");
  const line = accepted ? null : report.outcome.line;
  if (!accepted) assert.ok(Number.isInteger(line) && line >= 1 && line <= states);
  assert.equal(report.matched, accepted ? states : line - 1);
  return { accepted, status, line, output };
}

export function matchSpockTrace(bin, spec, model, input) {
  const run = runSpock(bin, ["trace", spec, "-", "--model", model, "--json"], input);
  return traceVerdict(run, spec, model, parse(input).length);
}

export function observation(value, field) {
  if (value === "None") return null;
  if (Array.isArray(value)) {
    const values = value.map((item) => observation(item));
    return ["network", "footprint"].includes(field)
      ? values.sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b))) : values;
  }
  if (!value || typeof value !== "object") return value;
  if (Object.hasOwn(value, "Some") && Object.keys(value).length === 1) return observation(value.Some);
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, observation(item, key)]));
}

export const spockTrace = (bin, protocol, text) => {
  const { spec, model } = PROTOCOLS[protocol];
  const input = toSpockJsonl(text);
  const path = join(HERE, spec);
  const run = runSpock(bin, ["trace", path, "-", "--model", model, "--json", "--require-all-fields"], input);
  const rows = parse(input);
  const result = traceVerdict(run, path, model, rows.length);
  const report = JSON.parse(run.stdout);
  if (result.accepted) {
    assert.equal(report.behavior.length, rows.length);
    for (const [index, step] of report.behavior.entries()) {
      const row = JSON.parse(rows[index].raw);
      assert.deepEqual(observation(step.state), observation(row.state), "incomplete state at " + (index + 1));
      assert.deepEqual(step.args, row.args ?? []);
    }
  }
  return result;
};

const verdict = (oracle, spock) => {
  const parts = [`shape=${oracle.findings.length === 0 ? "accept" : `reject@${oracle.findings[0].line}:${oracle.findings[0].rule}`}`];
  if (spock) parts.push(`spock=${spock.accepted ? "accept" : `reject@${spock.line}(exit ${spock.status})`}`);
  return parts.join(" ");
};

const histories = {
  "cell_fork.race-fork-mutation-leak": [6, "fork_write", "Applied", 5, "monotonic_head"],
  "cell_fork.race-refused-write-mutates": [16, "fork_write", "ForkClosed", 16, "tombstone_rejects_writes"],
  "cell_fork.race-tombstone-write": [8, "finish", "Returned", 7, "closed_serves_nothing"],
  "commit_reactivity.race-lost-invalidation": [5, "commit", "Committed", 4, "no_lost_invalidations"],
  "commit_reactivity.race-reconnect-skips-catchup": [8, "subscribe", "Subscribed", 7, "no_lost_invalidations"],
  "definitions_apply.race-conflicting-payload": [11, "finish", "Replayed", 11, "no_cross_version_replay"],
  "definitions_apply.race-cross-version-replay": [6, "finish", "Replayed", 6, "no_cross_version_replay"],
  "definitions_apply.race-torn-cutover": [4, "apply", "Installed", 3, "no_torn_reads"],
  "upload_worker.race-orphaned-lock": [6, "tick", "Ticked", 6, "no_orphaned_lock"],
  "upload_worker.race-stale-receipt": [7, "deliver", "Accepted", 6, "stale_receipt_rejected"],
};

function generatedControls(bin, protocol) {
  const { spec, model, outcomes, actors } = PROTOCOLS[protocol];
  const specPath = join(HERE, spec);
  const bfs = runSpock(bin, ["trace", "gen", specPath, "--model", model, "--strategy", "bfs", "--count", "32", "--max-states", "10000", "--json"]);
  assert.equal(bfs.status, 0, bfs.output);
  const cov = runSpock(bin, ["trace", "gen", specPath, "--model", model, "--strategy", "random", "--count", "32", "--steps", "20", "--seed", "1", "--json"]);
  assert.equal(cov.status, 0, cov.output);
  const bfsReport = JSON.parse(bfs.stdout);
  const covReport = JSON.parse(cov.stdout);
  const expectedActions = new Set(bfsReport.covered_actions);
  assert.equal(expectedActions.size, bfsReport.total_leaf_actions, protocol + ": incomplete action coverage");
  const toSteps = (events) => events.slice(1).map(({ action, args }) => ({ action: action.replace(/^State::/, ""), args: args ?? [] }));
  const candidates = [];
  for (const { events } of bfsReport.traces) {
    if (events.length > 1) candidates.push(toSteps(events));
  }
  const seenStates = new Set();
  for (const { events } of covReport.traces) {
    for (let end = 2; end <= events.length; end += 1) {
      const last = events[end - 1];
      const sig = JSON.stringify([
        last.action,
        last.state?.outcome,
        last.state?.served,
        Boolean(last.state?.rows?.length),
        Boolean(last.state?.result > 0),
        (last.args ?? []).includes(0),
      ]);
      if (seenStates.has(sig)) continue;
      seenStates.add(sig);
      candidates.push(toSteps(events.slice(0, end)));
    }
  }
  const covered = new Set();
  const checked = new Set();
  const mutated = new Set();
  const text = (events) => events.map((e) => JSON.stringify(e)).join("\n") + "\n";
  for (const rawSteps of candidates) {
    const key = JSON.stringify(rawSteps);
    if (checked.has(key)) continue;
    checked.add(key);
    const steps = [{ action: "init", args: [] }, ...rawSteps];
    const states = responsesFor(bin, protocol, steps);
    const events = [];
    for (const [seq, { action, args }] of steps.entries()) {
      const { outcome, ...after } = states[seq];
      events.push({ seq, protocol, action, actor: role(protocol, action), args, before: events.at(-1)?.after ?? null, after, outcome });
    }
    const original = text(events);
    assert.deepEqual(checkTrace(original).findings, []);
    const positive = spockTrace(bin, protocol, original);
    assert.ok(positive.accepted, positive.output);
    for (const action of JSON.parse(positive.output).coverage.actions) covered.add(action);
    const last = events.at(-1);
    const reject = (name, mutate, metadata = false) => {
      if (mutated.has(name)) return;
      const copy = structuredClone(events);
      mutate(copy.at(-1));
      const trace = text(copy);
      assert.notEqual(trace, original);
      const findings = checkTrace(trace).findings;
      if (metadata) {
        assert.equal(findings[0]?.rule, "metadata");
        assert.equal(findings[0]?.line, events.length);
      } else {
        assert.deepEqual(findings, []);
        const verdict = spockTrace(bin, protocol, trace);
        assert.equal(verdict.status, 14, name);
        assert.equal(verdict.line, events.length);
      }
      mutated.add(name);
    };
    reject("actor", (e) => { e.actor = actors.find((a) => a !== e.actor); }, true);
    reject("outcome/" + last.outcome, (e) => { e.outcome = outcomes.find((o) => o !== e.outcome); });
    const initial = structuredClone(events[0]);
    initial.args.push(1);
    assert.equal(checkTrace(text([initial])).findings[0]?.rule, "metadata");
    const { after } = last;
    if (after.rows?.length) {
      reject(after.served + "/truncate", (e) => e.after.rows.pop());
      reject(after.served + "/duplicate", (e) => e.after.rows.push(e.after.rows.at(-1)));
    }
    if (after.network?.length) reject("network", (e) => e.after.network.pop());
    if (after.restarts !== undefined) reject("restarts", (e) => e.after.restarts++);
    for (const [i, sub] of (after.subs ?? []).entries()) {
      reject("epoch/" + i, (e) => e.after.subs[i].epoch++);
      if (sub.inflight) reject("through", (e) => e.after.subs[i].inflight.through++);
    }
    if (after.receipts && after.result > 0) {
      reject("receipt", (e) => {
        e.after.result++;
        for (const r of e.after.receipts) if (r?.result === after.result) r.result++;
      });
    }
    if (protocol === "definitions_apply") {
      for (const [i, arg] of last.args.entries()) {
        if (arg === 0 && ["begin", "finish"].includes(last.action)) {
          reject(last.action + "/" + i, (e) => { e.args[i] = 1; });
        }
      }
    }
  }
  assert.deepEqual(covered, expectedActions);
  console.log(protocol, checked.size, "generated replays and", mutated.size, "rejected mutants", [...mutated]);
  return checked.size;
}

function selfTest(bin) {
  if (!bin) throw new Error("spock not found: pass --spock PATH or set SPOCK_BIN");
  const dir = join(HERE, "fixtures");
  const fixtures = readdirSync(dir).filter((f) => f.endsWith(".ndjson")).sort();
  const requiredFiles = Object.keys(histories).map((name) => name + ".ndjson");
  const missingFiles = requiredFiles.filter((file) => !fixtures.includes(file));
  const unknownFiles = fixtures.filter((file) => !requiredFiles.includes(file));
  if (missingFiles.length || unknownFiles.length) {
    throw new Error(`missing fixtures [${missingFiles}], fixtures without expectations [${unknownFiles}]`);
  }
  let failures = 0;
  const seen = new Map(Object.keys(PROTOCOLS).map((p) => [p, { valid: 0, race: 0 }]));
  if (bin) {
    const suite = runSpock(bin, ["check", "--no-cache", HERE], "");
    const models = suite.output.match(/(\d+) models: (\d+) passed, 0 failed/);
    const required = {
      agent_actor: ["agent_actor (ok)", "lost_receipt (step_property(State::durable))", "agent_paths (ok)", "stale_lease (step_property(State::fenced))",
        "duplicate_effect (invariant(State::once))", "conflicting_replay (invariant(State::exact))"],
      hosted_approval: ["hosted_approval (ok)", "hosted_approval_paths (ok)",
        "unfenced (invariant(State::no_stale_execution))", "narrow_digest (invariant(State::no_stale_execution))",
        "reused_grant (invariant(State::no_stale_execution))", "skip_recheck (invariant(State::no_stale_execution))",
        "wrong_replay (invariant(State::no_stale_execution))"],
      hosted_timers: ["hosted_timers (ok)", "fair_delivery (ok)", "timer_paths (ok)",
        "unfair_delivery (property(State::finished))",
        "advisory_retry (invariant(State::due_progress))", "split_expiry (step_property(State::expiry_atomic))",
        "dropped_wake (invariant(State::wake_covers))", "late_retry (invariant(State::healthy_not_starved))",
        "removed_action (invariant(State::declared_action))"],
      timer_guard: ["timer_guard (ok)", "two_saves (ok)", "fair_restart (ok)", "guard_paths (ok)",
        "no_guard (invariant(State::covered))", "row_only (invariant(State::covered))",
        "no_backup (invariant(State::covered))", "no_resort (invariant(State::covered))",
        "no_renewal (invariant(State::covered))", "guard_after_save (invariant(State::covered))",
        "guard_before_queue (invariant(State::covered))", "skip_unasked (invariant(State::covered))",
        "finish_forgets (invariant(State::covered))", "save_unreceived (invariant(State::covered))",
        "late_guard (invariant(State::covered))"],
      cell_store: ["durable (ok)"],
      cell_write: ["conditional_write (ok)"],
      backup: ["backup (ok)", "partial_backup (invariant(State::consistent))",
        "stale_reader (invariant(State::readable))", "replace_installed (step_property(State::monotone))"],
      fork_adopt: ["fork_adopt (ok)", "fork_paths (ok)", "main_progress (ok)",
        "wake_without_witness (invariant(State::only_home_acts))", "self_enrolled (invariant(State::only_home_acts))",
        "ids_ignored (invariant(State::only_home_acts))", "alarm_row_kept (invariant(State::fork_is_disarmed))",
        "alarm_event_kept (invariant(State::fork_is_disarmed))", "early_probe (invariant(State::certificate_is_durable))",
        "retry_dropped (invariant(State::due_work_keeps_a_wake))",
        "enforcement_fails_open (invariant(State::only_home_acts))", "quarantine_ignored (invariant(State::a_quarantined_store_is_refused))",
        "pin_dropped (step_property(State::pin_is_permanent))"],
      fork_enter: [
        "fork_enter (ok)",
        "enter_paths (ok)",
        "older_reply_accepted (invariant(State::a_reply_serves_its_request))",
        "saved_before_the_reply (invariant(State::refused_requests_save_nothing))",
        "reply_reused (invariant(State::released_only_when_both_allow))",
        "main_skipped (invariant(State::released_only_when_both_allow))",
        "candidate_skipped (invariant(State::released_only_when_both_allow))",
        "open_when_main_is_down (invariant(State::released_only_when_both_allow))",
        "admission_from_an_earlier_moment (invariant(State::released_only_when_both_allow))",
      ],
      fork_promote: [
        "fork_promote (ok)",
        "promote_paths (ok)",
        "freeze_ends (ok)",
        "freeze_unfenced (step_property(State::a_freeze_needs_an_open_operation))",
        "install_after_abort (step_property(State::decisions_are_final))",
        "second_install (invariant(State::each_operation_installs_once))",
        "stale_install (invariant(State::installs_are_reviewed_and_approved))",
        "unapproved_install (invariant(State::installs_are_reviewed_and_approved))",
        "approval_survives_a_new_review (invariant(State::installs_are_reviewed_and_approved))",
        "writes_while_frozen (invariant(State::a_frozen_review_describes_the_fork))",
        "refusal_reopens (invariant(State::a_frozen_review_describes_the_fork))",
        "discard_while_pending (invariant(State::a_frozen_review_describes_the_fork))",
      ],
      fork_time: [
        "fork_time (ok)",
        "advance_finishes (ok)",
        "every_due_timer_at_once (invariant(State::each_timer_runs_at_its_own_time_in_order))",
        "time_only_in_memory (step_property(State::time_never_goes_back))",
        "stops_at_a_refused_timer (property(State::an_advance_finishes))",
        "tries_a_refused_timer_again (invariant(State::a_refused_timer_is_tried_once))",
        "forgets_when_done (invariant(State::a_refused_timer_is_tried_once))",
        "only_watched_sources (invariant(State::what_a_timer_writes_comes_from_every_source))",
        "follows_the_wall_clock (invariant(State::only_a_request_moves_time))",
        "sends_from_a_fork (invariant(State::nothing_leaves_the_fork))",
      ],
      fork_rebase: [
        "fork_rebase (ok)",
        "rebase_paths (ok)",
        "authors_lost (invariant(State::no_author_approves_their_own))",
        "earlier_authors_lost (invariant(State::no_author_approves_their_own))",
        "result_not_stored (invariant(State::moves_once))",
        "older_base (invariant(State::only_onto_an_untouched_newer_main))",
        "main_overwritten (invariant(State::only_onto_an_untouched_newer_main))",
        "fork_already_changed (invariant(State::only_onto_an_untouched_newer_main))",
        "old_fork_held (invariant(State::the_old_fork_stays_open))",
      ],
      crypto_shred: [
        "crypto_shred (ok)",
        "keys_restored (ok)",
        "both_restored (ok)",
        "erase_paths (ok)",
        "second_writer_replaces_the_key (invariant(State::saved_text_opens_with_the_stored_key))",
        "sealed_without_a_second_look (invariant(State::nothing_is_sealed_after_the_request))",
        "cancel_after_the_wait (invariant(State::a_live_person_stays_readable))",
        "an_outage_taken_for_gone (invariant(State::a_destroyed_key_opens_nothing))",
        "paused_writer_stores_an_old_key (invariant(State::a_live_person_stays_readable))",
        "restore_during_a_deletion (invariant(State::a_late_deletion_never_meets_a_live_key))",
        "a_copy_deletes (invariant(State::a_late_deletion_never_meets_a_live_key))",
        "a_check_moves_the_date (invariant(State::a_check_leaves_the_date))",
        "restored_keys_not_checked (invariant(State::an_erased_person_stays_erased))",
        "date_lost_in_a_crash (invariant(State::erased_means_no_copy_is_left))",
        "restored_date_trusted (invariant(State::erased_means_no_copy_is_left))",
      ],
      cell_fork: ["fork (ok)", "fork_write_leak (step_property(State::monotonic_head))"],
      handoff: ["handoff (ok)", "stale_request (step_property(State::no_split))",
        "lost_receipt (invariant(State::coherent))", "duplicate_write (invariant(State::once))",
        "repeated_position (invariant(State::ordered))"],
      commit_reactivity: ["live (ok)", "lost_invalidation (invariant(State::no_lost_invalidations))"],
      commit_feed: ["commit_feed (ok)", "more_notices (ok)", "feed_paths (ok)", "fair_feed (ok)", "late_page (ok)",
        "unfair_feed (property(State::caught_up))", "jump_to_head (invariant(State::no_skipped_save))",
        "gap_as_empty (invariant(State::no_skipped_save))", "keep_from (invariant(State::no_skipped_save))",
        "gap_not_counted (invariant(State::no_skipped_save))", "trust_no_head (invariant(State::no_skipped_save))",
        "read_all (step_property(State::reads_only_what_changed))"],
      commitment: ["transfer (ok)", "replay_credit (invariant(State::conservation))",
        "undrained_fence (step_property(State::drained))"],
      definitions_apply: ["apply (ok)", "torn_cutover (invariant(State::no_torn_reads))",
        "replay_conflict (step_property(State::no_cross_version_replay))",
        "replay_recomputed (step_property(State::no_cross_version_replay))"],
      upload_worker: ["worker (ok)", "stale_receipt_accepted (step_property(State::stale_receipt_rejected))",
        "orphan_release (ok)", "orphan_unfair (property(State::orphan_released))"],
      live_room: ["live_room (ok)", "live_room_paths (ok)",
        "writer_trusts_room (step_property(State::sends_only_while_allowed))",
        "renewal_keeps_frames (invariant(State::current_only))",
        "close_keeps_frames (invariant(State::silent_once_closed))",
        "room_skips_lease (step_property(State::queues_only_while_allowed))"],
      live_end: ["live_end (ok)", "live_end_paths (ok)",
        "checks_only_before_reading (step_property(State::nothing_new_for_the_ended))",
        "sweep_only_wakes (step_property(State::a_finished_end_closes))",
        "serving_moves_the_sweep (step_property(State::a_finished_end_closes))",
        "end_kept_in_memory (invariant(State::stays_ended))",
        "end_copied_at_first_use (step_property(State::a_finished_end_closes))"],
      live_follow: ["live_follow (ok)", "live_follow_paths (ok)",
        "jumps_to_head (invariant(State::no_change_is_missed))",
        "failed_read_is_empty (invariant(State::no_change_is_missed))",
        "glances_past_the_rows (invariant(State::no_change_is_missed))",
        "forgets_behind (invariant(State::no_change_is_missed))",
        "trims_silently (invariant(State::no_change_is_missed))"],
      reconciliation: ["reconcile (ok)", "stale_consumer (step_property(State::reviewed_change))",
        "stale_provider (step_property(State::reviewed_change))", "foreign_scope (invariant(State::admissible))",
        "wrong_effect (invariant(State::admissible))"],
    };
    const passed = new Set(suite.output.split(/\r?\n/).filter((line) => /^ok\s+/.test(line))
      .map((line) => line.replace(/^ok\s+.*[\\/]/, "")));
    const missing = Object.entries(required).flatMap(([file, checks]) =>
      checks.map((check) => file + ".spock " + check).filter((key) => !passed.has(key)));
    if (missing.length) console.error("Missing Spock results", missing);
    const ok = suite.status === 0 && models && Number(models[1]) === passed.size &&
      models[1] === models[2] && missing.length === 0;
    if (!ok) console.error(suite.output);
    failures += ok ? 0 : 1;
    console.log(`${ok ? "PASS" : "FAIL"}  spock check: ${suite.output.trim().split("\n").at(-1)}`);
  }
  for (const [protocol, count] of seen) count.valid = generatedControls(bin, protocol);
  for (const file of fixtures) {
    const name = basename(file, ".ndjson");
    const [protocol] = name.split(".");
    const [length, action, outcome, line, rule] = histories[name];
    const text = readFileSync(join(dir, file), "utf8");
    const rows = parse(text);
    const event = JSON.parse(rows[(line ?? length) - 1]?.raw ?? "null");
    const oracle = checkTrace(text);
    const spock = bin ? spockTrace(bin, protocol, text) : null;
    const first = oracle.findings[0];
    const oracleOk = oracle.protocol === protocol && rows.length === length &&
      rows.every((row, i) => row.line === i + 1) && event?.action === action && event?.outcome === outcome &&
      !first;
    const spockOk = spock.status === 14 && spock.line === line;
    const ok = oracleOk && spockOk;
    failures += ok ? 0 : 1;
    seen.get(protocol).race += 1;
    console.log(`${ok ? "PASS" : "FAIL"}  ${file.padEnd(52)} expect=${length} events, ${action}/${outcome} ${"reject@" + line + ":" + rule} ${verdict(oracle, spock)}`);
  }
  for (const [protocol, count] of seen) {
    if (count.valid === 0 || count.race < 2) {
      failures += 1;
      console.log(`FAIL  ${protocol}: needs at least one generated replay and two race fixtures`);
    }
  }
  console.log(`${failures === 0 ? "ok" : "FAILED"}: ${fixtures.length} fixtures, ${Object.keys(PROTOCOLS).length} protocols, spock checked`);
  return failures === 0 ? 0 : 1;
}

const transferSchedules = ["Accepted", "Expired", "Released"];
function responses(bin, spec, model, requests, gate = []) {
  const projection = requests.map(({ action, args }, i) =>
    JSON.stringify(i === 0 ? { state: {} } : { action, args, state: {} })).join("\n") + "\n";
  const run = runSpock(bin, ["trace", spec, "-", "--model", model, "--json", ...gate], projection);
  const verdict = traceVerdict(run, spec, model, requests.length);
  assert.ok(verdict.accepted, run.output);
  const { behavior } = JSON.parse(run.stdout);
  assert.equal(behavior.length, requests.length);
  return behavior;
}

export function responsesFor(bin, protocol, requests) {
  const { spec, model } = PROTOCOLS[protocol];
  return responses(bin, join(HERE, spec), model, requests).map((step) => observation(step.state));
}

function transferRefusal(action, outcome) {
  switch (outcome) {
    case "TooEarly": return "unknown_commitment";
    case "Stale": return action === "old_owner" ? "stale_ownership" : "stale_sender";
    case "Pending": return "in_flight";
    case "Closed": return "fenced";
    case "Redirected": return "redirect";
    default: return null;
  }
}

function firstDifference(expected, observed) {
  if (!Array.isArray(observed)) return 0;
  const i = expected.findIndex((step, index) => !eq(step, observed[index]));
  return i === -1 && observed.length !== expected.length ? expected.length : i;
}

function handoffObservations(events, keys) {
  const expected = [];
  for (const { args: [op, , generation, k, amount], state } of events.slice(1)) {
    const { parent, result } = state;
    if (op === "Restart") {
      if (state.left) expected.push({ restart: parent.size + 1 });
    } else if (op === "Fence") {
      expected.push({ phase: state.phase });
    } else {
      const key = k + 2;
      const used = keys.reduce((sum, id) => sum + parent[id].payload, 0);
      if (result === "Redirect") {
        expected.push({ key, amount, error: generation === 1 ? "stale_ownership" : "fenced" });
      } else if (result === "Conflict") {
        expected.push({ key, amount, error: "conflicting_retry", used });
      } else {
        expected.push({ key, amount, seq: parent[keys[k]].order + 1, used });
      }
    }
  }
  return expected;
}

function handoffPrefix(rows, bin, retain) {
  const keys = ["a", "b", "c", "d"];
  const writes = [{ key: 4, amount: 2 }, { key: 2, amount: 1 }, { key: 5, amount: 1 }, { key: 3, amount: 2 }];
  const requests = [{}];
  const submit = (op, key = 2, amount = 1, generation = 1) =>
    requests.push({ action: "submit", args: [op, 0, generation, key - 2, amount] });
  for (const { key, amount } of writes) submit("Write", key, amount);
  submit("Restart");
  submit("Restart");
  for (const { key, amount } of [...writes].reverse()) {
    submit("Write", key, amount);
    submit("Write", key, 3 - amount);
  }
  submit("Fence");
  const first = writes[0];
  for (const generation of [1, 2]) submit("Write", first.key, first.amount, generation);
  const witness = responses(bin, join(HERE, "handoff.spock"), "handoff", requests, ["--require-all-actions"]);
  const events = requests.map((request, i) => ({ ...request, state: witness[i].state }));
  const expected = handoffObservations(events, keys);
  const i = firstDifference(expected, rows);
  if (i !== -1) {
    const count = Math.min(i + 1, expected.length);
    const prefix = requests.slice(0, 1 + count + Number(count > writes.length));
    const states = responses(bin, join(HERE, "handoff.spock"), "handoff", prefix);
    const projected = prefix.map((request, j) => ({ ...request, state: states[j].state }));
    const replay = handoffObservations(projected, keys);
    assert.deepEqual(replay, expected.slice(0, count));
    assert.equal(firstDifference(replay, Array.isArray(rows) ? rows.slice(0, i + 1) : []), i);
    const error = new Error("native handoff divergence at line " + (i + 1));
    throw Object.assign(error, { projection: { projected, expected: replay, line: i + 1 } });
  }
  const trace = (suffix, prefix, reject = false) => {
    const text = prefix.map((row) => JSON.stringify(row)).join("\n") + "\n";
    retain?.("handoff." + suffix + ".ndjson", text);
    const result = matchSpockTrace(bin, join(HERE, "handoff.spock"), "handoff", text);
    if (reject ? result.status !== 14 || result.line !== prefix.length : result.status !== 0) {
      throw new Error("unexpected handoff trace verdict " + suffix + ": " + result.output);
    }
  };
  trace("parent", events);
  const conflict = events.findIndex(({state:s}) => s.result === "Conflict");
  trace("first-refusal", events.slice(0, conflict + 1));
  for (const [suffix,index,result] of [
    ["reordered",2,null], ["charged-retry",conflict-1,"Commit"],
    ["changed-payload",conflict,"Replay"], ["old-owner",events.length-2,"Replay"],
    ["fenced-retry",events.length-1,"Replay"],
  ]) {
    const prefix = structuredClone(events.slice(0,index+1));
    const last = prefix.at(-1).state;
    if (result) last.result = result;
    else last.parent = { ...last.parent, a:{order:1,payload:1} };
    trace(suffix,prefix,true);
  }
  return { seq:conflict, action:"submit", outcome:"Conflict", code:"conflicting_retry" };
}

export function nativeTransfer(bin, file, retain, report) {
  if (!bin || !file) throw new Error("native transfer needs Spock and a history file");
  const histories = JSON.parse(readFileSync(file, "utf8"));
  const spec = join(HERE, "commitment.spock");
  const replay = (name, steps) => {
    const text = steps.map(({ refusal, ...step }) => JSON.stringify(step)).join("\n") + "\n";
    retain?.(name + ".ndjson", text);
    return matchSpockTrace(bin, spec, "transfer", text);
  };
  const schedules = transferSchedules;
  const refusalEvidence = { Handoff: handoffPrefix(histories.Handoff, bin, retain) };
  if (!eq(Object.keys(histories).sort(), [...schedules,"Handoff"].sort())) throw new Error("unexpected transfer schedules");
  for (const result of schedules) {
    const steps = histories[result];
    const behavior = responses(bin, spec, "transfer", steps, ["--require-all-actions"]);
    const expected = behavior.map(({ action, args, state }, i) => {
      if (i === 0) return { state, refusal: null };
      const name = action.slice("State::".length);
      return { action: name, args, state, refusal: transferRefusal(name, state.outcome) };
    });
    const owner = expected.findIndex((step) => step.action === "old_owner");
    const missing = structuredClone(expected);
    delete missing[owner].refusal;
    assert.equal(firstDifference(expected, missing), owner);
    assert.equal(firstDifference(expected, expected.slice(0, -1)), expected.length - 1);
    assert.equal(expected.at(-1).refusal, "redirect");
    assert.equal(expected.at(-1).state.target, result);
    assert.equal(expected.length, result === "Released" ? 17 : 18);
    const mismatch = firstDifference(expected, steps);
    if (mismatch !== -1) {
      throw new Error(`native ${result} divergence at line ${mismatch + 1}: `
        + `expected ${JSON.stringify(expected[mismatch])}, got ${JSON.stringify(steps?.[mismatch])}`);
    }
    const refusalIndex = expected.findIndex((step) => step.refusal !== null);
    const firstRefusal = steps[refusalIndex];
    const first = replay(`transfer.${result}.first-refusal`, steps.slice(0, refusalIndex + 1));
    if (first.status !== 0) throw new Error(`first native refusal disagrees for ${result}: ${first.output}`);
    refusalEvidence[result] = {
      seq: refusalIndex, action: firstRefusal.action, outcome: firstRefusal.state.outcome,
      code: firstRefusal.refusal,
    };
    const original = replay("transfer." + result, steps);
    if (original.status !== 0) throw new Error(original.output);
    const adverse = (suffix, index, change) => {
      if (index < 0) throw new Error(`missing ${result} control ${suffix}`);
      const prefix = structuredClone(steps.slice(0, index + 1));
      change(prefix[index].state);
      if (firstDifference(expected.slice(0, prefix.length), prefix) !== index) {
        throw new Error(`unexpected first divergence for ${result} ${suffix}`);
      }
      const mutant = replay(`transfer.${result}.${suffix}`, prefix);
      if (mutant.status !== 14 || mutant.line !== index + 1) {
        throw new Error(`expected ${suffix} rejection on line ${index + 1}: ${mutant.output}`);
      }
    };
    const position = (action, outcome) =>
      steps.findIndex((s) => s.action === action && s.state.outcome === outcome);
    adverse("adverse", position("settle", "Duplicate"), (state) => { state.left += 1; });
    adverse("redelivery", position("deliver", "Duplicate"), (state) => { state.right += 1; });
    const blocked = steps.findLastIndex((s) => s.action === "fence" && s.state.outcome === "Pending");
    const fenced = steps[position("fence", "Applied")].state;
    adverse("early-fence", blocked, (state) => Object.assign(state, fenced));
    adverse("old-owner", position("old_owner", "Stale"), (state) => { state.outcome = "Applied"; });
    adverse("lost-redirect", position("spend", "Redirected"), (state) => { state.outcome = "Closed"; });
    console.log(`PASS  native transfer ${result}, first refusal at ${refusalIndex + 1}, ${steps.length} observations, rejected five adverse prefixes`);
  }
  report?.(refusalEvidence);
  return 0;
}

function main(argv) {
  const flags = { spock: null, selfTest: false, jsonl: false, files: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--spock") flags.spock = argv[(i += 1)];
    else if (arg === "--native-transfer") flags.nativeTransfer = true;
    else if (arg === "--require-spock") continue;
    else if (arg === "--self-test") flags.selfTest = true;
    else if (arg === "--spock-jsonl") flags.jsonl = true;
    else if (arg.startsWith("--")) throw new Error(`unknown flag ${arg}`);
    else flags.files.push(arg);
  }
  const bin = findSpock(flags.spock);
  if (flags.nativeTransfer) return nativeTransfer(bin, flags.files[0]);
  if (flags.selfTest) return selfTest(bin);
  if (flags.files.length === 0) {
    console.error("usage: validate_traces.mjs [--spock PATH] [--require-spock] (--self-test | --native-transfer FILE | [--spock-jsonl] TRACE.ndjson...)");
    return 2;
  }
  if (flags.jsonl) {
    for (const file of flags.files) process.stdout.write(toSpockJsonl(readFileSync(file, "utf8")));
    return 0;
  }
  if (!bin) throw new Error("spock not found: pass --spock PATH or set SPOCK_BIN");
  let rejected = 0;
  for (const file of flags.files) {
    const text = readFileSync(file, "utf8");
    const oracle = checkTrace(text);
    const spock = bin && oracle.protocol in PROTOCOLS ? spockTrace(bin, oracle.protocol, text) : null;
    const ok = oracle.findings.length === 0 && (!spock || spock.accepted);
    rejected += ok ? 0 : 1;
    console.log(`${ok ? "ok  " : "FAIL"}  ${file} ${verdict(oracle, spock)}`);
    for (const f of oracle.findings) console.log(`  ${file}:${f.line}: [${f.rule}] ${f.detail}`);
    if (spock && !spock.accepted) console.log(spock.output.trim().replace(/^/gm, "  "));
  }
  return rejected === 0 ? 0 : 1;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`error: ${error.message}`);
    process.exitCode = 2;
  }
}
