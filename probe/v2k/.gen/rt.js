export { fixedExit, px, lt, presenceUse } from './presence-bindings.js';
// Exits and bound layout transitions: presence-bindings.js's probes, which the compiler hands over only when a plan
// binds one (LLP 1047.002 D1)
export let Probes = null;
export function usePresenceBindings(b) {
  Probes = b;
}
export const presentArm = (view, ...a) => (Probes ? Probes.arm(view, ...a) : view);
export const presentRows = (row, ...a) => (Probes ? Probes.rows(row, ...a) : row);
import { resourceInspection, retainedAnswer } from './resource-inspection.js';
export { canvasColor } from './said.js';
export { syncThemeColor } from './theme-color.js';
import { rt as Link, createAlerts } from './rt-link.js';
import { revealRow } from './served-keys.js';
import { resolveShortcuts, formatShortcut as x_formatShortcut } from './navigation.js';
export { resolveShortcuts, x_formatShortcut };
/** Resolve `aria-keyshortcuts` for the DOM; during server render, stash portable `Mod` chords on
 * `data-exact-keyshortcuts` so `capture.js` resolves them for the reader's keyboard before the runtime loads. */
export function shortcutProp(e, raw) {
  const resolved = resolveShortcuts(raw);
  if (globalThis.__exactRender && resolved == null && typeof raw === 'string' && /(?:^|[+\s\u0085])Mod(?=$|[+\s\u0085])/.test(raw)) {
    e.setAttribute('data-exact-keyshortcuts', raw);
  } else if (e.hasAttribute('data-exact-keyshortcuts')) {
    e.removeAttribute('data-exact-keyshortcuts');
  }
  return resolved;
}
export { liveTime } from './live-time.js';
import { liveById, installClipPrecedence } from './navigation.js';
// synced animations (LLP 1055.002, emit.rs `clocks`)
export { animationClocks, launchVisits } from './navigation.js';
import { launchLocation as browserLocation } from './navigation.js';
/** The browser's location once it is the page's own (mount.js `checkpoint`). */
function pageLocation() {
  const { alias } = checkpoint();
  if (!alias || location.pathname !== alias.from) return browserLocation();
  return browserLocation({ location: { pathname: alias.to, search: location.search, hash: location.hash }, performance });
}
export const launchLocation = pageLocation;
export { fontFamily } from './font-family.js';
export { cssNames, hasCssFunction } from './regions.js';
import { Head, Tabs, unopened, tp, rc } from './document.js';
export { Head, unopened, tp, rc };
export { canSetStatus, statusSubject, fitViewport, panelBuildsNow } from './document.js';
export { navigationRoots, pageHistory, navigateTo, navigateRoot } from './document.js';
export { locationOf, segmentOf } from './route-pattern.js';
import { conforms, eq, equal, Refusal, Failed } from './shape.js';
import { autofocus } from './focus.js';
// The compiler installs `Paint` only when a plan can layer boxes.
export let Paint;
export function usePaint(pass) {
  Paint = pass;
}
export { conforms, eq, equal, Refusal, Failed };
// optimistic writes shown over answers (the runner's writes.rs)
import * as Ov from './overlay.js';
import { createInflight, heldAsks, heldReplies, notifySettle, Open, closeLetGo } from './held.js';
export { heldAsks, heldReplies };
// the agent's `state.writes`
export const writeRecords = () => Ov.Writes.list.map(w => ({ id: w.id, mutation: w.m.name, landed: !!w.landed }));
// media.js only where a plan has a `video` or `audio`; router.js's `traversal` and the page's navigation.js (the link
// a deferred tree update keeps) only where a plan has routes or a back control (document.js `navigationRoots`): a plan
// without either never links them (LLP 1047.002 D1)
export let Media = null;
export function useMedia(m) {
  Media = m;
}
let Traversal = null,
  Nav = null;
export function useTraversal(f, nav = null) {
  Traversal = f;
  Nav = nav;
}
// router.js's check of the router slot at each commit, only where a plan has one (router.js `router`)
let RouterValid;
export function useRouterValidation(validate) {
  RouterValid = validate;
}
// Route matching, installed by router.js `routes()` only where a plan declares routes (LLP 1047.002 D1).
export let Routes = [], routeAt = () => -1, routeMatches = () => false;
export function useRoutes(rows, at, matches) {
  Routes = rows;
  routeAt = at;
  routeMatches = matches;
}
// links.js only where a plan binds a link's `href`, `rel` or `target` (LLP 1047.002 D1)
export let Links = null;
export function useLinks(l) {
  Links = l;
}
// The runtime's other parts, each its own file, which import what they share from here.
import { clock, time, agentMode, advance, drive, unpark, fire, pauseTimers, Mut, mutationDue, runCommands, Origin, Invocation } from './clock.js';
import { Resources, Mutations, renderHttp } from './resources.js';
import { Hooks, Views } from './tree.js';
import { KeyEvent, Propagating, setEvents, withEvent, bindEvent, deliverEvents, drainPublishedFocus } from './events.js';
import { Pres, Present, Sh, Input, pressFeedback } from './pieces.js';
import { Booting, start, checkpoint, PrepareTasks, Portals, TASK_REGIONS } from './mount.js';
export * from './clock.js';
export * from './resources.js';
export * from './tree.js';
export * from './events.js';
export * from './pieces.js';
export * from './mount.js';
export * from './strings.js';
// The JS runtime is imported by name, so a bundle carries only what its generated plan uses.
// Semantics kept from the runner (LLP 1005 §6):
// - an action's writes land together at its commit (the VM collects `StoreSlot`s), then one
//   synchronous flush updates the DOM, then its commands run (focus after the tree is there);
// - derives and resources settle by glitch-free, lazy pulls; equal values keep their identity, so
//   nothing downstream reruns;
// - a resource admits its compiled value only while its arguments equal the
//   compiled ones; a source not ready keeps the value and asks again when it
//   is; a later answer lands in its own commit, if its ticket is current;
// - timers fire on a clock the host moves (`advance`), each at its own time.
export let Listener = null,
  Owner = null,
  Queue = [],
  FocusQueue = [],
  Flushing = false,
  Publishing = 0,
  Rev = 0;
const CLEAN = 0,
  CHECK = 1,
  DIRTY = 2;
