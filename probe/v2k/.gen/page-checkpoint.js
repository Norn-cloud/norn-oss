// A rendered page's checkpoint, what its reader did before the runtime ran, and their reaching a row that waits for
// its adoption slice (LLP 1048.000 D6, LLP 1048.001 D5): linked by a page whose plan renders a document (build.mjs), as
// only such a page carries any of them.
const checkpointFaults = () => [];
import { authoredHref, clickFromInput } from './navigation.js';
import { documents, REPLAY_SITE, Portals } from './mount.js';
import { focusable, markOffered } from './focus.js';
import { say } from './rt.js';
import { canonical, documentPath } from './route-pattern.js';
import { clock, agentMode } from './clock.js';

documents({ read, early, hear, keep, resetHead });

/** When an abandoned or fresh boot mounts no `head`, clear tags a server-only `head` left behind. */
function resetHead() {
  const head = typeof document === 'object' && document.head;
  if (!head) return;
  const own = [...head.querySelectorAll('[data-exact-head]')];
  if (own.length) {
    const name = head.querySelector('meta[property="og:site_name"]')?.content;
    if (name && document.title !== name) document.title = name;
    const canonical = head.querySelector('link[rel="canonical"][data-exact-head]')?.getAttribute('href');
    for (const e of own) {
      const k = e.getAttribute('name') ?? e.getAttribute('property') ?? e.getAttribute('rel');
      if (k === 'og:title' || k === 'twitter:title') { if (name && e.content !== name) e.content = name; }
      else if (k === 'twitter:card') { if (e.content !== 'summary') e.content = 'summary'; }
      else if (k === 'og:url' && canonical && e.content === canonical) e.remove();
      else if (k !== 'og:type' && k !== 'og:site_name' && k !== 'og:url') e.remove();
    }
  }
  const theme = head.querySelector('meta[name="theme-color"][data-exact-theme="head"]');
  if (theme) {
    theme.remove();
    for (const e of head.querySelectorAll('meta[name="theme-color"][data-exact-media]')) {
      const media = e.getAttribute('data-exact-media');
      e.removeAttribute('data-exact-media');
      if (media) e.setAttribute('media', media); else e.removeAttribute('media');
    }
  }
}

/** The checkpoint keeps the render time and each resource's source and answers. List elements look first at `next`.
 * Owned answers are indexed by instance path. A page rendered at another location, or whose named answers did not
 * come, keeps nothing and is built afresh (`afresh`). */
