// A TypeScript data source on the JS runtime (LLP 1027): the app's own
// `app.ts`, bundled with the page, runs in the browser — the executor on
// the web anyway (D6). Values cross by the plan's types: the runtime's
// records are arrays, the module's are objects by field name. The store
// keeps keys as the web host does (LLP 1069.005 D1b: the pair itself in
// IndexedDB under a handle the store holds; its code is fetched on first
// use); `openAuthSession` is auth.js.
// The runtime's bindings load before the app's module and what it imports, so ts-fetch.js takes the page's own
// functions before any app code runs.
import { activeCall, answering, dropTimers, files as bodyFiles, letGo, mapperRefusal, onRaw, Promise as AnswerPromise, SOCKET_AND_FETCH, useFetch } from './ts-fetch.js';
// The sources' `fetch`: ts-fetch.js's, or ts-fetch-refused.js's where no source holds a network grant (the build names it).
import { fetch as sourceFetch } from "./ts-fetch-live.js";
import * as source from "/home/dev/.cache/agent-scratch/exact-newest/o2k/.gen/typescript/app.ts";
import { createSecretFacade, hasGrant, inOverlay, overlaying, setAppGrantSet } from './admission.js';
import { tsGrantSet } from './admission-data.js';
import { sourceTypes } from './names.js';
// The runtime's objects, as a chunk loaded lazily takes them (rt-link.js): rt.js puts them there, and ts-link.js what
// only this module reads (LLP 1047.003 D6).
import { rt } from './rt-link.js';
import { failureCode, failureReason, Shaped } from './shape.js';
// What uploads a resource asks (uploads.js); with ts-fetch-refused.js no source can upload, and the build links none.
import { data as runtime } from './rt.js'; const ledger = runtime.uploads, requestKey = () => undefined;
import { coversPath, knownFolderPath } from './grant-admission.js';
import { loadOnce } from './load-once.js';

const moduleLoads = {};

useFetch(sourceFetch);
// The app's id is app.json's, which the build writes here; app.ts need not export one.
const appId = "com.example.norn-studio-cea025";
// Work an answer awaits that is no held fetch, counted on its answer (ts-fetch.js `answering.ordinary`, LLP 1016.000 D9).
const ordinary = start => (answering.ordinary ?? (f => f()))(start);

// Values cross by the plan's types (`named` into the module's objects,
// `arrays` back into the runtime's arrays), with each type's converters made
// once. `arrays` converts against the last answer its target was given: a
// record or list that converts to what it did is that array itself, so the
// runtime compares and shape-checks an unchanged row as an identity (the Rust
// runner keeps an equal answer's old object and re-checks only the list items
// that are new, runner/src/conform.rs). A frozen data tree keeps its converted
// value when paging moves it to a different array index.
const same = (a, b) => a === b ? a !== 0 || 1 / a === 1 / b : a !== a && b !== b;
const LEAF = [v => v == null ? null : v, v => v == null ? null : v, true];
const made = new WeakMap();
const frozenTrees = new WeakSet();
function converters(t) {
  if (!t || typeof t === 'string') return LEAF;
  let c = made.get(t);
  if (c) return c;
  c = [];
  made.set(t, c);
  if (Array.isArray(t)) {
    // A type may name itself: its converters are read when called.
    const sub = converters(t[1]), leaf = sub[2] === true, named = v => sub[0](v), arrays = (v, o) => sub[1](v, o);
    if (t[0] === '?') { c[0] = named; c[1] = arrays; return c; }
    c[0] = v => v == null ? null : v.map(x => named(x));
    // An item is matched by its index even when the list grew or shrank.
    c[1] = (v, o) => {
      if (v == null) return null;
      if (!Array.isArray(v)) return v.map(x => arrays(x));
      const n = v.length, was = Array.isArray(o) ? o : null;
      let out = was && was.length === n ? null : [];
      for (let i = 0; i < n; i++) {
        const x = leaf ? (v[i] == null ? null : v[i]) : arrays(v[i], was?.[i]);
        if (out) out.push(x); else if (!same(x, o[i])) { out = o.slice(0, i); out.push(x); }
      }
      return out ?? o;
    };
    return cacheFrozenConversion(c);
  }
  const k = Object.keys(t), n = k.length, subs = k.map(f => converters(t[f]));
  const leaves = subs.map(s => s[2] === true);
  c[0] = k.includes('__proto__')
    ? v => v == null ? null : Object.fromEntries(k.map((f, i) => [f, subs[i][0](v[i])]))
    : v => {
      if (v == null) return null;
      const out = {};
      for (let i = 0; i < n; i++) out[k[i]] = leaves[i] ? (v[i] == null ? null : v[i]) : subs[i][0](v[i]);
      return out;
    };
  c[1] = (v, o) => {
    if (v == null) return null;
    const was = Array.isArray(o) ? o : null;
    let out = was && was.length === n ? null : [];
    for (let i = 0; i < n; i++) {
      const y = v[k[i]], x = leaves[i] ? (y == null ? null : y) : subs[i][1](y, was?.[i]);
      if (out) out.push(x); else if (!same(x, o[i])) { out = o.slice(0, i); out.push(x); }
    }
    return out ?? o;
  };
  return cacheFrozenConversion(c);
}
function cacheFrozenConversion(converter) {
  const convert = converter[1], converted = new WeakMap();
  converter[1] = (value, previous) => {
    if (value === null || typeof value !== 'object' || !isFrozenData(value)) {
      return convert(value, previous);
    }
    if (converted.has(value)) { return converted.get(value); }
    const result = convert(value, previous);
    converted.set(value, result);
    return result;
  };
  return converter;
}
// Recheck prototypes because freezing data leaves inherited serialization mutable
function isFrozenData(value) {
  if (Object.hasOwn(Object.prototype, 'toJSON') || Object.hasOwn(Array.prototype, 'toJSON')
      || Object.getPrototypeOf(Array.prototype) !== Object.prototype) {
    return false;
  }
  return isFrozenTree(value, new WeakSet());
}
function isFrozenTree(value, visiting) {
  if (value === null || typeof value !== 'object') { return typeof value !== 'function'; }
  if (frozenTrees.has(value)) { return true; }
  const prototype = Object.getPrototypeOf(value);
  if (!Object.isFrozen(value) || (prototype !== null && prototype !== Object.prototype && prototype !== Array.prototype)
      || visiting.has(value)) {
    return false;
  }
  const descriptors = Object.getOwnPropertyDescriptors(value);
  // Reject holes because frozen arrays can still read mutable inherited elements
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      if (!Object.hasOwn(descriptors, i)) { return false; }
    }
  }
  visiting.add(value);
  try {
    for (const descriptor of Object.values(descriptors)) {
      if (!Object.hasOwn(descriptor, 'value') || !isFrozenTree(descriptor.value, visiting)) { return false; }
    }
  } finally { visiting.delete(value); }
  frozenTrees.add(value);
  return true;
}
// An answer is checked as Hermes checks it (js/value's `decode_tree`, over
// the prelude's `JSON.stringify`): each declared field present, none
// undeclared, each value of its declared kind, with Hermes's message, so a
// reply a device refuses fails the web loop too (ledger F11: a spread left
// an internal field in a nested record, accepted here, refused on macOS).
const kind = v => v === null ? 'null' : typeof v === 'boolean' ? 'a bool' : typeof v === 'number' ? 'a number'
  : typeof v === 'string' ? 'a string' : Array.isArray(v) ? 'an array' : 'an object';
const describe = t => typeof t === 'string' ? { n: 'a number', b: 'a bool', s: 'a string' }[t] ?? 'null'
  : Array.isArray(t) ? t[0] === '?' ? `null or ${describe(t[1])}` : 'an array' : 'an object';
const omitted = x => x === undefined || typeof x === 'function' || typeof x === 'symbol';
const enumerable = Object.prototype.propertyIsEnumerable, tag = Object.prototype.toString;
// A wrapper's own value, read as JSON reads it (ECMA-262 SerializeJSONProperty step 4).
const BOXES = [['[object Number]', Number.prototype.valueOf, Number], ['[object String]', String.prototype.valueOf, String],
  ['[object Boolean]', Boolean.prototype.valueOf, b => Boolean.prototype.valueOf.call(b)]];