export function node(fn, v, effect) {
  const n = { fn, v, effect, s: fn ? DIRTY : CLEAN, src: [], obs: new Set(), kids: null, gone: 0 };
  if (Owner) {
    (Owner.kids ??= []).push(n);
    n.up = Owner;
  }
  return n;
}
export function read(n) {
  if (Listener && !n.obs.has(Listener)) {
    n.obs.add(Listener);
    Listener.src.push(n);
  }
  if (n.fn) fresh(n);
  return n.v;
}
function fresh(n) {
  if (n.s === CHECK)
    for (const s of n.src) {
      if (s.fn) {
        if (s.lazy) {
          try {
            fresh(s);
          } catch {
            n.s = DIRTY;
            break;
          }
        } else {
          fresh(s);
        }
      }
      if (n.s === DIRTY) break;
    }
  if (n.s === DIRTY || n.trapped) {
    n.trapped = 0;
    try {
      run(n);
    } catch (e) {
      if (n.lazy) {
        n.v = undefined;
        n.trapped = 1;
        n.s = CLEAN;
      }
      throw e;
    }
  }
  n.s = CLEAN;
}
function drop(n) {
  for (const s of n.src) if (!s.dead) s.obs.delete(n);
  n.src = [];
  if (n.kids) {
    for (const k of n.kids) dispose(k);
    n.kids = null;
  }
}
function dispose(n) {
  n.gone = 1;
  n.$u = 0;
  n.$tr = null;
  if (TASK_REGIONS) {
    n.deferMount = false;
    n.mounts = null;
    if (n.mountRefs) {
      for (const item of n.mountRefs) item[2]?.mounts?.delete(item[3]);
      n.mountRefs = null;
    }
  }
  Settle.delete(n);
  drop(n);
  if (n.ends) for (const f of n.ends.splice(0)) f();
}
/** Run `f` when the scope that owns this code ends (a region's arm or row). */
function onEnd(f) {
  if (Owner) (Owner.ends ??= []).push(f);
}
function run(n) {
  if (n.busy) throw new Refusal('a cycle: a derive or resource reads itself');
  drop(n);
  const [l, o] = [Listener, Owner];
  Listener = Owner = n;
  n.busy = 1;
  let v;
  try {
    v = n.fn(n.v);
  } finally {
    Listener = l;
    Owner = o;
    n.busy = 0;
  }
  if (!n.effect && !eq(n.v, v)) {
    n.v = v;
    for (const o of n.obs) {
      o.s = DIRTY;
      if (globalThis.__exactCommitTraps !== false) touch(o);
    }
  }
}
function stale(n, state) {
  if (globalThis.__exactCommitTraps !== false) {
    if (Touched && state === DIRTY) touch(n);
    else if (Flushing && UpdateActions && n.effect) n.by = addActions(n.by, UpdateActions);
  }
  if (n.s < state) {
    if (n.s === CLEAN && n.effect) Queue.push(n);
    n.s = state;
    for (const o of n.obs) stale(o, CHECK);
  }
}
function write(n, v) {
  if (eq(n.v, v)) return;
  n.v = v;
  if (!CatchingUp) Rev++;
  for (const o of n.obs) stale(o, DIRTY);
}
/** A row's new item: an effect `fm` marked re-runs only if a field it reads changed (LLP 1071.000 D3). */
export function writeItem(n, v) {
  const o = n.v;
  if (eq(o, v)) return;
  let m = -1;
  if (Array.isArray(o) && Array.isArray(v) && o.length === v.length) {
    m = 0;
    for (let k = 0; k < v.length && k < 31; k++) if (!eq(o[k], v[k])) m |= 1 << k;
  }
  n.v = v;
  if (!CatchingUp) Rev++;
  for (const x of n.obs) if (!x.m || x.m & m) stale(x, DIRTY);
}
/** Writes in `f` publish what an earlier commit already made, to a row or arm whose region's update is still queued
 * (presence-bindings.js): they are no change of this commit's, so `rev` does not count them. */
let CatchingUp = false;
export function catchUp(f) {
  const was = CatchingUp;
  CatchingUp = true;
  try {
    return f();
  } finally {
    CatchingUp = was;
  }
}
let Mask = 0; // effects made in `fm`'s `g` read a row's item only as the fields in `m`
export function fm(m, g) {
  const o = Mask;
  Mask = m;
  try {
    g();
  } finally {
    Mask = o;
  }
}
// The hooks `mounted` publishes, and their drain: `flush` reaches them through `PendingMounts`, which only `mounted`
// sets, so a plan that prepares no scope links neither (LLP 1047.002 D1). `Owned` does the same for `each.js` `own`.
let PendingMounts, Owned;
export function useOwned(q) { Owned = q; }
export function refresh(n) { stale(n, DIRTY); fresh(n); }
const mountQueue = {
  items: [],
  at: 0,
  reset() {
    this.items.length = 0;
    this.at = 0;
  },
  drain() {
    // A cursor, not `Array.shift()`: a synchronous commit inside one hook drains the hooks still queued (even of the
    // same prepared scope) before its nested `After` runs, in O(1) a hook.
    while (this.at < this.items.length) {
      if (Poisoned) break;
      const item = this.items[this.at];
      this.items[this.at++] = null;
      const [own, f] = item;
      item[2] = null;
      own?.mountRefs?.delete(item);
      if (own?.gone) continue;
      const o = Owner;
      Owner = own;
      const prevActions = globalThis.__exactCommitTraps !== false ? UpdateActions : null;
      if (globalThis.__exactCommitTraps !== false) UpdateActions = item[4] ?? null;
      try {
        f();
      } catch (err) {
        // Poisoned before the rest are dropped, so no later hook commits or sends commands against a failed tree update.
        poison(err);
        this.reset();
        throw err;
      } finally {
        Owner = o;
        if (globalThis.__exactCommitTraps !== false) UpdateActions = prevActions;
      }
    }
    this.reset();
  },
};
function flush() {
  if (Flushing) return;
  Flushing = true;
  const savedActions = globalThis.__exactCommitTraps !== false ? UpdateActions : null;
  let flushedActions = null;
  try {
    if (globalThis.__exactCommitTraps !== false) {
      for (let i = 0; i < Queue.length; i++) {
        const n = Queue[i];
        const by = n.by;
        n.by = null;
        if (n.gone) continue;
        UpdateActions = by ?? null;
        if (by) flushedActions = addActions(flushedActions, by);
        if (n.$tabAttr) {
          const [el, attr] = n.$tabAttr, before = el.getAttribute(attr);
          fresh(n);
          if (el.getAttribute(attr) !== before)
            el.$tabBy = el.$tabSeq === TabFlush ? (by ? addActions(el.$tabBy, by) : el.$tabBy) : ((el.$tabSeq = TabFlush), by ?? null);
        } else fresh(n);
      }
      UpdateActions = flushedActions ?? savedActions;
    } else {
      for (let i = 0; i < Queue.length; i++) if (!Queue[i].gone) fresh(Queue[i]);
    }
    if (Owned) {
      Queue = [];
      Owned.drain(() => {
        Flushing = false;
        flush();
        Flushing = true;
      });
    }
  } catch (e) {
    if (globalThis.__exactCommitTraps !== false) for (const n of Queue) n.by = null;
    Owned?.reset();
    PendingMounts?.reset();
    FocusQueue.length = 0;
    throw e;
  } finally {
    Queue = [];
    Flushing = false;
  }
  if (!Owned?.draining) PendingMounts?.drain();
}
/** Whether the flush will run an effect. An effect queued because a derive it reads might change runs only if that
 * derive did, and settlement marks the readers of each derive that changed: an effect not marked is due only while a
 * derive it reads has still to settle. */
const due = () => Queue.some(n => !n.gone && (n.s === DIRTY || n.src.some(s => s.fn && s.s !== CLEAN)));
function untracked(f) {
  const l = Listener;
  Listener = null;
  try {
    return f();
  } finally {
    Listener = l;
  }
}
/** A host fact a roster read depends on (`sharedFiles`' tokens, LLP 1133.024 D3): `get` tracked, `bump` in a commit
 * re-evaluates its readers. */
export function fact() {
  const o = Owner;
  Owner = null;
  const n = node(null, 0);
  Owner = o;
  return {
    get: () => read(n),
    bump() {
      n.v++;
      for (const o of n.obs) stale(o, DIRTY);
    },
  };
}
/** Sample a state initializer's inputs without subscribing the state to later changes. */
export function sampleInitializer(init) {
  const listener = Listener, sample = { src: [], obs: [], s: DIRTY };
  Listener = sample;
  try {
    return [init(), sample.src];
  } finally {
    Listener = listener;
    for (const n of sample.src) {
      n.obs.delete(sample);
      if (listener && !n.obs.has(listener)) {
        n.obs.add(listener);
        listener.src.push(n);
      }
    }
  }
}
export { sig, state, late, startLate } from './resources.js';
/** A string past MAX_STRING's UTF-8 bytes (runner `too_long`): one test, TextEncoder's U+FFFD for a lone surrogate
 * (LLP 1090 D6). */
const long = s =>
  typeof s === 'string' &&
  s.length > 22369621 &&
  (s.length > 67108864 || new TextEncoder().encode(s).length > 67108864);
const tooLong = name => new Refusal(`StringTooLong { name: ${JSON.stringify(name)} }`);
const Settle = new Set();
/** A derive: lazy, cached, equal results keep their object; settled at
 * every commit before the tree; its value conforms to its type. */