function read(strict = false) {
  const el = typeof document !== 'undefined' && document.querySelector('script[type="application/vnd.exact.checkpoint"]');
  if (!el) return { kept: null };
  // A named checkpoint (LLP 1048.007 D10) is empty when its answers did not come (build.mjs). The document shows what
  // those answers were, and a source asked again may answer later or otherwise, so none of it is adopted: a list with
  // no items yet would leave its rendered rows beside the ones its answer brings.
  if (el.dataset.src && !el.textContent) {
    say('document: named answers did not come; rendering fresh');
    return { kept: null, afresh: true };
  }
  // A drive starts at zero even when its document was rendered on a wall clock.
  const driven = !globalThis.__exactProduction && agentMode() && !globalThis.__exactRender;
  // A row, value or rule the runner's reader refuses makes the whole checkpoint unreadable there (`read_checkpoint`,
  // host/web/src/page.rs), and so here: all of it is read before anything is restored or any rule it carried spent.
  let cp, answers, faultRows, open, readers, effects, paths;
  try {
    cp = JSON.parse(el.textContent);
    if (!cp || typeof cp !== 'object' || Array.isArray(cp)) bad('invalid checkpoint');
    if (driven) checkpointFaults(cp);
    for (const key of Object.keys(cp)) if (!FIELDS.has(key)) bad(`unknown field \`${key}\``);
    if (!str(cp.location)) bad('location: expected a string');
    if (cp.time !== undefined && !(typeof cp.time === 'number' && Number.isFinite(cp.time))) bad('time: expected a number');
    if (cp.logic !== undefined && cp.logic !== null && !str(cp.logic)) bad('logic: expected a string or null');
    if (cp.urls !== undefined && !(Array.isArray(cp.urls) && cp.urls.every(u => Array.isArray(u) && u.every(str)))) bad('urls: invalid list');
    if (cp.pending !== undefined && !(Array.isArray(cp.pending) && cp.pending.every(str))) bad('pending: invalid list');
    if (!globalThis.__exactProduction && cp.faults !== undefined && !str(cp.faults)) bad('faults: expected a string');
    if (cp.revalidate !== undefined && !bool(cp.revalidate)) bad('revalidate: expected a boolean');
    if (!Array.isArray(cp.answers) || !cp.answers.every(answerRow)) bad('answers: invalid row');
    answers = cp.answers.map(([name, source, args, value]) => [name, source, value_(args), value_(value)]);
    open = new Set(indexList(cp.open, answers.length));
    readers = new Set(indexList(cp.readers, answers.length));
    effects = new Set(indexList(cp.effects, answers.length));
    paths = new Map([...indexedStrings(cp.instances, answers.length), ...(!globalThis.__exactProduction ? indexedStrings(cp.memberKeys, answers.length) : [])]);
    if (!globalThis.__exactProduction) {
      if (cp.faultRows !== undefined && !(Array.isArray(cp.faultRows) && cp.faultRows.every(faultRow)))
        bad('faultRows: invalid row');
      // A row a source rule settled (`FaultRow`), which `answers` omits; `fail` is the failure's arguments, code,
      // message, reason and overrun flag.
      faultRows = (cp.faultRows ?? []).map(([[name, source, args, value], path, placeholder, again, asleep, slept, fail, reads]) => {
        const asked = Array.isArray(again) ? value_(again) : null, failed = fail && [value_(fail[0]), ...fail.slice(1)];
        return [name, source, [value_(args), value_(value), !!again, reads, path ?? undefined, { placeholder, asleep, slept, asked, fail: failed }]];
      });
    }
  } catch (error) {
    if (strict || error?.launchFault) throw error;
    say(`document: the checkpoint doesn't read (${error.message}); rendering fresh`);
    return { kept: null, afresh: true };
  }
  // Render fresh, seeding nothing, where the browser's path is not the page's once both are canonical, the query aside
  // (D6): a page a static host serves at another path, its `404.html` or its fallback to `/`, is another location's
  // document, and its answers are another location's. The capture script starts the runtime for such a page at once,
  // by this comparison with the path its checkpoint element names (`data-path`). Both paths keep a mounted build's
  // base. Repeated and trailing slashes make no other page (`canonical_location`, host/web/src/page.rs): put the
  // page's own path in the address bar, as the server redirects to it (D11), since no route matches a path with an
  // empty segment.
  const at = canonical(cp.location).split('?')[0];
  if (documentPath(canonical(location.pathname)) !== documentPath(at)) {
    say(`document: rendered at ${cp.location}, not ${location.pathname}; rendering fresh`);
    return { kept: null, afresh: true };
  }
  // Boot at the rendered path. The first router commit tries to put it in the address bar.
  const alias = location.pathname === at ? null : { from: location.pathname, to: at };
  const kept = new Map();
  // A drive takes what a faulted render left (LLP 1103): what remains of the source rules it carried and the rows
  // those rules settled, shown as the render left them.
  if (driven) for (const k of checkpointFaults(cp, true)) open.add(k);
  const add = (name, source, row) => {
    if (!kept.has(name)) kept.set(name, { source, answers: [], next: 0 });
    const entry = kept.get(name), path = row[4];
    if (path !== undefined) {
      entry.byPath ??= new Map();
      if (!entry.byPath.has(path)) entry.byPath.set(path, []);
      entry.byPath.get(path).push(entry.answers.length);
    }
    entry.answers.push(row);
  };
  answers.forEach(([name, source, args, value], k) =>
    add(name, source, [args, value, open.has(k), readers.has(k), paths.get(k), undefined, effects.has(k)]));
  if (driven) for (const [name, source, row] of faultRows) {
    if ((kept.get(name)?.source ?? source) === source) add(name, source, row);
  }
  return { kept, alias, revalidate: !!cp.revalidate, time: (clock.now = driven ? 0 : cp.time || 0) };
}
// A fault row as the runner reads one (`read_fault_row`, host/web/src/page.rs) and holds it (`FaultRow::valid`,
// runner/src/runner/checkpoint.rs): `again` is a bool or the arguments asked, `fail` null or arguments, code (one of
// `FailureCode::ALL`, runner/src/failure.rs), message, reason and overrun flag.
const FIELDS = new Set(['location', 'time', 'logic', 'answers', 'urls', 'pending', 'open', 'readers', 'effects', 'instances', 'revalidate', ...(!globalThis.__exactProduction ? ['memberKeys', 'faults', 'faultRows'] : [])]),
  bool = x => typeof x === 'boolean',
  str = x => typeof x === 'string',
  bad = msg => { throw new Error(msg); },
  idx = (k, n) => Number.isInteger(k) && k >= 0 && k < n,
  answerRow = row => Array.isArray(row) && row.length === 4 && str(row[0]) && str(row[1]) && Array.isArray(row[2]),
  indexList = (xs, n) => xs === undefined ? [] : Array.isArray(xs) && xs.every(k => idx(k, n)) ? xs : bad('an index past the answers'),
  indexedStrings = (xs, n) => xs === undefined ? [] : Array.isArray(xs) && xs.every(p => Array.isArray(p) && p.length === 2 && idx(p[0], n) && str(p[1])) ? xs : bad('an index past the answers');