function unboxed(v) {
  const name = tag.call(v);
  for (const [n, slot, read] of BOXES) {
    if (name !== n) continue;
    try { slot.call(v); } catch { return v; } // a tag alone does not make a wrapper
    return read(v);
  }
  return v;
}
// What `JSON.stringify` writes for `v` under `key` (a name, or an array's index): its `toJSON`'s value,
// a wrapper's primitive, null for a non-finite number, 0 for -0, and undefined for what it leaves out.
function json(v, key) {
  if ((v !== null && typeof v === 'object') || typeof v === 'bigint') {
    if (typeof v.toJSON === 'function') v = v.toJSON(String(key));
    if (v !== null && typeof v === 'object' && Object.getPrototypeOf(v) !== Object.prototype && !Array.isArray(v)) v = unboxed(v);
  }
  if (typeof v === 'number') return isFinite(v) ? v + 0 : null;
  return omitted(v) ? undefined : v;
}
// `v`, already as JSON writes it, checked against `t`, with each part as JSON writes it: a part that JSON
// leaves as it is stays the same object, so an unchanged or frozen tree converts as an identity. OUT, with
// the reason in `fault`, when it does not conform.
const OUT = Symbol('outside');
let fault = '';
const refuse = e => { fault = e; return OUT; };
function written(v, t) {
  if (typeof t === 'string') {
    const ok = t === 'n' ? typeof v === 'number' : t === 'b' ? typeof v === 'boolean' : t === 's' ? typeof v === 'string' : v === null;
    return ok ? v : refuse(`expected ${describe(t)}, got ${kind(v)}`);
  }
  if (Array.isArray(t) && t[0] === '?') return v === null ? null : written(v, t[1]);
  if (Array.isArray(t)) {
    if (!Array.isArray(v)) return refuse(`expected an array, got ${kind(v)}`);
    let out = null;
    for (let i = 0; i < v.length; i++) {
      const x = v[i], w = written(json(x, i) ?? null, t[1]);
      if (w === OUT) return OUT;
      if (out) out.push(w); else if (!same(w, x)) { out = v.slice(0, i); out.push(w); }
    }
    return out ?? v;
  }
  if (v === null || typeof v !== 'object' || Array.isArray(v)) return refuse(`expected an object, got ${kind(v)}`);
  let out = null;
  for (const f in t) {
    const x = enumerable.call(v, f) ? v[f] : undefined, j = json(x, f);
    if (j === undefined) return refuse(`field \`${f}\` is missing`);
    const w = written(j, t[f]);
    if (w === OUT) return refuse(`field \`${f}\`: ${fault}`);
    if (!out && !same(w, x)) {
      // Null-prototype, so a field named `__proto__` is a field.
      out = Object.create(null);
      for (const g in t) { if (g === f) break; out[g] = v[g]; }
    }
    if (out) out[f] = w;
  }
  let extra = null;
  for (const key of Object.keys(v)) if (!Object.hasOwn(t, key) && json(v[key], key) !== undefined && (extra === null || key < extra)) extra = key;
  return extra === null ? out ?? v : refuse(`field \`${extra}\` is not in the shape`);
}
// The answer as a native host receives it, the text `JSON.stringify` writes (js/src/binary.js), checked as
// js/value's `decode_tree` checks it. Revalidate every answer: freezing a proxy does not freeze its serialization behavior.
const checked = (name, v, t) => {
  const w = written(json(v, '') ?? null, t);
  if (w === OUT) throw Object.assign(new Error(`\`${name}\` answered outside its shape: ${fault}`), { kind: 'Unavailable', [Shaped]: true });
  return w;
};
export const named = (v, t) => converters(t)[0](v);
const arrays = (v, t, o) => converters(t)[1](v, o);
const answered = new Map(); // target -> the arrays last made for it
const conv = (v, t, target) => { const a = arrays(v, t, answered.get(target)); answered.set(target, a); return a; };
// The app's page module as a source sees it (`native`, LLP 1067 D5), where
// the app has one: `later` goes to the module artifact's `later` (native.js,
// loaded after first paint); the web has no synchronous `call`; `watch`
// re-asks the resources whose current answers watch the topic when the
// module announces it (LLP 1016.002): an answer's topics are its call's
// `watches`, which rt.js keeps on the resource it asked for.
let watching = null, load = null;
const announce = (topic, why) => {
  const run = () => rt.commit(() => { const m = moduleWatched.get(topic); for (const r of rt.Resources) if (r.watches?.has(topic) || m?.has(r.source)) rt.sourceChanged(r, topic); }, `${why} ${topic}`);
  return rt.Origin.asNone ? rt.Origin.asNone(run) : run();
};
const watch = topic => answering.call.watches.add(topic);
// Another tab's durable write (LLP 1030.004 D2): its topics cross between the app's tabs on a channel of the app's,
// after the write lands, and a tab never hears its own. An answer's read watches them, which opens the channel: in
// its first turn the answer's call, after an await the pending one (`activeCall`), or the one that opened the database.
// Outside a browser (a test's Bun) the channel keeps no process alive.
let tabs = null;
const channel = () => tabs ??= typeof BroadcastChannel === 'function'
  ? Object.assign(new BroadcastChannel(`exact.topics.${appId ?? ''}`), { onmessage: e => typeof e.data === 'string' && announce(e.data, 'another tab') })
  : { postMessage() {} };