export function memo(fn, t, name) {
  // Against its last value, which conformed: an unchanged part is not checked again.
  const n = node(
    t
      ? last => {
          let v;
          try {
            v = fn();
          } catch (e) {
            if (name && e?.typeRefusal) e.message = `derive ${JSON.stringify(name)}: ${e.message}`;
            throw e;
          }
          if (!conforms(v, t, [0], last)) {
            const r = n.resource;
            const error = new Refusal(
              `${r ? `resource ${JSON.stringify(r.name)} (source ${JSON.stringify(r.source)})` : `derive${name ? ` ${JSON.stringify(name)}` : ''}`}: value does not conform to its type${r?.error ? `; source failed: ${r.error}` : ''}`,
            );
            if (!r && name) {
              const seen = new Set(),
                visit = s => {
                  if (seen.has(s)) return;
                  seen.add(s);
                  const upstream = s.resource;
                  if (upstream?.error)
                    error.message += `; read resource ${JSON.stringify(upstream.name)} (source ${JSON.stringify(upstream.source)}) failed: ${upstream.error}`;
                  for (const input of s.src) visit(input);
                };
              for (const input of n.src) visit(input);
            }
            error.typeRefusal = true;
            throw error;
          }
          return v;
        }
      : fn,
  );
  Settle.add(n);
  const g = () => read(n);
  g.n = n;
  return g;
}
/** A lazy cache of `fn`, run again only after something it read changed. Settlement does not pull it, so its errors
 * reach its reader: a binding probe's the tree update, a task's gate or key the commit's gate step (schedule.js). */
export function bindingMemo(fn) {
  const n = node(fn);
  return () => read(n);
}
/** A child derive's lazy per-instance cache (LLP 1017.000, #2783): evaluates on
 * read with its own budget, caches until an input changes, and never caches traps. */
export function childMemo(fn) {
  const n = node(fn);
  n.lazy = 1;
  return () => read(n);
}
export function effect(fn) {
  const n = node(fn, undefined, 1);
  if (Mask) n.m = Mask;
  fresh(n);
  return n;
}
/** A scope whose effects `dispose` ends, owned by `parent` (a region's
 * arms and rows belong to the region's scope, never to its effect, which
 * drops what it owns each time it reruns). With `deferMount`, mount hooks
 * wait until `mounted` runs after its fragment enters the document. */
function scope(f, parent = Owner, deferMount = false, detached = deferMount) {
  const o = Owner;
  Owner = parent;
  const n = node(null);
  if (TASK_REGIONS && deferMount) n.deferMount = true;
  if (detached) n.$u = 1;
  Owner = n;
  try {
    f();
  } catch (e) {
    dispose(n);
    throw e;
  } finally {
    Owner = o;
  }
  return n;
}
/** Nearest enclosing prepared scope not yet inserted into the document. */
function preparedScope(s = Owner) {
  for (; s; s = s.up) if (s.deferMount) return s;
  return null;
}
/** Run `f` once every enclosing prepared scope has been inserted into the document, or now when mounting live.
 * An optional `key` coalesces repeated pre-mount updates for the same binding to the latest callback. */
function onMount(f, key) {
  if (!TASK_REGIONS) return f();
  const s = preparedScope();
  if (!s) return f();
  const map = (s.mounts ??= new Map());
  const k = key ?? {};
  const prev = map.get(k);
  if (prev) {
    prev[0]?.mountRefs?.delete(prev);
    map.delete(k);
  }
  const item = globalThis.__exactCommitTraps !== false
    ? [Owner, f, s, k, Writes ? (Writes.actions ?? null) : UpdateActions]
    : [Owner, f, s, k];
  map.set(k, item);
  if (Owner) (Owner.mountRefs ??= new Set()).add(item);
}
export function ins(s) {
  if (!s?.$u) return;
  s.$u = 0;
  if (s.$tr) Link.ins?.(s);
}
/** Publish a prepared scope's mount hooks once its fragment is in the DOM (mount.js, document.js). Inside `flush()`
 * they wait until queued child effects have caught up, so a hook reads fresh state. */
export function mounted(s) {
  ins(s);
  if (!TASK_REGIONS || !s?.deferMount) return;
  s.deferMount = false;
  const q = s.mounts;
  s.mounts = null;
  if (!q?.size) return;
  const up = preparedScope(s.up);
  if (up) {
    const target = (up.mounts ??= new Map());
    for (const [k, item] of q) {
      if (item[0]?.gone) continue;
      const prev = target.get(k);
      if (prev) {
        prev[0]?.mountRefs?.delete(prev);
        target.delete(k);
      }
      item[2] = up;
      target.set(k, item);
    }
    return;
  }
  PendingMounts ??= mountQueue;
  for (const item of q.values()) PendingMounts.items.push(item);
  if (!Flushing) PendingMounts.drain();
}
function end(n) {
  dispose(n);
  const k = n.up?.kids;
  if (k) k.splice(k.indexOf(n), 1);
}
/** Leaving rows' scopes end, owner's kids filtered once; nothing unsubscribes from their own signals. */
export function endAll(rows) {
  let up = null;
  for (const r of rows.values())
    if (r.s) {
      r.item.n.dead = r.index.n.dead = 1;
      dispose(r.s);
      up = r.s.up;
    }
  if (up?.kids) up.kids = up.kids.filter(k => !k.gone);
}
// For loaded pieces (list.js): scopes, untracked reads, writes, the owner in
// force, and a count of what commits changed (an edge's no-op, runner/collection.rs).
export { scope, end, untracked, write, onEnd, onMount, preparedScope };
export const owner = () => Owner,
  rev = () => Rev,
  // Run `f` once this commit stands (each.js).
  stood = f => Out.push(f),
  restoring = () => Restoring,
  unasked = n => Unasked.push(n);
// `Why`: the step the last commit was refused in and the exception's own words, cut (`why`): a boot refusal's
// reason (`mount`); the journal keeps them whole.
export let Writes = null,
  Commands = [],
  Out = [],
  Landed = [],
  Sends = [],
  Refresh = [],
  Finishes = null,
  Poisoned = false,
  Refused = null,
  Why = '',
  Sched = null;
// What settles physical output on a page freeze (output.js): null unless the plan makes sounds, haptics or MIDI
let Output = null;
export const useOutput = o => { Output = o; };
// Locale slot comparison once per commit (strings.js): null unless the plan has strings tables.
let LocaleCommit = null;
export const useLocaleCommit = f => { LocaleCommit = f; };
// Persisted-slot write observation as a commit stands (persist.js): null unless the plan has persisted slots.
let PersistCommit = null;
export const usePersistCommit = f => { PersistCommit = f; };
// Cut by code point; a write's value or a source's error may be long, or private.
const why = (step, m, c = [...m]) =>
    `while ${step}: ${c.length > WHY_MAX ? `${c.slice(0, WHY_MAX).join('')}… (${c.length - WHY_MAX} more characters in the journal)` : m}`,
  WHY_MAX = 300;
/** Queued sends and gated tasks (schedule.js, LLP 1092), installed by a plan that declares them; the last commit's
 * refusal. */
export const useSchedule = s => { Sched = s; },
  refused = () => Refused;