function faultRow(row) {
  if (!Array.isArray(row) || row.length !== 9) return false;
  const codes = ['offline', 'timeout', 'refused', 'shape', 'storage', 'error'];
  const [answer, path, placeholder, again, asleep, slept, fail, reads, valueFault] = row, failed = fail !== null;
  return answerRow(answer) &&
    (path === null || str(path)) && [placeholder, asleep, slept, reads, valueFault].every(bool) &&
    (bool(again) || Array.isArray(again)) &&
    (!failed || (Array.isArray(fail) && fail.length === 5 && Array.isArray(fail[0]) && codes.includes(fail[1]) &&
      str(fail[2]) && str(fail[3]) && bool(fail[4]) && (!fail[4] || (fail[1] === 'error' && fail[3] === 'overrun')))) &&
    (valueFault || failed) && !(placeholder && valueFault) && (!asleep || (slept && again === false && !failed)) &&
    !(failed && again !== false);
}
/** A checkpoint value (`push_value`, host/web/src/page.rs) as a runtime value: lists and records are arrays, unit and
 * `none` null, `some(v)` v. A value `read_value` refuses throws. */
const value_ = v => {
  if (v === null || typeof v !== 'object') return v;
  if (Array.isArray(v)) return v.map(value_);
  const [key, more] = Object.keys(v);
  if (key === undefined) return null;
  if (more === undefined) {
    if (key === 'r' && Array.isArray(v.r)) return v.r.map(value_);
    if (key === 's') return value_(v.s);
    if (key === 'n' && ['NaN', 'Infinity', '-Infinity'].includes(v.n)) return Number(v.n);
  }
  throw new Error(`not a value: \`${key}\``);
};
// The queue also carries edits across streamed documents. Only a browser event on this
// control conveys a press. A copied record, a retargeted click or a boolean carries none.
const eventTarget = Object.getOwnPropertyDescriptor(Event.prototype, 'target').get;
const consumedPresses = new WeakSet();
// The element the capture script queued a press at `hit` for: the nearest of its shown ancestors that takes a press,
// or on a page with `portal` a moved element, whose press is its declaration's (portal.js `captured`, LLP 1013.002 D7).
const pressAt = hit => (Portals ? Portals.captured(hit) : hit?.closest('[data-exact-on~="press"]'));
function capturedPress({ type, event, target }) {
  if (type !== 'click' || !event?.isTrusted || consumedPresses.has(event)) return false;
  try {
    if (pressAt(eventTarget.call(event)) !== target) return false;
    if (event.type !== 'click' && !(event.type === 'keydown' && (event.key === 'Enter' || event.key === ' '))) return false;
    consumedPresses.add(event);
    return true;
  } catch { return false; }
}
function replayClick(t, to) {
  const sample = t.sample ?? (t.type === 'click' && t.event?.type === 'click' ? t.event : undefined);
  clickFromInput(Portals ? Portals.replaysAt(to) : to, capturedPress(t), sample);
}