const listening = () => { const c = channel(); c.unref?.(); return c; };
const shared = {
  watch: (topics, opener) => {
    const call = answering.call ?? activeCall() ?? opener;
    if (!call?.watches || call.settled || call.mutation || !topics.length) return;
    listening();
    for (const t of topics) call.watches.add(t);
  },
  relay: topics => topics.forEach(t => listening().postMessage(t)),
};
// An app file's topic is its URL; its directory's, which lists it, too (js/src/storage.js `fileTopics`).
const fileTopics = path => {
  if (typeof path !== 'string' || !path.startsWith('app:/')) return [];
  let href;
  try { href = new URL(path).href.replace(/\/$/, ''); } catch { return []; }
  const parent = href.slice(0, href.lastIndexOf('/'));
  return /^app:\/./.test(parent) ? [href, parent] : [href];
};
const FILE_WRITES = /^(writeFile|atomicWriteFile|appendFile|mkdir|rm|rename|copyFile)$/;
// A native module's name called from data code (LLP 1133.002 D14): admitted by
// the page runtime's modules.js as a Contract read is; a source's reader is
// asked again when its answer changes, as a topic's is.
// Its source's readers are the answers' that read it last: each answer's own
// reads replace the last's, as the runner's `watching` does.
const moduleWatched = new Map(); // module key -> sources
// An answer's package calls go one at a time, in the order made: each starts when the one before it has replied or
// failed (LLP 1162 D2). Only a call's start waits: its arguments, its cause and whether input started its answer are
// read as it is made. One whose turn comes after its answer was let go or given up (`call.abandoned`) is never made,
// as the native prelude withdraws a request it has not handed over (js/src/prelude.js `__exact_forget`).
const moduleQueues = new WeakMap(), queuedOwners = new Set(), ABORT = { error: 'AbortError', message: 'the call was let go' };
const moduleGone = o => !!o && (o.abandoned || (!o.settled && letGo(o)));
const cloneArgs = a => { if (a == null) return a; try { return structuredClone(a); } catch { return { ...a }; } };
const dropQueue = o => { queuedOwners.delete(o); for (const t of moduleQueues.get(o)?.splice(0) ?? []) t(0); };
const pruneQueues = () => {
  let retry;
  for (const o of queuedOwners) {
    const r = o.ticket?.r;
    if ((r?.family ?? r)?.unheard?.some(([, a]) => a.call === o)) retry = 1;
    else if (moduleGone(o)) dropQueue(o);
  }
  if (retry) queueMicrotask(pruneQueues);
};
function nextModuleCall(o) {
  const w = moduleQueues.get(o);
  if (!w) return;
  if (moduleGone(o)) dropQueue(o);
  const t = w.shift();
  if (!w.length) queuedOwners.delete(o);
  if (t) t(1); else moduleQueues.delete(o);
}
globalThis.__exact_module = body => {
  const mapped = mapperRefusal();
  if (mapped) return Promise.reject(mapped);
  const key = `${body.extension}.${body.source}${body.owner ? `#${body.owner}` : ''}`, before = answering.call;
  if (body.source && watching) (moduleWatched.get(key) ?? moduleWatched.set(key, new Set()).get(key)).add(watching);
  const context = answering.call ?? answering.promiseCall, owner = context?.name === undefined ? null : context;
  if (moduleGone(owner)) return Promise.resolve(ABORT);
  const live = c => !!c && !c.settled && (c.turn || (c.wanted ? c.wanted() : true));
  const startedByInput = context?.input === true && live(context), call = owner ?? (context ? null : activeCall());
  const sent = { ...body, args: cloneArgs(body.args), ...(!rt.Origin.dataCause && live(call) ? { origin: call.origin } : null) };
  const kept = () => !owner || (!owner.abandoned && (owner.settled || (owner.wanted?.() ?? true)));
  const step = d => { if (owner) { owner.m = (owner.m | 0) + d; owner.recount?.(); } if ((!owner || owner.unticketed) && rt.inflight) rt.inflight.n += d; };
  const start = s => {
    const b = answering.call; answering.call = call;
    try {
      const reply = rt.Origin.callData?.(s, kept, startedByInput, tsGrantSet) ?? Promise.resolve({ error: 'NotSupportedError' });
      if (owner) onRaw(reply, () => nextModuleCall(owner));
      return reply;
    } catch (e) { if (owner) nextModuleCall(owner); throw e; } finally { answering.call = b; }
  };
  answering.call = call;
  try {
    const out = ordinary(() => {
      const w = owner && moduleQueues.get(owner);
      if (!w) { if (owner) moduleQueues.set(owner, []); return start(sent); }
      const later = { ...sent, cause: rt.Origin.dataCause?.(sent.cause ?? sent.origin) };
      return new Promise(r => {
        w.push(m => r(m ? new Promise(s => s(start(later))) : ABORT));
        queuedOwners.add(owner);
      });
    });
    step(1); onRaw(out, () => step(-1));
    return out;
  } finally { answering.call = before; }
};
(globalThis.exact ??= {}).announceModule = topic => announce(topic, 'module');
// The readers whose data code read module source `key`, of `among`: the release scan passes only the awake ones.
globalThis.exact.moduleReaders = (key, among = rt.Resources) => among.filter(r => moduleWatched.get(key)?.has(r.source)).map(r => r.name);
// The documents the answers watch, for the agent's `state.watches`, as the runner lists them: a development page
// names it (build.mjs), since the agent drives only that, and a production page does not link it.
export const watchState = () => [...new Set(rt.Resources.flatMap(r => r.gone ? [] : [...r.watches ?? []]))].sort().flatMap(t => {
  const m = /^doc-watch(-recursive)?:(.*)$/.exec(t);
  return m ? [{ path: m[2], recursive: !!m[1] }] : [];
});
const pageModule = () => loadOnce(moduleLoads, "page", () => load().then(m => m.pageModule({
  agent: rt.clock.agent, now: () => rt.clock.now,
  changed: topic => announce(topic, 'native'),
})));
const native = Object.freeze({
  get available() {
    const call = answering.call ?? answering.promiseCall;
    if (globalThis.__exactRender && call) call.fact = true;
    return true;
  },
  call() { if (overlaying.on) throw inOverlay('native.call()'); throw new Error('native.call: the web has no synchronous module call; use native.later'); },
  watch(topic) { if (overlaying.on) throw inOverlay('native.watch()'); if (!watching) throw new Error('native.watch outside an answer'); watch(String(topic)); },
  // Counted on its answer as an ordinary fetch is (ts-fetch.js `ordinary`, LLP 1016.000 D9).
  later: request => overlaying.on ? Promise.reject(inOverlay('native.later()')) : ordinary(() => pageModule().then(p => p.later(request))),
});
// App storage as a source sees it (`storage`, LLP 1027.001): `fs` and
// `sqlite` over the web host's own adapters (`storage-fs.js`,
// `storage-sqlite.js`, beside the page and fetched on first use), under
// the app's grants and its page's store key — none under the agent unless
// the drive names a scratch store (`storageKey`) — and the documents the
// person chose (`documents-glue.js`, the handles its pickers keep). Without
// storage grants the same interface refuses, without fetching any adapters.
// A refusal is `{kind: 'Unavailable', code, message}`, with Hermes's codes
// (js/src/storage.js `storageCode`; kanban F28): 'agent' for a drive with no
// scratch store, 'denied' past the grants, the filesystem's POSIX name, else
// 'failed'.
const codedError = e => {
  const error = e instanceof Error ? e : new Error(String(e?.message ?? e));
  error.kind ??= 'Unavailable';
  error.code ??= /^denied: /.test(error.message) ? 'denied' : /\bbusy\b|database is locked/.test(error.message) ? 'EBUSY' : 'failed';
  return error;
};
const coded = e => { throw codedError(e); };
// One queue for the module's storage, as on every host (LLP 1097 D3): each
// operation runs when the one before it has settled, in the order issued,
// so a read issued after a write sees it (storage-fs.js reads the store
// directly); at most 256 wait behind the one in flight. A write an answer
// does not await finishes after it, as a page's does, and counts in flight,
// so the agent's settle waits for it (D9). Every failure is journaled (D8).
const MAX_QUEUED = 256, queue = [], counts = { done: 0, failed: 0, last: null };
let head = null;
const issue = op => {
  head = op;
  Promise.resolve().then(op.run).then(v => landed(op, true, v), e => landed(op, false, e));
};
function landed(op, ok, value) {
  head = null;
  if (queue.length) issue(queue.shift());
  // What the settle waits for ends after the reactions it lands (hatches.js).
  setTimeout(() => rt.inflight.n--);
  if (ok) { counts.done++; op.resolve(value); return; }
  const error = codedError(value), line = `storage failed: ${op.what}: ${error.code} ${error.message}`;
  counts.failed++; counts.last = line;
  rt.journal.push(`t=${rt.clock.now} ${line}`);
  op.reject(error);
}
// A stream's mapper has no storage in any turn of its call (LLP 1016.000 D7), refused in Hermes's words
// (js/src/storage.js `storageCall`); null elsewhere.
function mapperError(method) {
  if (!answering.mapperCall) return null;
  const error = codedError(new Error(`storage.${method}() called in a stream's mapper: it was never run. Start storage inside an answer`));
  rt.journal.push(`t=${rt.clock.now} storage refused: ${error.message}`);
  return error;
}
function inMapper(method) {
  const error = mapperError(method);
  return error && Promise.reject(error);
}
function queued(what, run) {
  if (overlaying.on) return Promise.reject(inOverlay(`storage.${what.split(' ')[0]}()`)); // `what` is the method, then its path
  const mapper = inMapper(what.split(' ')[0]);
  if (mapper) return mapper;
  if (head && queue.length >= MAX_QUEUED) {
    rt.journal.push(`t=${rt.clock.now} storage refused: full (${what})`);
    return Promise.reject(Object.assign(new Error(`storage queue full: ${MAX_QUEUED} operations wait`), { kind: 'Unavailable', code: 'full' }));
  }
  rt.inflight.n++;
  return new Promise((resolve, reject) => {
    const op = { what, run, resolve, reject };
    if (head) queue.push(op); else issue(op);
  });
}
let toldAgent = false;
// The databases open now, each with the answer that opened it (LLP 1097 D7). The host does not
// close a handle an app may keep or share (Charlie, 2026-10-07); one left open by background work
// that failed is journaled instead, since the next open would find it locked.
const openDatabases = new Set();
let pendingAnswers = 0, owed = false; // `owed`: a failure skipped an owner-less handle for a pending answer
// On a failure (an answer's own rejection, or a rejection nothing handled): each database opened by
// an answer that has since settled or replied (its chain runs on in the background). One opened by
// a continuation, after its answer's synchronous part, has no known owner here: it counts only
// when no answer is still pending, so a live answer's handle is never taken for background work's.
function leftOpen() {
  for (const h of openDatabases) {
    if (h.told) continue;
    if (!h.call && pendingAnswers > 0) { owed = true; continue; } // checked again once none is pending
    if (h.call && !h.call.settled) continue;
    h.told = true;
    rt.journal.push(`t=${rt.clock.now} storage: ${h.path} is still open after a failure in background work that opened it: if that work owns it, close it in a finally (finally { db.close() }), or the next open finds it locked (LLP 1097 D7)`);
  }
}
const FILE_METHODS = ['readFile', 'readRange', 'writeFile', 'atomicWriteFile', 'appendFile', 'readdir', 'mkdir', 'rm', 'stat', 'rename', 'copyFile', 'realpath'];
const DIRECTORIES = Object.freeze({ data: 'app:/data', cache: 'app:/cache', temporary: 'app:/tmp' });
// A page rendered on the server has no storage (LLP 1048.000 D9): each call is
// refused here, before any adapter loads, and never answers, so the answer that
// made it stays pending and keeps its placeholder, as the render host holds a
// storage request. The render does not wait for it, and the reader's page asks
// it again once it adopts the page (render.mjs). The lowered bundles restore the
// answer across `await`. Each answer has its own facade; its `owner` names
// refusals when no answer is current, as in a plain `.then`.
// `compressImage` and `transformImage` options, checked as the native prelude checks them (storage.js
// `imageOptions`) before anything is asked of storage: the options to run with, or the TypeError a call rejects with.
function imageOptions(method, from, to, options, limits) {
  const api = `storage.fs.${method}()`, out = { ...limits }, o = options ?? {};
  const finite = n => typeof n === 'number' && Number.isFinite(n), side = n => Number.isInteger(n) && n >= 1 && n <= 16384;
  const checks = { rotate: [finite, 'a finite number of degrees'], flip: [w => w === 'horizontal' || w === 'vertical', '"horizontal" or "vertical"'],
    crop: [c => c && typeof c === 'object' && [c.x, c.y, c.width, c.height].every(finite) && c.width > 0 && c.height > 0, '{x, y, width, height}, finite, with a positive width and height'] };
  if (method === 'transformImage') Object.assign(checks, { resizeWidth: [side, 'an integer from 1 to 16384'], resizeHeight: [side, 'an integer from 1 to 16384'],
    resizeQuality: [w => ['pixelated', 'low', 'medium', 'high'].includes(w), '"pixelated", "low", "medium" or "high"'], type: [t => typeof t === 'string' && /^image\/[a-z0-9.+-]+$/.test(t), 'a media type such as "image/jpeg"'],
    quality: [q => typeof q === 'number' && q >= 0 && q <= 1, 'a number from 0 to 1'], metadata: [w => ['keep', 'no-location', 'none'].includes(w), '"keep", "no-location" or "none"'] });
  if (typeof from !== 'string' || typeof to !== 'string') return new TypeError(`${api}: from must be an app:/ or doc:/ path and to an app:/ path`);
  if (typeof o !== 'object') return new TypeError(`${api}: options must be an object`);
  for (const [name, [ok, says]] of Object.entries(checks)) {
    if (o[name] === undefined) continue;
    if (!ok(o[name])) return new TypeError(`${api}: ${name} must be ${says}`);
    out[name] = o[name];
  }
  return out;
}
// `maxBytes` and `quality` may each be unsaid, not both (LLP 1069.002 A1.12).
function compressLimits(from, to, options) {
  const api = 'storage.fs.compressImage()', d = options?.maxDimension, b = options?.maxBytes, q = options?.quality;
  if (typeof from !== 'string' || typeof to !== 'string') return new TypeError(`${api}: from must be an app:/ or doc:/ path and to an app:/ path`);
  if (!options || typeof options !== 'object') return new TypeError(`${api}: options must be an object`);
  if (!Number.isInteger(d) || d < 1 || d > 8192) return new TypeError(`${api}: maxDimension must be an integer from 1 to 8192`);
  if (b !== undefined && (!Number.isInteger(b) || b < 1 || b > 67108864)) return new TypeError(`${api}: maxBytes must be an integer from 1 to 67108864`);
  if (q !== undefined && !(typeof q === 'number' && q >= 0 && q <= 1)) return new TypeError(`${api}: quality must be a number from 0 to 1`);
  if (b === undefined && q === undefined) return new TypeError(`${api}: needs maxBytes, quality or both`);
  const type = options.type === undefined ? 'image/jpeg' : options.type;
  if (type !== 'image/jpeg' && type !== 'image/png') return new TypeError(`${api}: type must be "image/jpeg" or "image/png"`);
  return { maxDimension: d, type, ...(b === undefined ? {} : { maxBytes: b }), ...(q === undefined ? {} : { quality: q }) };
}
const optionsRefusal = (...args) => { const out = imageOptions(...args); return out instanceof Error ? out : null; };
const isDocument = args => args.slice(0, 2).some(p => typeof p === 'string' && p.startsWith('doc:/'));
// A write's `expect` (LLP 1069.010.000 D2a) is the glue's, documents only.
const writesBytes = m => ['writeFile', 'atomicWriteFile', 'appendFile'].includes(m);
const expectRefusal = (m, args) => writesBytes(m) && args[2]?.expect && !isDocument(args) ? new TypeError(`storage.fs.${m}(): expect is for doc:/ paths`) : null;
const READ_BYTES = 12_582_900;
const RESULT_LIMIT = 'storage result exceeds its byte limit';
// Stateless bounded range-read arguments (#3640), checked and snapshotted once before queueing.
function readRangeArgs(args) {
  const api = 'storage.fs.readRange()', [path, position, length, options] = args;
  const nonNegative = n => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0;
  const safeInt = n => typeof n === 'number' && Number.isSafeInteger(n);
  if (typeof path !== 'string') throw new TypeError(`${api}: path must be a string`);
  if (!nonNegative(position)) throw new TypeError(`${api}: position must be a non-negative safe integer`);
  if (!nonNegative(length)) throw new TypeError(`${api}: length must be a non-negative safe integer`);
  let expect;
  if (options !== undefined) {
    if (!options || typeof options !== 'object') throw new TypeError(`${api}: options must be an object`);
    const raw = options.expect;
    if (raw !== undefined) {
      if (!raw || typeof raw !== 'object') throw new TypeError(`${api}: expect must be a stat (modifiedMs and size)`);
      const modifiedMs = raw.modifiedMs, size = raw.size;
      if (!safeInt(modifiedMs) || !nonNegative(size))
        throw new TypeError(`${api}: expect must be a stat (modifiedMs and size)`);
      expect = { modifiedMs, size };
    }
  }
  return expect ? [path, position, length, { expect }] : [path, position, length];
}
// A page rendered on the server has no storage (LLP 1048.000 D9): a call is refused before any adapter loads and never
// answers. Nothing was started, so nothing waits for it (held.js `answersAtWork`). The reader's page asks its source
// again even if the source answered without waiting for storage. `owner`, the answer's call, is named in the
// journal and the server's log; a stream's controller is the owner of the file its body is read from as it opens, and
// a stream refused that file starts no request, so it no longer counts as in flight (held.js `counted`). An answer's
// call keeps its refusal, which lists that answer in `open` (checkpoint.js `answers`); a stream is listed by its ticket.
function refuseInRender(api, owner, unavailable = 'storage') {
  rt.journal.push(`t=${rt.clock.now} ${unavailable} refused (render): ${owner?.name ?? owner?.streamName ?? 'background work'}: ${api}: a page rendered on the server has no ${unavailable}; the reader's page asks again`);
  if (owner) { owner.refused = api; owner.recount?.(); globalThis.__exactHttpChanged?.(); }
  answering.onSettle?.();
  return new Promise(() => {});
}
// Set as this module loads, before any app module's code can make a file-body fetch (a prewarmed realm evaluates them
// well before its render starts).
if (globalThis.__exactRender) {
  answering.refuseStorage = refuseInRender;
  answering.refuseFetch = (api, owner, unavailable = 'visitor credentials') => refuseInRender(api, owner, unavailable);
}
// False in a production page whose sources hold no `fs.read`, `fs.write` or `sqlite.open` grant (build.mjs
// `storageGrants`, LLP 1047.002 D3): its bundle keeps the refusals below and drops what only a grant reaches, the
// adapters, the SQLite handles and the topics a write tells the app's other tabs.
const STORAGE_GRANTED = false;
const hasStorageGrant = grants => ['fs-read', 'fs-write', 'sqlite-open'].some(kind => hasGrant(grants, kind));
function renderStorage(owner) {
  // What the device rejects before asking storage it rejects here too, so a source that catches it answers alike.
  const refuse = (api, check = () => null) => (...args) => {
    let error;
    try { error = check(...args); } catch (e) { return Promise.reject(e); }
    return error ? Promise.reject(error) : refuseInRender(api, answering.call ?? owner);
  };
  const fs = Object.fromEntries([...FILE_METHODS.map(m => [m, refuse(`storage.fs.${m}()`, m === 'readRange'
    ? (...args) => {
        if (overlaying.on) return inOverlay('storage.readRange()');
        const checked = readRangeArgs(args);
        const mapper = mapperError('readRange');
        if (mapper) return mapper;
        if (knownFolderPath(checked[0])) {
          return Object.assign(new Error('NotSupportedError: well-known folders are unavailable on this host'), { name: 'NotSupportedError', kind: 'Unavailable', code: 'failed' });
        }
        if (!(STORAGE_GRANTED && hasStorageGrant(tsGrantSet))) {
          return Object.assign(new Error('denied: fs.readRange'), { kind: 'Unavailable', code: 'denied' });
        }
        if (checked[0].startsWith('app:/')) {
          const parts = checked[0].slice(5).split('/').filter(Boolean);
          if (!['data', 'cache', 'tmp'].includes(parts[0])) return Object.assign(new Error('filesystem: unknown app directory'), { kind: 'Unavailable', code: 'failed' });
          if (parts.some(p => p === '.' || p === '..' || p.includes('\0'))) return Object.assign(new Error('filesystem: app path contains traversal or NUL'), { kind: 'Unavailable', code: 'failed' });
          const normalized = `app:/${parts.join('/')}`;
          if (!coversPath(tsGrantSet, 'fs.read', normalized)) return Object.assign(new Error(`denied: fs.read ${normalized}`), { kind: 'Unavailable', code: 'denied' });
        } else if (checked[0].startsWith('doc:/')) {
          if (!coversPath(tsGrantSet, 'fs.read', checked[0])) return Object.assign(new Error(`denied: fs.readRange ${checked[0]}: needs \`fs.read doc:/\``), { kind: 'Unavailable', code: 'denied' });
        } else {
          return Object.assign(new Error('filesystem: browser storage needs an app:/ path'), { kind: 'Unavailable', code: 'failed' });
        }
        if (checked[2] > READ_BYTES) return Object.assign(new Error(RESULT_LIMIT), { kind: 'Unavailable', code: 'failed' });
        return null;
      }
    : (...args) => expectRefusal(m, args))]),
    ['compressImage', refuse('storage.fs.compressImage()', (from, to, options) => { const limits = compressLimits(from, to, options); return limits instanceof Error ? limits : optionsRefusal('compressImage', from, to, options, limits); })],
    ['transformImage', refuse('storage.fs.transformImage()', (from, to, options) => optionsRefusal('transformImage', from, to, options, {}))],
    ...['recentDocuments', 'forgetDocument'].map(m => [m, refuse(`storage.fs.${m}()`)])]);
  // A watch makes the device's checks (`watchDocument`), so what throws there throws here. The answer it belongs to is
  // the one running now, as on the device: a facade is no answer context.
  const watch = path => {
    const api = 'storage.fs.watch()';
    if (overlaying.on) throw inOverlay(api);
    if (!watching) throw new Error(`${api} outside an answer`);
    if (typeof path !== 'string' || !path.startsWith('doc:/')) throw new TypeError(`${api}: path must be a doc:/ path`);
    // The reader's page asks an answer that watched a document again, as it does an open stream's, which makes its
    // watch: the answer's call keeps it (checkpoint.js `answers`)
    answering.call.watchedInRender = true;
  };
  return Object.freeze({ fs: Object.freeze({ directories: DIRECTORIES, ...fs, watch }), sqlite: Object.freeze({ open: refuse('storage.sqlite.open()') }), work: promise => Promise.resolve(promise) });
}
function storageOf(grants) {
  const storageLoads = {};

  const ordinary = start => answering.ordinary(start, true);
  const admitted = STORAGE_GRANTED && hasStorageGrant(grants);

  const key = () => import('./storage-environment.js').then(({ storageKey, agentStorageRefusal }) => {
    const k = appId ? storageKey(appId) : null;
    if (k == null) throw Object.assign(new Error(agentStorageRefusal), { kind: 'Unavailable', code: 'agent' });
    return k;
  });
  // The first refused read or write is said once in the journal, as on every host (trivia F7).
  const tell = () => import('./storage-environment.js').then(env => {
    if (!toldAgent) { toldAgent = true; rt.journal.push(`t=${rt.clock.now} storage refused (agent): ${env.agentStorageRefusal}`); }
    return env;
  });
  const refused = e => (e?.code === 'agent' ? tell() : Promise.resolve()).then(() => coded(e));
  // A refused read answers as an empty store would (storage-environment.js `emptyRead`).
  // For `readRange`, enforce grant admission and the byte cap before empty-store ENOENT.
  const orEmpty = (m, args) => e => e?.code === 'agent' ? Promise.all([
    import('./storage-environment.js'),
    m === 'readRange' ? import(new URL('./storage-fs.js', import.meta.url).href) : null,
  ]).then(([env, fsMod]) => {
    if (!env.agentReads.includes(m)) {
      if (!toldAgent) { toldAgent = true; rt.journal.push(`t=${rt.clock.now} storage refused (agent): ${env.agentStorageRefusal}`); }
      throw e;
    }
    let target = args[0];
    if (m === 'readRange') {
      target = fsMod.authorize(grants, 'fs.read', args[0]);
      if (args[2] > READ_BYTES) throw Object.assign(new Error(RESULT_LIMIT), { kind: 'Unavailable', code: 'failed' });
    }
    if (!toldAgent) { toldAgent = true; rt.journal.push(`t=${rt.clock.now} storage refused (agent): ${env.agentStorageRefusal}`); }
    return env.emptyRead(m, target);
  }) : Promise.reject(e);
  // The key's module, the adapter and the adapter's own imports are asked for together: an import is otherwise found
  // only as its importer arrives, a round trip each. A build's head names the same files (build.mjs `storagePreloads`).
  const files = () => loadOnce(storageLoads, "fs", () => Promise.all([key(), import(new URL('./storage-fs.js', import.meta.url).href),
    import(new URL('./storage-environment.js', import.meta.url).href), import(new URL('./grant-admission.js', import.meta.url).href)]).then(([k, m]) => m.createFileSystem(k, grants)));
  // A document the person chose (`doc:/`, LLP 1069.010 D1) is the page's
  // handle, not app storage: no store key, so a drive without a scratch
  // store reaches it too, as a Rust source's storage request does.

  // What the app keeps across launches is read back first (LLP 1069.010.000 D4).
  const documents = () => loadOnce(storageLoads, "docs", () => ((globalThis.exact ??= {}), import(new URL('./documents-glue.js', import.meta.url).href)).then(() => globalThis.exact.documents.keeping(appId, grants)).then(() => globalThis.exact.documents.files(grants)));
  // In the storage queue, as every storage call is (an overlay refuses it).
  const keptDocuments = (what, f) => ordinary(() => queued(what, () => documents().then(() => f(globalThis.exact.documents))).catch(refused));
  let listWatched = false;
  // A document copied into an app file needs both (documents-glue.js `copyFile`).
  const copiesIn = (m, args) => m === 'copyFile' && typeof args[0] === 'string' && args[0].startsWith('doc:/') && typeof args[1] === 'string' && args[1].startsWith('app:/');
  // `op` is `fs.<method>` or `sqlite.open <path>: …`: a mapper's call is refused before the grants, as natively.
  const denied = (op, document = false) => inMapper(op.split(/[. ]/)[1]) ?? (document ? Promise.resolve() : key()).then(() => {
    throw Object.assign(new Error(`denied: ${op}`), { kind: 'Unavailable', code: 'denied' });
  });
  // The page's SQLite worker, and the module's handles over it (ts-sqlite.js), loaded at the first open.
  const databases = () => loadOnce(storageLoads, "sqlite", () => key().then(k => Promise.all([import(new URL('./storage-sqlite.js', import.meta.url).href).then(m => m.createSqlite(k, grants)), import('./ts-sqlite.js')])));
  // `compressImage` (LLP 1069.002 A1) and `transformImage` (LLP 1133.019 D14): their options are checked before either
  // is queued (`imageOptions`). A document as the source is read in the page, as `copyFile` copies one
  // (documents-glue.js `image`, A1.13).
  const image = (method, from, to, options, limits) => {
    const out = imageOptions(method, from, to, options, limits);
    if (out instanceof Error) return Promise.reject(out);
    if (!admitted) return denied(`fs.${method}`).catch(refused);
    const run = typeof from === 'string' && from.startsWith('doc:/')
      ? () => documents().then(files).then(f => globalThis.exact.documents.image(method, from, to, out, grants, f))
      : () => files().then(f => f[method](from, to, out));
    return queued(`${method} ${from}`, run).catch(refused)
      .then(written => { shared.relay(fileTopics(written?.path ?? to)); return written; });
  };
  const compressImage = (from, to, options) => {
    const limits = compressLimits(from, to, options);
    return limits instanceof Error ? Promise.reject(limits) : image('compressImage', from, to, options, limits);
  };
  // `fs.watch(path, {recursive})` (LLP 1069.010.000 D1): the answer depends
  // on a document the person chose; the page's FileSystemObserver announces
  // its topic, where the browser has one (documents-glue.js `observe`).
  const watchDocument = (path, options) => {
    const api = 'storage.fs.watch()';
    if (overlaying.on) throw inOverlay(api);
    if (!watching) throw new Error(`${api} outside an answer`);
    if (typeof path !== 'string' || !path.startsWith('doc:/')) throw new TypeError(`${api}: path must be a doc:/ path`);
    const recursive = !!options?.recursive, topic = `${recursive ? 'doc-watch-recursive:' : 'doc-watch:'}${path}`;
    watch(topic);
    // `doc:/` itself is the kept list (LLP 1069.010.000 D5).
    if (path === 'doc:/') return void (listWatched || documents().then(() => { if (!listWatched) globalThis.exact.documents.onList(() => announce(topic, 'changed')); listWatched = true; }).catch(() => {}));
    documents().then(() => globalThis.exact.documents.observe(path, recursive, grants, () => announce(topic, 'changed'))).catch(() => {});
  };
  return Object.freeze({
    fs: Object.freeze({ directories: DIRECTORIES,
      compressImage: (...a) => ordinary(() => compressImage(...a)), watch: watchDocument,
      recentDocuments: () => keptDocuments('fs.recentDocuments', d => d.recent(grants)), forgetDocument: path => keptDocuments(`fs.forgetDocument ${path}`, d => d.forget(path, grants)),
      transformImage: (from, to, options) => ordinary(() => image('transformImage', from, to, options, {})),
      ...Object.fromEntries(FILE_METHODS.map(m => [m, (...args) => ordinary(() => {
        if (m === 'readRange') {
          if (overlaying.on) return Promise.reject(inOverlay('storage.readRange()'));
          try { args = readRangeArgs(args); } catch (e) { return Promise.reject(e); }
          const mapper = inMapper('readRange');
          if (mapper) return mapper;
        }
        const wrongExpect = expectRefusal(m, args);
        if (wrongExpect) return Promise.reject(wrongExpect);
        const data = args[1];
        const captured = writesBytes(m) && args.length === 2 && typeof args[0] === 'string' && ArrayBuffer.isView(data)
          ? [args[0], new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice()]
          : structuredClone(args);
        if (captured.slice(0, /^(rename|copyFile)$/.test(m) ? 2 : 1).some(knownFolderPath)) {
          return Promise.reject(Object.assign(new Error('NotSupportedError: well-known folders are unavailable on this host'), { name: 'NotSupportedError', code: 'failed' })).catch(refused);
        }
        // With no storage grant no tab of the app writes a file, so a refused call watches no topic and tells none.
        if (!admitted) return denied(`fs.${m}`, m === 'readRange' || (isDocument(captured) && !copiesIn(m, captured))).catch(refused);
        const run = () => copiesIn(m, captured) ? documents().then(files).then(f => globalThis.exact.documents.copyFile(captured[0], captured[1], grants, f))
          : isDocument(captured) ? documents().then(f => f[m](...captured)) : files().then(f => f[m](...captured), orEmpty(m, captured));
        const done = queued(`${m}${typeof args[0] === 'string' ? ` ${args[0]}` : ''}`, run).catch(refused);
        const topics = [...(m === 'copyFile' ? [] : fileTopics(captured[0])), ...(/^(rename|copyFile)$/.test(m) ? fileTopics(captured[1]) : [])];
        if (!FILE_WRITES.test(m)) { shared.watch(topics); return done; }
        return done.then(v => { shared.relay(topics); return v; });
      })])) }),
    sqlite: Object.freeze({ open: path => ordinary(() => { const call = answering.call; return (admitted ? queued(`open ${path}`, () => databases().then(([d]) => d.open(path))).then(d => storageLoads.sqlite.then(([, m]) => m.database(d, path, call, queued, openDatabases, shared))) : denied(`sqlite.open ${path}: no grant covers it; grant \`sqlite.open ${path}\`, or \`sqlite.open ${String(path).slice(0, String(path).lastIndexOf('/'))}\` for every file there (a grant covers its path and what is below it, by whole names)`)).catch(refused); }) }),
    work: promise => Promise.resolve(promise),
  });
}
// A stream (LLP 1016.000; ts-fetch.js), opened by ts-stream.js, loaded on
// first use. A page whose modules never spell `exactStream` has no ts-stream.js (LLP 1047.003 D5).
const opener = (stream, conv, name) => (deliver, controller, currentAsk) => {
  controller.streamName = name;
  return Promise.reject(new Error("this page was built without the stream reader")).then(m => m.open(stream, conv, tsGrantSet, deliver, controller, currentAsk))
    .catch(e => ({ error: String(e?.message ?? e), code: failureCode(e), reason: failureReason(e) }));
};
export function install(data, rustSources = null, modules = null) {
  const keyLoads = {};

  // What an answer's timers run on (ts-fetch.js `arm`). Set once the app's module has run: a draw from then on
  // outside an answer is refused as outside one, not as during initialization (ts-fetch.js `answerOnly`).
  answering.page = { clock: rt.clock, journal: rt.journal, drive: rt.drive, time: rt.time, Origin: rt.Origin };
  rt.LetGo?.push(pruneQueues);
  const clockWarned = new Set();
  // LLP 1195.000 D2.4 / Q2: mark clock-reading calls and warn once per app resource.
  answering.onClockRead = () => {
    const c = answering.call ?? answering.promiseCall;
    if (!c) return;
    c.clockRead = true;
    if (!c.mutation && !globalThis.__exactRender && !clockWarned.has(c.name)) {
      clockWarned.add(c.name);
      rt.journal.push(`t=${rt.clock.now} [ambient-clock] resource ${c.name} read ambient Date/performance.now; its value is not baked and does not auto-refresh when the clock ticks — pass exactTime() for reactive or SSR-safe time`);
    }
  };
  data.appId = appId;
  bodyFiles.appId = appId ?? null; // `exactBodyFrom`'s store (ts-fetch.js)
  data.grants = setAppGrantSet(tsGrantSet);
  const storage = globalThis.__exactRender ? renderStorage(null) : storageOf(tsGrantSet);
  globalThis.captureCanvas = (surface, path, type, quality) => {
    if (overlaying.on) return Promise.reject(inOverlay('captureCanvas()'));
    if (answering.mapper || answering.mapperCall) return Promise.reject(new Error("captureCanvas() is unavailable in a stream's mapper: capture in the answer that opens the stream"));
    const call = answering.call, active = () => !!call && !call.settled && (call.wanted?.() ?? call.turn) && !call.ticket?.r?.gone;
    if (globalThis.__exactRender) return refuseInRender('captureCanvas()', call);
    if (!active()) return Promise.reject(new DOMException('captureCanvas() requires a live answer: call it directly or after await', 'InvalidStateError'));
    return ordinary(() => {
      const ready = rt.canvasCommitted(surface, active, { type, quality });
      return Promise.all([ready, import('./canvas-capture.js')]).then(([, m]) =>
        m.captureCanvas(surface, path, (path, bytes) => m.writeCanvas(appId, tsGrantSet, path, bytes, active), ready, active));
    });
  };
  // The module's storage, as the runner's `state.background` (LLP 1097 D8).
  if (storage) data.background = () => ({ queued: queue.length, inFlight: head ? 1 : 0, ...counts });
  // A rejection nothing handled reaches the journal, as on every host (D8):
  // the page's own code handles its, so one unhandled is the module's.
  if (typeof addEventListener === 'function') addEventListener('unhandledrejection', e => {
    const r = e.reason;
    rt.journal.push(`t=${rt.clock.now} data: unhandled rejection: ${r && typeof r === 'object' && r.message !== undefined ? r.message : String(r)}`);
    leftOpen();
  });
  // `modules` loads native.js (an app with a module artifact), after first
  // paint (rt.js `painted`), whether or not anything asks `later`.
  load = modules && (() => rt.painted().then(modules));
  if (modules && typeof requestAnimationFrame === 'function') pageModule().catch(e => rt.journal.push(`t=${rt.clock.now} native: ${e.message}`));
  let asking = '', thrown = null, threwRead = false, threwReads = null, threwClock = false, threwWatches = null;
  // The answer an async function was called under, put back around each of
  // its steps by the bundle's async helper (js/bake/src/typescript.mjs
  // `asyncContextHelper`, LLP 1133.002 D14), as Hermes's prelude does with
  // its `currentCall`: a watch, a fetch or a storage step after an `await` is
  // that answer's, and one in a stream's mapper call is still refused. The
  // synchronous turn alone stays `call.turn`.
  globalThis.__exact_async_context = Object.freeze({
    Promise: AnswerPromise,
    current: () => [answering.call, watching, asking, answering.mapperCall, answering.promiseCall],
    swap(to) {
      const before = this.current();
      [answering.call, watching, asking, answering.mapperCall, answering.promiseCall] = to;
      return before;
    },
  });
  const kept = () => loadOnce(keyLoads, "keys", () => import('./storage-environment.js').then(({ keyStore, storageKey }) =>
    keyStore(typeof location === 'object' && appId ? storageKey(appId) : null, globalThis.indexedDB,
      line => rt.journal.push(`t=${rt.clock.now} ${line}`))));
  const SHARE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
  globalThis.acknowledgeShare = id => {
    if (typeof id !== 'string' || !SHARE_UUID.test(id)) {
      const e = new TypeError('acknowledgeShare(id): id must be a canonical UUID string');
      Object.defineProperty(e, 'status', { value: 400, enumerable: true });
      return Promise.reject(e);
    }
    const e = new DOMException('acknowledgeShare: this host has no durable share inbox (LLP 1133.024 D3)', 'NotSupportedError');
    Object.defineProperty(e, 'status', { value: 501, enumerable: true });
    return Promise.reject(e);
  };
  const authCall = () => answering.call ?? (answering.promiseCall?.name !== undefined ? answering.promiseCall : null) ?? activeCall();
  
  // A module's `kept(source, args, value)` is given the answers its page was
  // rendered with, once, before it is first asked: they are its own answers,
  // made by the render host, which it may keep as it keeps any other.
  let seeded = !source.kept;
  const seed = () => {
    seeded = true;
    for (const { source: sourceName, answers } of rt.checkpoint().kept?.values() ?? []) {
      const types = Object.hasOwn(sourceTypes, sourceName) ? sourceTypes[sourceName] : undefined;
      // A Rust source's kept answers are the Rust module's.
      if (!types || data.rustSources?.has(sourceName)) {
        continue;
      }
      // A row a fault rule settled (page-checkpoint.js) holds the rule's answer or a stand-in, never the module's.
      for (const [args, value, , , , fault] of answers) {
        if (fault) continue;
        try { source.kept(sourceName, args.map((a, i) => named(a, types[0][i])), named(value, types[1])); } catch {}
      }
    }
  };
  const ts = (name, args, store, target, mutation = false, forced, owner = null) => {
    if (!seeded) seed();
    const types = sourceTypes[name], [params, result] = types ?? [[], 'u'];
    // The cause of the commit that asked it (LLP 1133.002 D12), which a fetch it makes carries (LLP 1133.036 D6).
    const cause = rt.Origin.cause?.() ?? null, origin = cause?.origin ?? rt.Origin.now();
    const readNames = new Set();
    const call = { stream: null, mutation, forced, owner, name: target ?? name, turn: true, input: mutation && (cause ? cause.input : rt.Origin.input === true), cause, origin, invocation: cause?.owner ?? rt.Invocation?.id ?? 0, watches: new Set(), reads: readNames };
    // The store as the module sees it (LLP 1018): a read marks the answer (after an `await` or in a stream mapper too:
    // LLP 1146 §2.3); `readNames` stays off the user facade.
    const seen = createSecretFacade(store, tsGrantSet, kept, () => rt.Origin.join?.(call.ticket?.cause, cause) ?? cause, readNames, call);
    call.seen = seen;
    // A call that read the store and then threw read it too: its resource is a store reader (LLP 1146 §2.3).
    if (!mutation) { threwRead = false; threwReads = null; threwClock = false; threwWatches = null; }
    try { return answerWith(name, args, types, params, result, seen, call); } catch (e) { if (!mutation) { threwRead = !!seen.read; threwReads = readNames; } throw e; }
  };
  const answerWith = (name, args, types, params, result, seen, call) => {
    const { mutation, name: target_ } = call;
    // A kept key's work is counted on its answer as an ordinary fetch is (LLP 1016.000 D9).
    for (const name of ['key', 'keepKey', 'exclusive']) { const op = seen[name]; seen[name] = (...a) => ordinary(() => op(...a)); }
    asking = target_; watching = name;
    for (const sources of moduleWatched.values()) sources.delete(name);
    answering.call = call;
    if (call.origin !== 'app') answering.untraced.add(call);
    // What the source sent goes once the commit that asked it stands: an answer in flight's (a resource's, or a mutation's that
    // answers with a promise) whatever it then answers, a refused commit saying so (LLP 1016.000 D7, amended 2026-10-18).
    const effectsOf = answer => {
      const said = why => rt.journal.push(`t=${rt.clock.now} ${answer ? 'answer' : 'send'} ${target_} failed: ${why}; socket frames were refused`);
      return call.effects?.map(effect => Object.assign(() => effect(said), {
        refused: why => { said(why); answering.discardSocketOps?.(call.socketOps, why); },
      }));
    };
    let r;
    thrown = null;
    try { r = source.answer(name, args.map((a, i) => named(a, params[i])), seen, globalThis.__exactRender ? renderStorage(call) : storage, modules ? native : null); } catch (e) { call.settled = true; if (!mutation) { threwClock = !!call.clockRead || answering.moduleClock; threwWatches = call.watches; thrown = effectsOf(true); } else answering.discardSocketOps?.(call.socketOps, e?.message ?? e); throw e; } finally { call.turn = false; asking = ''; watching = null; answering.call = null; }
    const shaped = types ? v => checked(name, v, result) : v => v;
    // A stream's answer has replied once it returns (LLP 1016.000): what runs on is background work.
    // Socket operations go out only with a value given now: not with a
    // promise, a stream answer or any other fetch (LLP 1016.000 D7).
    if (call.socketConflict || call.effects?.length && call.fetched) {
      call.socketConflict = true; Promise.resolve(r).catch(() => {}); call.settled = true;
      answering.discardSocketOps?.(call.socketOps, SOCKET_AND_FETCH);
      throw new Error(SOCKET_AND_FETCH);
    }
    const effects = effectsOf(!mutation || !!(r && typeof r.then === 'function'));
    const clocked = !!call.clockRead || answering.moduleClock;
    // An upload's request identity: the same request for newer arguments keeps it (rt.js, LLP 1016.000 D10).
    if (call.stream) { call.settled = true; return { stream: opener(call.stream, v => conv(shaped(v), result, target_), target_), upload: requestKey(call.stream), store: seen.read, clock: clocked, effects, watches: call.watches, madeBy: call }; }
    if (r && typeof r.then === 'function') {
      pendingAnswers++;
      // Once: an answer let go while its timers were armed never settles, and ends here (ts-fetch.js `dropTimers`).
      // `abandoned`: it ended without answering, let go or given up, so a package call it left waiting is not made.
      const settle = abandoned => { if (call.settled) return; call.abandoned = abandoned === true || letGo(call); call.settled = true; if (call.abandoned) dropQueue(call); dropTimers(call); answering.untraced.delete(call); call.recount?.(); pendingAnswers--; if (!pendingAnswers && owed) { owed = false; leftOpen(); } };
      call.abandon = () => settle(true);
      // A stream opened in a later turn (ts-fetch.js `stream`) is the answer, as one opened by its source is: its ticket
      // opens it (request-send.js `late`), and what the async function goes on to return is not the answer. An upload's
      // identity is read first: what it refuses (a `ReadableStream` body) rejects the `fetch` and leaves the answer as it
      // was. An upload is marked as asked before it opens (uploads.js `ends`).
      call.late = () => {
        const upload = requestKey(call.stream), t = call.ticket;
        settle();
        t.stream = opener(call.stream, v => conv(shaped(v), result, target_), target_);
        if (upload) { t.upload = upload; t.uploading?.(); }
        t.late?.();
      };
      // In flight: its later turns may send (ts-stream.js `later`), behind what this source sent, once the commit
      // that asked it stands; a refused commit takes those batches back.
      call.flight = true;
      // `flight` tells it from what the source sent on a socket: the answer may be heard again (resources.js `unheard`).
      const stood = Object.assign(() => { call.stood = true; for (const go of call.waiting ?? []) go(); call.waiting = null; },
        { flight: true, refused: why => { call.stood = false; for (const go of call.waiting ?? []) go.refused(why); call.waiting = null; call.unsent = []; } });
      return { promise: r.then(v => (settle(), conv(shaped(v), result, target_)), e => { settle(); leftOpen(); throw e; }), store: seen.read, clock: clocked, effects: [...(effects ?? []), stood], call, watches: call.watches, madeBy: call };
    }
    call.settled = true; dropTimers(call); answering.untraced.delete(call);
    if (call.m > 0 && rt.inflight) { call.unticketed = true; rt.inflight.n += call.m; }
    let value;
    try { value = conv(shaped(r), result, target_); } catch (e) { answering.discardSocketOps?.(call.socketOps, e?.message ?? e); throw e; }
    return { v: value, store: seen.read, clock: clocked, effects, watches: call.watches, madeBy: call };
  };
  // Beside a Rust source (LLP 1027.002, LLP 1153.003 D2): a source the crate's RUST_SOURCES lists is the Rust
  // module's, not ready until it loads (rust-data.js), and this module answers every other, as `exact_data::Mixed`
  // routes them natively.
  data.uploads = ledger; // the uploads a resource asks are asked once (LLP 1016.000 D10)
  const rust = data.rustSources = rustSources && new Set(rustSources);
  data.answer = rust ? (name, args, store, target, mutation, forced, owner) => rust.has(name) ? null : ts(name, args, store, target, mutation, forced, owner) : ts;
  // An overlay (`overlay.js`): what a resource shows while writes affect it, in overlay mode; `undefined` without one,
  // and for a Rust source, whose overlay is the Rust module's.
  overlaying.say = line => rt.journal.push(`t=${rt.clock.now} ${line}`);
  data.overlay = source.overlay && ((name, args, answer, writes) => {
    const types = sourceTypes[name]; if (!types || rust?.has(name)) return undefined;
    const keep = [], ws = writes.map(w => { const t = sourceTypes[w.source]; return Object.freeze({ id: w.id, mutation: w.mutation, source: w.source, answered: w.answered,
      args: w.args.map((a, i) => named(a, t?.[0][i])), ...(w.reply === undefined ? {} : { reply: named(w.reply, t?.[1]) }), keep: () => { if (!keep.includes(w.id)) keep.push(w.id); } }); });
    overlaying.on = true;
    try {
      const v = source.overlay(name, args.map((a, i) => named(a, types[0][i])), named(answer, types[1]), ws);
      if (v && typeof v.then === 'function') throw new Error('an overlay returned a promise: it runs synchronously inside a commit and cannot await; compute its value from `answer` and `writes` and return it');
      return v === undefined ? undefined : { value: conv(checked(name, v, types[1]), types[1], `overlay ${name}`), keep };
    } finally { overlaying.on = false; }
  });
  data.ts = ts;
  // A module calling the app back (LLP 1133.016 D9, D15 item 1): the handler `tools` exports under `name`, run as a
  // fresh answer that fills no slot, with the call's origin on it, so a module call it makes is admitted with that
  // origin (`__exact_module`). Its answer, or null for a name `tools` does not export.
  data.tool = (name, args, store, from) => {
    if (typeof name !== 'string' || name === 'script.message') return null;
    const handler = source.tools && Object.hasOwn(source.tools, name) ? source.tools[name] : undefined;
    if (typeof handler !== 'function') return null;
    const cause = rt.Origin.from ? rt.Origin.from(from) : null;
    const origin = cause ? cause.origin : (from ?? 'tool');
    const before = answering.call, call = answering.call = { stream: null, mutation: true, name, turn: true, cause, origin, unticketed: true };
    if (origin !== 'app') answering.untraced.add(call);
    const entry = cause ? { cause } : null;
    if (entry) rt.Origin.toolCauses?.add(entry);
    const settle = () => { call.settled = true; dropTimers(call); answering.untraced.delete(call); if (entry) rt.Origin.toolCauses?.delete(entry); };
    asking = name;
    let r;
    try { r = handler(args, createSecretFacade(store, tsGrantSet, kept, () => cause), storage); }
    catch (error) { settle(); throw error; }
    finally { call.turn = false; asking = ''; answering.call = before; }
    return Promise.resolve(r).finally(settle);
  };
  // A resource's source that sent and then threw: what it sent, which rt.js `ask` queues with the commit.
  data.thrown = () => { const t = thrown ?? []; thrown = null; return t; };
  data.threwRead = () => { const read = threwRead; threwRead = false; return read; };
  data.threwReads = () => { const reads = threwReads; threwReads = null; return reads; };
  data.threwClock = () => { const clocked = threwClock; threwClock = false; return clocked; };
  // What a call that threw watched: its resource watches it too, as the runner's failed ask does.
  data.threwWatches = () => { const w = threwWatches; threwWatches = null; return w; };
  for (const f of data.q.splice(0)) f();
}