// The runner's ring (JOURNAL_RING): `start` is the oldest line's index.
export const journal = Object.assign([], {
  start: 0,
  push(...l) {
    const over = Array.prototype.push.apply(this, l) - 4096;
    if (over > 0) this.start += this.splice(0, over).length;
    return this.length;
  },
});
export const say = line => journal.push(`t=${clock.now} ${line}`);
// A development build's resolved app id digest, as storage-environment.js's (host/web-js/build.mjs writes both).
export const DEVELOPMENT_STORE = null;
const Alerts = !globalThis.__exactProduction && DEVELOPMENT_STORE ? createAlerts(say, journal) : null;
/** An LLP 1142 D4 alert on the JS target: journal always, development console once the attempt stands. */
export const alert = Alerts ? Alerts.alert : say;
/** A resource failure alert: tracked on the resource while staging so a full buffer never drops a surviving failure. */
export const alertResource = Alerts ? Alerts.resource : null;
export const consoleAlert = Alerts ? Alerts.console : null;
let Quiet = 0;
export const setQuiet = Alerts ? level => { Quiet = level; } : null;
/** Stage development console alerts for a speculative adoption attempt; journal writes stay synchronous. */
export const stageConsole = Alerts ? Alerts.stage : null;
export class EvaluationTrap extends Refusal {}
let SilentPoison = 0, PoisonError = null, UpdateActions = null, Touched = null, ActionSeq = 0, TabFlush = 0;
export let CommitAlerted = false;
function withUpdateActions(actions, f) {
  const prev = UpdateActions;
  UpdateActions = actions ?? null;
  const r = f();
  UpdateActions = prev;
  return r;
}
const actionNames = a => (a ? ` (${a.map(x => x[0]).join(', ')})` : '');
const pushAction = (l, n, s) => {
  const k = n === '…' ? -1 : l.findIndex(x => x[0] === n);
  if (k >= 0) { if (s >= l[k][1]) return; l.splice(k, 1); }
  let i = 0;
  while (i < l.length && l[i][1] < s) i++;
  if (i < 4 && n !== '…') { l.splice(i, 0, [n, s]); if (l.length > 4) l.splice(4, l.length - 4, ['…', Infinity]); }
  else if (l.length === 4) l.push(['…', Infinity]);
};
const addActions = (a, b) => {
  if (!b?.length) return a;
  const l = a ? a.slice() : [];
  for (const x of b) pushAction(l, x[0], x[1]);
  return l;
};
const enterAction = name => { if (name) pushAction((Writes.actions ??= []), name, ++ActionSeq); };
function touch(n) {
  if (!Touched || Touched.has(n)) return;
  Touched.add(n);
  if (!n.effect && !Settle.has(n)) for (const o of n.obs) touch(o);
}
function refuseTrap(what, actions, e, quiet) {
  const line = `refused ${what}${actionNames(actions)}: ${e.message}`;
  say(line);
  if (Alerts && !quiet) {
    Alerts.print(line);
    return true;
  }
  return false;
}
export function poison(e) {
  if (Poisoned) return;
  Poisoned = true;
  PoisonError = e;
  FocusQueue.length = 0;
  Why = why('updating the tree', String(e));
  // An unwrapped trap has the runner's InstanceError form (LLP 1090 D6).
  const names = globalThis.__exactCommitTraps !== false && e instanceof EvaluationTrap ? actionNames(UpdateActions) : '';
  if (!globalThis.__exactProduction && DEVELOPMENT_STORE && !SilentPoison)
    alert(`poisoned${names}: ${e.pc != null ? `Instance(${e.message})` : e.message}`, e instanceof Refusal ? undefined : e);
  else {
    say(`poisoned${names}: ${e.pc != null ? `Instance(${e.message})` : e.message}`);
    if (!(e instanceof Refusal)) console.error(e);
  }
  Sched?.forget();
  Sh?.forgetInputs?.();
}
/** A write inside an action: collected, applied at commit. */
export function W(s, v) {
  Writes.push([s.n, v]);
  if (s.n === Assigned.n) Assigned.v = v;
}
// The router slot's last value written (router.js `assigned`).
export const Assigned = { n: null, v: undefined };
/** A host command inside an action: run after the commit. */
export function C(name, args) {
  Commands.push([name, args, Origin.cause(), bindEvent(name)]);
  Rev++;
}
/** `refresh r`: forced at this commit's settlement (merged, LLP 1054.000.000 D2). */
export function R(r, reasking = false) {
  Refresh.push([r.r ?? r, reasking]);
}
/** Pull every derive and resource in plan order: the settlement pass. */
function settle() {
  for (const n of Settle) if (!n.gone) fresh(n);
}
// Keep a document handoff's checkpoint still. Defer the whole reply or
// recommit, including what its caller does on refusal, under its own cause.
export function deferForReplacement(f) {
  if (Writes || !DEVELOPMENT_STORE) return false;
  const cause = Origin.current;
  return globalThis.__exactDevReplacement?.defer(() => (cause ? Origin.as(cause, f) : f())) ?? false;
}
/** One commit: `f` runs; its writes, sends and refreshes land; settlement
 * runs; a refusal anywhere up to here puts everything back and leaves the
 * tree untouched; then the tree updates, completion callbacks run, requests go out, commands run. With `presenceSnap`,
 * it plays no layout transition and ends those under way (presence-glue.js). */