// Written false by build.mjs where the plan lacks a page module, any autofocus binding, or any focus/focusin handler
// (with no external writer that could add one), so the bundler drops the unused bookkeeping.
const PAGE_MODULE = false;
const BOOT_AUTOFOCUS = false;
const EARLY_FOCUS = false;
/** The copy of the early act `t` on `to`, as `early` dispatches any, for an act the page module heard: its
 * `replayed()` (capture.js) is true while this one is dispatched. The capture script's listener, added as that script
 * starts and so ahead of any the module adds, as it loads or in `connect`, puts the copy's event in place of `true` as
 * the dispatch begins, for `replayed(event)`. */
function replay(t, to) {
  globalThis.exact.nativeReplay = true;
  try {
    copy(t, to);
  } finally { globalThis.exact.nativeReplay = false; }
}
/** The copy of the early act `t` on `to`: a press as a click, a focus event as a `FocusEvent` with the element the
 * focus came from, `focusin` bubbling (UI Events, "Focus Event Types"), an edit as its event. */
function copy(t, to) {
  if (t.type === 'click') replayClick(t, to);
  else if (EARLY_FOCUS && (t.type === 'focus' || t.type === 'focusin')) to.dispatchEvent(new FocusEvent(t.type, { bubbles: t.type === 'focusin', composed: true, relatedTarget: t.related }));
  else to.dispatchEvent(new Event(t.type, { bubbles: true }));
}
/** Whether the live connected page module already heard early act `t` (false if `connect` threw and cleared `nativeTopics`). */
const heardByModule = t => !!(t.native && (t.native === true || t.native === globalThis.exact?.nativeTopics));
/** Whether the page module has connected already (via capture.js or native-glue.js). */
const moduleConnected = () => !!(globalThis.exact?.nativeTopics || globalThis.exact?.nativeConnected);
let deferredCopies = null;
function keepModuleCopy(type, to, t) {
  if (PAGE_MODULE && deferredCopies && !moduleConnected()) deferredCopies.push([type, to, t]);
}
function dispatchForModule(kept) {
  for (const [type, to, t] of kept) {
    if (!to.isConnected) continue;
    const ev = type === 'click'
      ? new PointerEvent('click', { bubbles: true, cancelable: true, composed: true, pointerId: -1 })
      : EARLY_FOCUS && (type === 'focus' || type === 'focusin')
        ? new FocusEvent(type, { bubbles: type === 'focusin', composed: true, relatedTarget: t.related })
        : new Event(type, { bubbles: true });
    // Prevent default after the module's listeners so a copy never double-toggles a checkbox or navigates a link.
    const cancel = e => { if (e === ev) e.preventDefault(); };
    if (type === 'click') to.addEventListener('click', cancel);
    ev.$copy = 1;
    try { to.dispatchEvent(ev); }
    finally {
      ev.$copy = 0;
      if (type === 'click') to.removeEventListener('click', cancel);
    }
  }
}
/** The focus's arrival at `to` that the capture script kept (`t`): `focus`, then `focusin`, each while the focus is
 * still there, as the browser sends no `focusin` to a field whose `focus` handler moved the focus on. Only a field the
 * focus is still on has had its autofocus offer. */