const POISONED = 'the runner is poisoned; reload';
export function commit(f, what = 'commit', finished, presenceSnap = false, record = null) {
  const fail = (e, alerted = false) => {
    Refused = e;
    if (record) { record.error = e; if (Alerts) record.alerted = alerted; }
    if (Alerts) CommitAlerted = alerted;
    return false;
  };
  if (Restoring) {
    const m = 'cannot commit while restoring a refused commit';
    say(`refused ${what}: ${m}`);
    return fail(new Refusal(m));
  }
  if (Writes) {
    if (Writes.error) return fail(Writes.error);
    if (finished) Finishes.push(finished);
    try { return withEvent(null, null, () => untracked(f)); }
    catch (e) { Writes.error ??= e; return fail(Writes.error); }
  }
  const quiet = Alerts ? Quiet : 0;
  if (Alerts && Quiet) Quiet = 0;
  if (Poisoned) {
    say(`refused ${what}: ${POISONED}`);
    return fail(new Refusal(POISONED));
  }
  if (Alerts?.staging() && quiet !== 2) {
    return Alerts.unstage(() => {
      if (quiet) Quiet = quiet;
      try { return commit(f, what, finished, presenceSnap, record); }
      finally { Quiet = 0; }
    });
  }
  Probes?.capture();
  const attempt = (Writes = []);
  const touched = globalThis.__exactCommitTraps !== false ? new Set() : null;
  Commands = [];
  Out = [];
  Landed = [];
  Sends = [];
  Refresh = [];
  Finishes = finished ? [finished] : [];
  Refused = null;
  Why = '';
  let refused = null,
    refusalAlerted = false;
  for (const n of Unasked.splice(0)) if (!n.gone) stale(n, DIRTY);
  time();
  const was = Now.v,
    wasFrozen = Sounds.frozen === true,
    undo = [],
    saved = Resources.map(r => r.save()),
    held = Mut?.save(),
    store = STORE_WRITES ? Store.save() : null,
    queued = Sched?.save(),
    writes = Ov.save();
  const cause = Origin.cause();
  let sound, ok = true,
    // where a refusal stops it (`Why`)
    step = Booting ? 'building the view' : `running the ${what}`;
  return withEvent(KeyEvent, Propagating, () => {
  Origin.as(cause, () => {
    try {
      if (globalThis.__exactCommitTraps !== false) Touched = touched;
      let beforeLocale = LocaleCommit?.();
      try {
        untracked(f);
      } finally {
        setEvents(null, null);
      }
      if (Writes.error) throw Writes.error;
      tick();
      // A synchronous event dispatched while preparing a branch (PrepareTasks, Tabs.prepare) joins this commit; land
      // what it appends before arming tasks and sequences, bounded so a cycle refuses cleanly.
      let wi = 0, si = 0, ri = 0;
      for (let pass = 0; ; pass++) {
        step = 'landing its writes and sends';
        const wStart = wi, sStart = si;
        for (; wi < Writes.length; wi++) {
          const [n, v] = Writes[wi];
          if (n.t && !conforms(v, n.t))
            throw new Refusal(`a write does not conform to its slot's type: ${JSON.stringify(v)}`);
          if (n.name && long(v)) throw tooLong(n.name);
          undo.push([n, n.v, n.initializer]);
          if (n.initializer) n.initializer = undefined;
          write(n, v);
          if (n.m && !n.landing) n.m.forget(undo);
        }
        LocaleCommit?.(beforeLocale);
        beforeLocale = LocaleCommit?.();
        for (; si < Sends.length; si++) {
          const [m, source, args, own] = Sends[si];
          m.send(source, args, undo, own);
        }
        // an assignment beside a send wins
        for (let i = wStart; i < wi; i++) {
          const [n] = Writes[i];
          if (n.m && !n.landing)
            for (let j = sStart; j < si; j++)
              if (Sends[j][0] === n.m) { n.m.forget(undo); break; }
        }
        for (; ri < Refresh.length; ri++) {
          const [r, reasking] = Refresh[ri];
          r.force(undo, reasking);
        }
        // runner/src/runner/router.rs `change`
        if (RouterValid && !RouterValid()) throw new Refusal('invalid router value');
        step = 'settling its derives and resources';
        settle();
        if (Writes.error) throw Writes.error;
        // A store write re-asks only resources whose read secrets changed, until quiet.
        if (STORE_WRITES) {
          for (let k = 0; Store.dirty && k < 4; k++) {
            const changed = Store.changed;
            Store.changed = new Set();
            Store.dirty = false;
            for (const r of Resources) if (Store.isStale?.(r, changed)) r.revise(undo);
            settle();
            if (Writes.error) throw Writes.error;
          }
          Store.dirty = false;
          Store.changed.clear();
        }
        // gated tasks and sequences over the settled state, inside the rollback (LLP 1092 D8, LLP 1125 D2)
        step = 'arming its tasks and sequences';
        Tabs.prepare?.();
        if (Writes.error) throw Writes.error;
        if (Writes.length === wi && Sends.length === si && Refresh.length === ri) {
          Sched?.gates();
          sound = Sounds.gate?.();
          if (Writes.error) throw Writes.error;
          if (Writes.length === wi && Sends.length === si && Refresh.length === ri) break;
        }
        if (pass >= 16) throw new Refusal('nested commits did not settle');
      }
      if (globalThis.__exactCommitTraps !== false) Touched = null;
    } catch (e) {
      if (globalThis.__exactCommitTraps !== false) Touched = null;
      ok = false;
      for (const [n, v, initializer] of undo.reverse()) {
        if (initializer) n.initializer = initializer;
        write(n, v);
      }
      // nor its time: the clock's readers read as they did
      if (Now.v !== was) {
        Now.v = was;
        for (const o of Now.obs) stale(o, DIRTY);
      }
      // new list members end through their refusal callbacks (each.js)
      Resources.forEach((r, k) => k < saved.length && r.restore(saved[k]));
      if (held) Mut.restore(held);
      Sched?.restore(queued);
      Ov.restore(writes);
      if (STORE_WRITES) Store.restore(store);
      // what would have gone says so (ts-stream.js, ts-data.js)
      for (const go of Out) go.refused?.(e?.message ?? e);
      Out = [];
      Commands = [];
      Landed = [];
      Refused = refused = e;
      if (globalThis.__exactCommitTraps !== false && e instanceof EvaluationTrap) {
        refusalAlerted = refuseTrap(what, attempt.actions, e, quiet);
      } else if (!e?.deferBoot) say(`refused ${what}: ${e.message}`);
      // `String`: a TypeError's name too
      Why = why(step, e instanceof Refusal ? e.message : String(e));
      if (!(e instanceof Refusal)) console.error(e);
      Restoring = true;
      try {
        settle();
      } catch {
      } finally {
        Restoring = false;
      }
    }
  });
  if (globalThis.__exactCommitTraps !== false && ok && attempt.actions)
    for (const n of touched) if (n.effect) n.by = addActions(n.by, attempt.actions);
  const writesList = PersistCommit ? Writes : null,
    [out, cmds, landed, finishes] = [Out, Commands, Landed, Finishes],
    changed = Sched?.changed(queued);
  if (ok) Mut?.holdLanded(landed);
  Output?.made(cmds, cause);
  Writes = Finishes = null;
  unpark();
  if (ok) {
    if (PersistCommit) PersistCommit(writesList);
    if (TASK_REGIONS) PrepareTasks?.(); // retires the task preparations this commit superseded (mount.js)
    if (Sounds.frozen && Open.size) closeLetGo(inflight, say);
  }
  // What the commit would have sent and did not is refused, whatever stopped its tree update (a hook that threw, a
  // poisoned tree, a tail a view transition never ran): an answer's batches that wait for it too (ts-stream.js).
  // Publication can release input while a queued mutation still owns its command batch.
  let sent = 0, finishesDone = false, commandsSuspended = false, afterCommands;
  const finish = applied => {
    if (finishesDone) return;
    finishesDone = true;
    let firstErr, threw = false;
    for (const f of finishes) {
      try { f(applied, done => (afterCommands ??= []).push(done)); }
      catch (err) { if (!threw) { firstErr = err; threw = true; } else console.error(err); }
    }
    if (threw) throw firstErr;
  };
  const unrun = why => {
    let firstErr, threw = false;
    const safe = g => { try { g(); } catch (err) { if (!threw) { firstErr = err; threw = true; } else console.error(err); } };
    safe(() => finish(false));
    for (const done of afterCommands ?? []) safe(() => done(false));
    afterCommands = null;
    safe(() => Mut?.settleLanded(landed, false));
    safe(() => Output?.done(cmds));
    for (const go of out.splice(sent)) safe(() => go.refused?.(why));
    for (const follow of out.followUps ?? []) safe(() => follow.refused());
    for (const f of LetGo) safe(f);
    if (threw) throw firstErr;
  };
  const link = Nav?.holdLink();
  // Event commands ran above; the tree update is no event's, though one a view transition held may run inside another
  // event's dispatch.
  const tail = Object.assign(
    () => withEvent(null, null, () => {
      Output?.done(cmds);
      const wasPoisoned = Poisoned;
      try {
        const result = Origin.as(cause, () => (link ? Nav.withLink(link, update) : update()));
        if (result === false)
          return fail(refused ?? (!wasPoisoned && Poisoned && PoisonError ? PoisonError : new Refusal(POISONED)), Alerts && (refused ? refusalAlerted : !wasPoisoned && Poisoned && quiet !== 2));
        return result;
      } finally {
        if (!commandsSuspended) unrun('its tree update failed');
        if (globalThis.__exactRender) notifySettle();
      }
    }),
    { unrun: () => withEvent(null, null, () => unrun('its tree update never ran')) },
  );
  // the tree update; inside a view transition when it may hand on a shared element's name (LLP 1013.000 D7)
  const update = () => {
    if (Poisoned) {
      say(`refused ${what}: ${POISONED}`);
      return false;
    }
    for (const f of Before) f();
    // presence measures what it tracks, and what may gain the row, before the tree changes (LLP 1063); when the flush
    // will run no effect it writes nothing, and presence measures nothing (`still`)
    if (Pres) {
      const ops = Probes?.gains() ?? [], still = !due();
      const regions = !still && Queue.some(n => !n.gone && (n.$r || n.$listRows));
      Pres.before({ ops, still, presenceSnap }, Views, regions ? Probes?.departures?.() : undefined);
    }
    const prevActions = globalThis.__exactCommitTraps !== false ? UpdateActions : null;
    if (globalThis.__exactCommitTraps !== false) UpdateActions = attempt.actions ?? null;
    if (!globalThis.__exactProduction && DEVELOPMENT_STORE && quiet === 2) SilentPoison++;
    Publishing++;
    try {
      try {
        if (globalThis.__exactCommitTraps !== false) { Tabs.seq = ++TabFlush; Tabs.by ??= () => UpdateActions; }
        flush();
        if (!Poisoned) globalThis.__exactCommitTraps !== false ? Tabs.open?.(TabFlush, withUpdateActions) : Tabs.open?.();
        if (!Poisoned) Sched?.made();
      } catch (e) {
        Hooks.treeInPlace?.(true);
        poison(e);
        finish(false);
        return false;
      } finally {
        if (globalThis.__exactCommitTraps !== false) UpdateActions = prevActions;
        if (!globalThis.__exactProduction && DEVELOPMENT_STORE && quiet === 2) SilentPoison--;
      }
      // A nested commit inside a mount hook or tab open may have poisoned the runner
      // and caught its own error; abort before finishing or running outer commands.
      if (Poisoned) {
        Hooks.treeInPlace?.(true);
        finish(false);
        return false;
      }
      finish(ok);
      if (Poisoned) {
        settled(false);
        return false;
      }
      settled(true);
      globalThis.__exactHttpChanged?.();
      if (Poisoned) return false;
      if (!ok) {
        for (const f of LetGo) f();
        Sched?.scan(false);
      } else {
        clock.epoch++;
        if (STORE_WRITES) Store.persist();
        if (!globalThis.__exactProduction) for (const r of Resources) retainedAnswer(r, say);
        while (sent < out.length) out[sent++]();
        if (Open.size) closeLetGo(inflight, say);
        for (const f of LetGo) f();
        Mut?.settleLanded(landed, true, cause);
      }
    } finally {
      Publishing--;
    }
    if (!drainPublishedFocus() || !ok) return false;
    if (Output && Sounds.frozen === true && !wasFrozen) Output.freeze(cmds, sound);
    else Sounds.committed?.(sound);
    deliverEvents(cmds, command);
    const complete = afterCommands;
    afterCommands = null;
    const result = runCommands(cmds, globalThis.__exactCommitTraps !== false ? (...args) => {
      const actions = UpdateActions;
      UpdateActions = attempt.actions ?? null;
      try { command(...args); } finally { UpdateActions = actions; }
    } : command, applied => Origin.as(cause, () => {
      try { return applied && afterHostCommands(); }
      finally {
        try { for (const done of complete ?? []) done(applied && !Poisoned); }
        finally { if (commandsSuspended) unrun('its tree update failed'); }
      }
    }));
    commandsSuspended = result === null;
    return commandsSuspended || result;
  };
  const afterHostCommands = () => {
    if (!Output?.settled(cmds)) {
      Sounds.apply?.(cmds);
      Sounds.midiApply?.(cmds);
    }
    Sounds.stood?.(sound);
    // after its focus commands, as the wasm host (focus.js); then the focus follows the route (input-glue.js;
    // LLP 1115.000 D4.2)
    if (!Booting) {
      autofocus();
      Input?.arrive();
    }
    Sched?.scan(true, Sched?.changed(queued) ?? changed); // a free queue's waiting send is due (LLP 1092 D3)
    // The next answer can be synchronous. Dispatch this answer's storage
    // requests first so SQLite receives its writes in answer order.
    const followUps = out.followUps;
    if (followUps) {
      out.followUps = null;
      for (const follow of followUps) follow();
    }
    return true;
  };
  // a Back or Forward is mirrored to the history first, and one the browser animated cuts (router.js `traversal`)
  const deferred = Sh && ok && !Traversal?.();
  if (!deferred) return tail();
  Output?.hold(cmds);
  const committed = Sh.commit(
    tail,
    Queue,
    inflight,
    After,
    cmds.some(c => c[0] === 'startViewTransition'),
    cmds.filter(c => c[0] === 'scrollIntoView').map(c => (c[1]?.[5] != null ? '*' : c[1]?.[0])),
  );
  if (!Poisoned) {
    deliverEvents(cmds, command);
    if (Output && Sounds.frozen === true && !wasFrozen) Output.freeze(cmds, sound);
    else Sounds.committed?.(sound);
  }
  return committed;
  });
}
/** A commit made again after a write ended or the source became ready (the runner's `commit_again`). Refused while
 * reads are owed (a reconciling ask), they fail, keeping what they show, before a commit publishes it; a refusal of
 * that leaves nothing owed. */