function arrive(t, to) {
  for (const type of ['focus', 'focusin']) {
    if (document.activeElement !== to) return;
    if (BOOT_AUTOFOCUS && type === 'focus') markOffered(to);
    if (PAGE_MODULE && heardByModule(t)) replay({ ...t, type }, to);
    else {
      copy({ ...t, type }, to);
      if (PAGE_MODULE) keepModuleCopy(type, to, t);
    }
  }
}

/** Run `f` with focus events unheard (capture.js `quiet`): the runtime's own move of the focus is no act. */
function quietly(f) {
  globalThis.exact.quiet = true;
  try { f(); } finally { globalThis.exact.quiet = false; }
}

let ServedControls, EarlyControls, UnprovenFocus;
function readControlSites(root) {
  const byElement = new WeakMap();
  if (!root?.querySelectorAll) return byElement;
  const found = new Map();
  for (const el of root.querySelectorAll(`[${REPLAY_SITE}]`)) {
    const id = el.getAttribute(REPLAY_SITE);
    const previous = found.get(id);
    // Both elements lose their proof when a served identity was copied.
    const unique = previous === undefined;
    found.set(id, unique ? el : null);
    byElement.set(el, unique ? id : null);
    if (previous) byElement.set(previous, null);
  }
  return byElement;
}
/** What the reader did before the runtime ran (the capture script) and what each edited control showed then, taken
 * before the boot's commit writes the state's values over them; the returned replay runs once the boot stands, with
 * the boot's autofocus `offer`. `rows` is the mount's waiting rows (mount.js `Waiting`). */
function early(rows, root) {
  const served = ServedControls = readControlSites(root);
  const taps = globalThis.exact?.taps?.(EARLY_FOCUS) ?? [];
  let arrival, heard, stay, resting, moved = false, move, offerFn, wasAdopted;
  if (EARLY_FOCUS) {
    arrival = taps.find(t => t.type === 'focus');
    const active = document.activeElement;
    // The browser focuses the first `autofocus` element that can take the focus, from nothing, where the document has
    // no target element (HTML, "flush autofocus candidates"); the capture script marks that arrival `auto` as it comes.
    // Where it is the only act kept (no key, edit or pointer press on the field since) and the focus is still there,
    // the autofocus is the document's: undo it unheard before handlers bind, and the boot's offer makes it again at the
    // reader's viewport once earlier rows apply their bindings (focus.js). Where the offer lands on the same field and
    // a page module heard the browser's focus there, the module hears the offer's as its copy (`replayed(event)` true).
    const parserAuto = BOOT_AUTOFOCUS && taps.length === 1 && arrival?.auto && !arrival.moved && arrival.target === active;
    if (parserAuto) quietly(() => active.blur());
    heard = BOOT_AUTOFOCUS && PAGE_MODULE && parserAuto && heardByModule(arrival);
    // The reader left the focus on the page, which the capture script keeps as an arrival at the body: when the
    // document that recorded the leave is adopted, the offer leaves it there.
    stay = BOOT_AUTOFOCUS && arrival?.target === document.body;
    resting = document.activeElement;
    move = ev => { if (ev.isTrusted && ev.target?.nodeType === 1) moved = true; };
    addEventListener('focus', move, true);
  }
  const edits = new Map();
  for (const t of taps) {
    if (t.type === 'click' || t.type === 'focus') continue;
    const e = t.target;
    edits.set(t, {
      type: e.type,
      files: e.type === 'file' ? e.files : null,
      fallback: [e.value, e.checked, e.selectionStart, e.selectionEnd, e.selectionDirection],
    });
  }
  const targets = new Map(), byAncestor = new WeakMap(), unprovenFocus = UnprovenFocus = new WeakSet();
  for (const { target, site } of taps) {
    if ((site ?? null) !== (served.get(target) ?? null)) unprovenFocus.add(target);
    if (targets.has(target)) continue;
    targets.set(target, target);
    // A rebuild can replace nested waiting rows too.
    if (root?.contains(target)) {
      for (let e = target; e && e !== root; e = e.parentElement) {
        if (!byAncestor.has(e)) byAncestor.set(e, []);
        byAncestor.get(e).push(target);
      }
    }
  }
  EarlyControls = { targets, byAncestor };
  // An unmatched control stays dropped even if a replay listener reconnects its old element.
  const targetFor = t => {
    const to = targets.get(t.target);
    return to === t.target || (typeof t.site === 'string' && t.site === served.get(t.target)) ? to : null;
  };
  const run = () => {
    const waiting = new Set();
    for (const { target } of taps) {
      const x = rows.at(target);
      if (x) waiting.add(x);
    }
    for (const x of waiting) rows.adopt(x);
    EarlyControls = null;
    if (PAGE_MODULE) deferredCopies = [];
    // `moved` becomes true before `offer` when a mount hook or a rebuilt waiting row (`keep`) focused a control,
    // whose `focus` handler may have blurred to `body`; a disabled replacement leaves `moved` false.
    if (BOOT_AUTOFOCUS) {
      offerFn?.((wasAdopted !== false && stay) || moved, heard ? el => {
        if (el !== arrival.target) return false;
        quietly(() => el.focus({ preventScroll: true }));
        arrive(arrival, el);
        return true;
      } : null);
    }
    for (const t of taps) {
      if (EARLY_FOCUS && t.type === 'focus') {
        const to = targetFor(t);
        if (!moved && to === resting && to !== document.body && focusable(to)) arrive(t, to);
        continue;
      }
      const to = targetFor(t), edit = edits.get(t);
      const why = !to ? 'its control could not be matched' : !to.isConnected ? 'its element is gone' : edit && edit.type !== to.type ? 'its control type changed' : '';
      if (why) {
        say(`document: an early ${t.type} was dropped (${why})`);
        continue;
      }
      const s = t.s === undefined ? edit?.fallback : t.s;
      if (s) {
        if (!t.k) carry(s, to, edit?.files);
        // Setting a value moves the caret to its end.
        if (document.activeElement === to && (!t.k || to.value === s[0])) select(s, to);
      }
      // The page module heard an act kept after it connected (`native`) whose event has the copy's type. A key kept
      // as a press was no click to it, so that copy is the first it hears.
      if (PAGE_MODULE && heardByModule(t) && (t.event ?? t).type === t.type) replay(t, to);
      else if (t.type === 'click') {
        const target = PAGE_MODULE ? (Portals ? Portals.replaysAt(to) : to) : null;
        replayClick(t, to);
        if (PAGE_MODULE) keepModuleCopy('click', target, t);
      } else {
        to.dispatchEvent(new Event(t.type, { bubbles: true }));
        if (PAGE_MODULE) keepModuleCopy(t.type, to, t);
      }
    }
    if (PAGE_MODULE) {
      const kept = deferredCopies.splice(0);
      deferredCopies = null;
      if (!moduleConnected() && globalThis.exact && (kept.length || document.head?.querySelector('meta[name=exact-native]'))) {
        const ac = new AbortController();
        const record = ev => {
          if (ev.$copy || moduleConnected()) return;
          const target = ev.target;
          if (!(target instanceof Element) || (!root?.contains(target) && !target.closest('[data-exact-portal]'))) return;
          if (ev.type === 'click') {
            if (ev.button || target.closest('a[href]')) return;
            const press = pressAt(target);
            if (!press) return;
            kept.push(['click', press, null]);
          } else {
            kept.push([ev.type, target, ev.type === 'focus' || ev.type === 'focusin' ? { related: ev.relatedTarget } : null]);
          }
        };
        for (const type of ['click', 'input', 'change', ...(EARLY_FOCUS ? ['focus', 'focusin'] : [])]) {
          document.addEventListener(type, record, { capture: true, signal: ac.signal });
        }
        globalThis.exact.nativeFlush = (deliver = true) => {
          ac.abort();
          globalThis.exact.nativeFlush = null;
          if (deliver !== false) dispatchForModule(kept.splice(0));
          else kept.length = 0;
        };
      }
    }
    // The focus and the pointer may rest on a waiting row, with no sign of either to come.
    const over = document.querySelectorAll(':hover');
    for (const e of [document.activeElement, over[over.length - 1]]) {
      const x = e && rows.at(e);
      if (x) rows.adopt(x);
    }
    rows.done();
  };
  return EARLY_FOCUS
    ? (offer, adopted) => {
        offerFn = offer;
        wasAdopted = adopted;
        try {
          if (offer !== null) run();
          else EarlyControls = null;
        } finally { removeEventListener('focus', move, true); }
      }
    : run;
}
/** What the reader left in the control (`s` = `[value, checked, selectionStart, selectionEnd, selectionDirection]`),
 * shown by `to`. */