export function recommit(f, what, reader) {
  if (deferForReplacement(() => recommit(f, what, reader))) return;
  const outcome = {};
  const done = commit(f, what, undefined, false, outcome),
    owed = done === false ? Resources.filter(r => r.reconciling || r === reader) : [],
    why = outcome.error?.message ?? outcome.error;
  if (owed.length) {
    for (const r of owed) r.giveUp(`the commit that asked it again was refused: ${why}`, outcome.alerted);
    commit(() => {}, 'the reads a refused commit owed');
  }
  return done;
}
/** What runs after each commit's tree update (a loaded piece's publication), before it (the text flow piece puts
 * flowed paragraphs back), and as the clock moves: before each timer or `then` fires, and where an advance lands. */
/** Whether an element's geometry/scroll/visibility report is being delivered (`observers.js`, `events.js`), which a
 * geometry fact's chain reads (`facts.js`). `own` holds elements whose box/scroll moved during a geometry correction;
 * `ownScroll` holds scroll event targets whose offset or range a geometry correction moved. */
const reportWatches = new WeakMap();
export const Reporting = {
  now: null,
  watched: new Set(),
  own: new Set(),
  ownScroll: new Set(),
  trackingScroll: false,
  watch(e) {
    if (!e) return;
    const n = (reportWatches.get(e) ?? 0) + 1;
    reportWatches.set(e, n);
    if (n === 1) this.watched.add(e);
  },
  unwatch(e) {
    if (!e) return;
    const n = (reportWatches.get(e) ?? 0) - 1;
    if (n <= 0) { reportWatches.delete(e); this.watched.delete(e); }
    else reportWatches.set(e, n);
  },
};
function markOwnScroll(e) {
  if (!Reporting.trackingScroll || !e) return;
  Reporting.ownScroll.add(e);
  if (Reporting.watched.has(e)) Reporting.own.add(e);
  if (e === globalThis.document?.scrollingElement) {
    Reporting.ownScroll.add(globalThis);
    Reporting.ownScroll.add(globalThis.document);
  }
}
export const After = [],
  Before = [],
  Clocked = [],
  LetGo = [];
export const clipPrecedence = () => installClipPrecedence(Before, After);
/** Authored scroll offsets (`scrollTop`, `scrollLeft`), set once the commit's tree is in place, as the web host's
 * `pendingScrolls` (a virtualized list builds the rows there first: `$jump`, list.js); and a select's committed
 * `$value` once written or its options change, as glue.js `settleValue` (a reader's pick stands until its action). */
export const Scrolls = new Map(),
  Selects = new Set();
/** What a commit does once its tree is in place: authored scrolls, then the
 * loaded pieces' publications (also after a list's report, list.js). */