function carry(s, to, files) {
  if (to.type === 'checkbox' || to.type === 'radio') {
    if (to.checked !== s[1]) to.checked = s[1];
  } else if (to.type !== 'file') {
    if (to.value !== s[0]) to.value = s[0];
  } else if (files && to.files !== files) {
    to.files = files;
  }
}
function select(s, to) {
  try {
    if (typeof s[2] === 'number' && typeof to.selectionStart === 'number') to.setSelectionRange(s[2], s[3], s[4]);
  } catch {}
}
const FOCUS_ATTRS = ['id', 'data-testid', 'name', 'aria-label', 'aria-labelledby', 'data-exact-on', 'role'];
function focusName(e) {
  const label = e.isContentEditable || e.matches('input, textarea, select, a[href]:not([data-exact-on])') ? null : e.textContent;
  return JSON.stringify([e.namespaceURI, e.localName, e.type, authoredHref(e),
    FOCUS_ATTRS.map(k => e.getAttribute(k)), label]);
}
/** Snapshot the rendered identity and focus before adoption writes attributes or moves the caret. */
function keep(old) {
  const els = Array.isArray(old) ? old : [old];
  if (!els.length) return;
  const doc = els[0].ownerDocument, active = doc.activeElement;
  const focusEl = !UnprovenFocus?.has(active) ? els.find(e => e.contains(active)) : null;
  const focused = !!focusEl;
  const queued = EarlyControls;
  let targets = null;
  if (queued) {
    for (const e of els) {
      const list = queued.byAncestor.get(e);
      if (list) (targets ??= []).push(...list);
    }
  }
  if (!focused && !targets) return;
  const focusId = focused ? ServedControls?.get(active) : undefined;
  const fallback = focused && focusId === undefined
    ? focusAt(focusEl, active, Array.isArray(old) ? els.indexOf(focusEl) : -1) : null;
  const selection = focused ? [,, active.selectionStart, active.selectionEnd, active.selectionDirection] : null;
  return (frag, sites) => {
    const replacement = id => {
      const to = sites.get(id);
      return to && frag.contains(to) ? to : null;
    };
    if (targets) for (const target of targets) queued.targets.set(target, replacement(ServedControls.get(target)));
    const to = focusId !== undefined ? replacement(focusId) : fallback?.(frag);
    return () => {
      if (!to?.focus || doc.activeElement !== doc.body) return false;
      to.focus({ preventScroll: true });
      if (doc.activeElement !== to) return false;
      select(selection, to);
      return true;
    };
  };
}
// Browser navigation may continue at a matching tab stop when a checkpoint has no identity for it.
function focusAt(old, active, index = -1) {
  const path = [], name = focusName(active);
  for (let e = active; e !== old; e = e.parentElement)
    path.push(Array.prototype.indexOf.call(e.parentElement.children, e));
  return frag => {
    let to = index >= 0 ? frag.children[index] : (frag.childNodes.length === 1 ? frag.firstElementChild : null);
    for (let i = path.length - 1; i >= 0 && to; i--) to = to.children[path[i]];
    return to && focusName(to) === name ? to : null;
  };
}
// The reader's pointer or focus reaching a row that waits for its adoption slice adopts it (mount.js, "Adoption in
// slices"), so that the press, key or edit that follows is the browser's own on the plan's row, and a field the focus
// reaches hears both its `focus` and its `focusin`: the first of the two adopts the row. That matters where the row is
// no longer the plan's projection and adopting builds it afresh: Chromium and WebKit send a mouse press no click once
// its target has left the document, and a key or an edit goes only to the element that held the focus when it
// began. A finger's touch is its own first sign, and its click goes to the element under it as it lifts. The acts
// adopt too, for one that no sign came before (a script's, an assistive tool's, a press with no pointer move before
// it): on a row built afresh that act is lost, as its target has left the document. The journal says so, nothing
// above the row hears it, and the browser does nothing more with it: it would follow a link that has left the document.
const SIGNS = ['pointerover', 'focusin', 'pointerdown', 'mousedown', 'touchstart', 'click', 'keydown', 'beforeinput', 'input', 'change'],
  LOST = new Set(['click', 'keydown', 'beforeinput', 'input', 'change']);
if (EARLY_FOCUS) SIGNS.unshift('focus');
let Rows = null, droppedFocus = null;
/** Adopt the waiting `rows` under `root` as the reader reaches them; with no rows, stop. */
function hear(root, rows) {
  Rows = rows;
  if (EARLY_FOCUS && !rows) droppedFocus = null;
  // A waiting row must never make the page's touches wait for script: only an act that may be lost is cancelable here.
  for (const t of SIGNS) root?.[rows ? 'addEventListener' : 'removeEventListener'](t, reach, { capture: true, passive: !LOST.has(t) });
}
function reach(ev) {
  if (PAGE_MODULE && ev.$copy) return;
  if (EARLY_FOCUS) {
    if (ev.type === 'focusin' && ev.target === droppedFocus) {
      droppedFocus = null;
      ev.stopImmediatePropagation();
      return;
    }
    droppedFocus = null;
  }
  const rows = Rows, x = rows.at(ev.target);
  if (!BOOT_AUTOFOCUS && !x) return;
  const focus = EARLY_FOCUS ? ev.type === 'focus' || ev.type === 'focusin' : ev.type === 'focusin';
  const rebuilt = BOOT_AUTOFOCUS ? x && rows.adopt(x, true) : rows.adopt(x, true);
  if (!BOOT_AUTOFOCUS || x) rows.done();
  if (EARLY_FOCUS && focus && x && !rebuilt && (document.activeElement !== ev.target || !focusable(ev.target))) {
    // Adopting the row took the focus from the field, or left it where it cannot be (its binding disables, hides or
    // inerts it): the field does not hear a focus it does not keep, nor does an ancestor hear `focusin`.
    if (ev.type === 'focus') droppedFocus = ev.target;
    ev.stopImmediatePropagation();
    if (document.activeElement === ev.target && globalThis.exact) quietly(() => ev.target.blur());
    return;
  }
  // The focus came to the field before the boot's offer, which no longer moves it (focus.js).
  if (BOOT_AUTOFOCUS && focus && document.activeElement === ev.target && focusable(ev.target)) markOffered(ev.target);
  if (!rebuilt) return;
  // The focus moved with its row (`keep`), whose control heard its own arrive.
  if (!focus && !LOST.has(ev.type)) return;
  ev.stopImmediatePropagation();
  if (!focus) ev.preventDefault();
  if (!focus || !rebuilt.focus) say(`document: ${ev.type === 'input' ? 'an' : 'a'} ${ev.type} was dropped (its row was built afresh)`);
}