export function settled(inCommit) {
  // First, before any read here: what a list kept through its update goes (list.js `hold`)
  Hooks.treeInPlace?.();
  Portals?.place();
  Hooks.documentScroll?.mark();
  drain();
  Paint?.flush();
  Present?.();
  for (const f of After) f();
  globalThis.exact?.documents?.refreshDrag?.();
  // a list's own mounts (list.js); a commit's scan follows its commands
  if (!inCommit && !Booting) autofocus();
}
// `Restoring`: a refused commit's settle over what it put back, which asks nothing. `Unasked`: the resources that
// settle read, and the lists whose elements the refusal took away, which the next commit reads again as it starts: one
// the refused commit was the first to read has nothing put back that answers its arguments. The boot's own offsets
// (`Booting`, mount.js) are no reader's scroll (the web host hears none: its input opens after them): `scroll` skips one
export let Restoring = false;
const Unasked = [];
export function drain() {
  for (const [e, o] of Scrolls)
    for (const name in o) {
      const at = o[name];
      if (e[name] !== at) globalThis.exact?.fragment?.cancel(false);
      if (e.$jump) e.$jump(name, at);
      else if (e[name] !== at) {
        if (
          Booting &&
          (at < 0 ||
            Math.min(at, name === 'scrollTop' ? e.scrollHeight - e.clientHeight : e.scrollWidth - e.clientWidth) !==
              e[name])
        )
          // only an offset that moves fires
          e.$bootScroll = e.$bootScrollEnd = true;
        if (clock.agent && e.style.scrollBehavior === 'smooth')
          e.scrollTo({ [name === 'scrollTop' ? 'top' : 'left']: at, behavior: 'instant' });
        else e[name] = at;
        markOwnScroll(e);
      }
    }
  // Options compare as nodes and values: a branch that replaces them with equal values still resets the pick.
  // Reapply an equal value too: the render DOM must mark the first option selected explicitly.
  Scrolls.clear();
  for (const e of Selects)
    if (!e.isConnected) Selects.delete(e);
    else {
      const o = [...e.options],
        v = o.map(x => x.value);
      if (e.$set || o.length !== e.$options?.length || o.some((x, i) => x !== e.$options[i] || v[i] !== e.$values[i])) {
        e.$set = false;
        e.$options = o;
        e.$values = v;
        e.value = e.$value;
      }
    }
}
// @ref LLP 1038 §3, D7 — a Back or Forward (`withTraversal`) reaches only its own action's `go` (`Answering`, router.js `x_go`)
let Given = null;
export let Answering = null;
export const Delivered = new WeakMap();
export function withTraversal(t, f) { const prev = Given; Given = t; try { return f(); } finally { Given = prev; } }
/** An action: each call is one commit. Its arguments conform to its parameters' types (`types`, after `skip` leading
 * arguments: a row action's row), each then within MAX_STRING when `names` names it a string's, or it is refused before
 * its body runs, as the runner's ArgumentType and StringTooLong. `.t(f)` is a handler whose arguments `f` makes inside
 * the commit (a trap refuses it, LLP 1090 D1), then the event's; on a poisoned runner `f` still runs first, as the
 * runner evaluates them before its poisoned check. */
export function act(fn, types, skip = 0, names, name) {
  const go = (a, t) => {
    for (let i = 0; types && i < types.length; i++) {
      if (!conforms(a[i + skip], types[i]))
        throw new Refusal(`argument ${i + 1} does not conform to its parameter's type`);
      if (names?.[i] && long(a[i + skip])) throw tooLong(names[i]);
    }
    Answering = t;
    try { fn(...a); } finally { Answering = null; }
    if (t) for (const [n, v] of Writes) if (n === Assigned.n) Delivered.set(v, t);
  };
  const call = (args, t) => commit(globalThis.__exactCommitTraps !== false ? () => { enterAction(name); go(args(), t); } : () => go(args(), t), 'action');
  const run = (again, body) => {
    const t = Given; Given = null;
    if (deferForReplacement(() => withTraversal(t, again))) { if (t) t.held = true; return true; }
    try { return body(t); } finally { if (t?.held) t.ran(); }
  };
  const a = (...x) => run(() => a(...x), t => call(() => x, t));
  a.t = f => function action(...v) {
    return run(() => action(...v), t => {
      if (Poisoned)
        try { f(); } catch (e) {
          if (globalThis.__exactCommitTraps !== false && e instanceof EvaluationTrap) {
            if (!globalThis.__exactProduction && DEVELOPMENT_STORE) CommitAlerted = true;
            refuseTrap('action', name ? [[name, 0]] : null, e, false);
            return false;
          }
          if (!globalThis.__exactProduction && DEVELOPMENT_STORE) CommitAlerted = false;
          say(`refused action: ${e.message}`);
          return false;
        }
      return call(() => [...f(), ...v], t);
    });
  };
  return a;
}
/** The emitter registers actions in table order, skipping the `!` of one it dropped; one declared outside the entry
 * (a lazy module's) names its `row`, which the order then skips, and is marked `^` so the order skips it before then. A release build's bodies carry no trap label: one
 * marked `*` is labelled here by `label` (budget.js `$E`), a component's (`#`) by its row in place of its owner
 * (actions.rs). */
export function namedActions(table, label) {
  const names = table.split(' ');
  let i = 0;
  return (fn, types, skip, labels, row) => {
    if (row === undefined) while (i < names.length && (names[i] === '!' || names[i][0] === '^')) i++;
    const k = row ?? i++;
    if (!(k < names.length) || names[k] === '!') throw new Error(`namedActions: row ${k} is ${k < names.length ? 'taken' : 'past the table'}`);
    const [, name, owned, trapping] = /^\^?([^#*]*)(#?)(\*?)$/.exec(names[k]);
    names[k] = '!';
    const said = `action ${JSON.stringify(owned ? name + '#' + k : name)}`;
    const body = trapping ? (...a) => { try { fn(...a); } catch (x) { label(x, said, 0); } } : fn;
    return act(body, types, skip, labels, name);
  };
}
const STORE_WRITES = true;
const LISTS = false, SCROLL_COMMANDS = true, FULLSCREEN_COMMAND = false;
/** The host commands, by name; a loaded piece adds its own (list.js `scrollIntoView`). */
export const Hosts = {
  ...(FULLSCREEN_COMMAND && {
    // media.js's where a plan has media; bare `requestFullscreen()` asks for document full screen (LLP 1069.010).
    requestFullscreen: id => {
      if (id !== undefined) return Media ? Media.requestFullscreen(id) : say(`requestFullscreen: refused: no video with id "${id}"`);
      const root = globalThis.document?.documentElement;
      if (!root?.requestFullscreen) return say('requestFullscreen refused: fullscreen API is unavailable');
      if (document.fullscreenElement === root) return;
      try { root.requestFullscreen()?.catch?.(e => say(`requestFullscreen refused: ${e?.name ?? e}`)); }
      catch (e) { say(`requestFullscreen refused: ${e?.name ?? e}`); }
    },
  }),
  ...(SCROLL_COMMANDS && {
    scrollIntoView: (id, block, inline, behavior, ...row) => {
      if (LISTS && row.length === 3) return revealRow(Link.revealRows, poison, id, block, inline, behavior, ...row);
      const e = liveById(id);
      if (e) {
        if (Reporting.trackingScroll) {
          for (let p = e; p; p = p.parentElement) markOwnScroll(p);
          markOwnScroll(globalThis.document?.scrollingElement);
        }
        e.scrollIntoView({ block: block ?? 'start', inline: inline ?? 'nearest', behavior: behavior ?? 'auto' });
      }
      else say(`scrollIntoView "${id}" refused: no live node with that id`);
    },
    // LLP 1101.004 R3, LLP 1010: document viewport (x, y) or named scroll container (id, x, y).
    scrollBy: (id, x, y) => {
      if (y === undefined) {
        if (Reporting.trackingScroll) markOwnScroll(globalThis.document?.scrollingElement ?? globalThis);
        return globalThis.scrollBy?.(id, x);
      }
      const e = liveById(id);
      if (e) {
        markOwnScroll(e);
        e.scrollBy(x, y);
      }
      else say(`scrollBy "${id}" refused: no live node with that id`);
    },
  }),
};
// commands.js's, each by name as the compiled plan imported it for an action that names it (emit.rs, LLP 1047.002 D1):
// a factory over the journal and whether the agent drives the page; one no action names is never linked
export function useCommands(table) {
  for (const name in table) Hosts[name] = table[name](say, () => agentMode());
}
// The voice table's and the MIDI queue's commands (LLP 1096 D5, LLP 1125 D7): the runtime's own, never a host's;
// sounds.js and midi.js apply a commit's once it stood, and transport.js reads the sequences in the gate step and plays
// them once it stood (LLP 1125 D2).
export const Sounds = {
  apply: null,
  own: new Set(['playSound', 'playSounds', 'stopSounds', 'setSounds', 'sendMIDI', 'requestMIDIAccess']),
  gate: null,
  committed: null,
  stood: null,
  seq: null,
  midi: null,
  midiApply: null,
  settling: false,
  beatAt: null,
};
function command(name, args, from) {
  const f = Hosts[name], cause = Origin.from(from);
  say(`command ${name}`);
  if (Sounds.own.has(name)) return;
  if (Origin.refused?.(name, cause, args)) return;
  if (!f) { say(`refused: ${name} is not a command this runtime carries`); return; }
  Hooks.adoptCommand?.(name, args);
  Origin.as(cause, () => (f.cause ? f(cause, ...args) : f.origin ? f(cause.origin, ...args) : f(...args)));
}
// `performanceNow()` is elapsed time: the driver's clock under the agent and in a render, else the
// page's since it started; a timer commits at its due time. A reader of `performanceNow()` is
// re-evaluated at each commit made at a later time, as the runner marks the clock read dirty
// (instance/deps.rs), and never by the clock moving alone. Not a write: no commit counts it as a change.
export const Now = node(null, 0);
export function tick() {
  if (Now.v !== clock.now) {
    Now.v = clock.now;
    for (const o of Now.obs) stale(o, DIRTY);
  }
}
// The runtime's objects for lazy chunks (rt-link.js).
Object.assign(Link, {
  ...(globalThis.__exactRender && { renderHttp }),
  clock,
  commit,
  journal,
  drive,
  poisoned: () => Poisoned,
  untracked,
  LetGo,
});
const wireTimers = () => {
  Link.advance ??= advance;
  Link.wall ??= () => performance.now() - start;
  Link.nextMutation ??= () => mutationDue()[1];
  Link.fireTimer ??= t => fire(t.cause ? () => Origin.as(t.cause, t.action) : t.action);
  Link.pauseTimers ??= pauseTimers;
  Link.busy ??= () => !!Writes;
};
if (!globalThis.__exactProduction) wireTimers();
/** The app's data sources (LLP 1016). `answer(source, args, store)` gives `{v}` now, `{req}` (an HTTP request the host
 * runs, then `parse`s), a Promise (an executor-local continuation: TypeScript), or `null` while the source is not
 * ready; `ready(f)` calls `f` once it is. `uploads`: the uploads asked, none until ts-data.js installs uploads.js's
 * `ledger` (LLP 1016.000 D10). */
export const data = {
  answer: () => null,
  parse: null,
  q: [],
  ready: f => data.q.push(f),
  uploads: { at() {}, ends: (r, t, ...c) => c, kept: r => r.value },
};
/** The page's `localStorage` keys of a kind: "exact.<kind>.<name>", or in a development build
 * "exact.<kind>.@<digest>/<name>", its app's own on the origin the dev server's apps share (LLP 1116.004 D8).
 * The durable store's kind is "secret" (LLP 1018). */
export const Kept = kind => `exact.${kind}.${DEVELOPMENT_STORE ? `@${DEVELOPMENT_STORE}/` : ''}`;
// Release builds bind the same prefixes for persisted state, kept scheme, kept locale, and kept secrets.
const RELEASE_STATE = "exact.app/com.example.norn-studio-cea025/state.";
const RELEASE_SECRET = "exact.app/com.example.norn-studio-cea025/secret.";
export const statePrefix = () => RELEASE_STATE ?? Kept("state");
export const secretPrefix = () => RELEASE_SECRET ?? Kept("secret");
export const Store = STORE_WRITES ? {
  map: new Map(),
  writes: [],
  pending: new Map(),
  dirty: false,
  rev: 0,
  changedAt: new Map(),
  changed: new Set(),
  get(k) {
    return globalThis.__exactRender ? undefined : this.map.get(k);
  },
  // Outside a render, keeping what is already kept is no write, as the runner's `Store::set`.
  // `wrote`: the cause of the answer that writes, from its store facade (admission.js `createSecretFacade`); null
  // where no answer can be named. `writer`: the answer's internal `call` object so its own write does not re-ask it.
  set(k, v, wrote = null, writer = null) {
    if (globalThis.__exactRender) throw new Error("a render's store is empty and refuses writes"); // LLP 1048.000 D9
    const same = v == null ? !this.map.has(k) : this.map.get(k) === v;
    if (v != null && same) return;
    if (!same) this.leased?.get(k)?.(); // a lease's write arms its recovery (storage-environment.js `exclusiveSecret`)
    if (v == null) this.map.delete(k);
    else this.map.set(k, v);
    this.writes.push([k, v]);
    if (same) {
      if (!Writes) queueMicrotask(() => Store.persist());
      return;
    }
    this.changedAt.set(k, ++this.rev);
    if (Writes) {
      this.dirty = true;
      this.changed.add(k);
    }
    Rev++;
    if (!Writes) (this.onWrite ? this.onWrite(k, wrote, writer) : queueMicrotask(() => Store.persist()));
  }, // kept now, whatever that commit's settlement does; the commit asks readers of changed secrets again
  save() {
    return [new Map(this.map), this.writes.length, this.rev, new Map(this.changedAt)];
  },
  restore([m, n, rev = 0, changedAt]) {
    this.map = m;
    this.writes.length = n;
    this.rev = rev;
    this.changedAt = changedAt ?? new Map();
    this.dirty = false;
    this.changed.clear();
  },
  // Kept across visits by store.js, which a plan whose data module reads or writes the store links; without one,
  // nothing writes it and there is nothing to load.
  persist() {},
  load() {},
  /** Another tab's write of key `k` (`v`, or null removed): taken, unless this tab's own write of it is owed, and the
   * readers of `k` asked again, as after a write outside a commit (the runner's `store_changed`). */
  peer(k, v) {
    if (this.pending.has(k) || this.writes.some(w => w[0] === k) || (this.map.get(k) ?? null) === v) return;
    if (v == null) this.map.delete(k);
    else this.map.set(k, v);
    this.changedAt.set(k, ++this.rev);
    Rev++;
    this.onPeer?.(k);
  },
} : { map: new Map(), writes: [], rev: 0, get: () => undefined, persist() {}, load() {} };
// A release build's DEVELOPMENT_STORE is null: it inspects nothing, and its bundle drops the inspection's code.
export const Inspections = DEVELOPMENT_STORE ? resourceInspection(true, () => clock.now) : null;
// Each new request can interrupt an agent clock jump so its reply lands before the next timer.
// A queued style refresh runs at the browser's microtask checkpoint without interrupting the jump.
export const inflight = globalThis.__exactRender ? createInflight() : { n: 0 };
// A development build's only: the dev page's hold asks for it so, as a bundled page serves no rt.js; not on `exact`,
// which says the runtime is up.
if (DEVELOPMENT_STORE) globalThis.__exactPressFeedback = pressFeedback;
export { gridValue } from './grid.js';
export { Pc } from './lower.js';
export { svgTransform, svgGeometry } from './svg-transform.js';
export { ds, x_querySelectorAll } from './dataset.js';
export { ht } from './hatches.js';
export { pf } from './perf.js';
export { onResize, onIntersect } from './observers.js';
export { decorationRecord, atomFacesRecord } from './shape.js';
// ---------------------------------------------------------------- the roster (runner/src/stdlib.rs)
export * from './roster.js'; // the roster's pure entries
// the router (LLP 1038), its own file
export * from './router.js';
export { queues, gated, ownedTasks } from './schedule.js'; // queued sends and gated tasks (LLP 1092), their own file
import { timerWaits as installTimerWaits } from './timer-waits.js';
export const timerWaits = () => (wireTimers(), installTimerWaits());
export { resEach, owned, own, ownedMut, ownMut, keptOwned, rowPath } from './each.js';
