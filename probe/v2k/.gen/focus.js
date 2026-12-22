// `autofocus` at mount on the JS target (LLP 1035.000 D9; LLP 1102 §3.19), as the wasm host's
// focusController (host/web/navigation.js): after each commit, the first autofocus field not yet
// offered that is shown, enabled and not inert is offered once, and takes the focus when the focus
// is on the body or on the control just pressed (an `if` that mounts a field after a tap).
// A carried restart (checkpoint.js, which holds `focus` while it rebuilds) marks every field it
// rebuilt offered (`offerAll`), so none takes the focus later; a fresh boot's hidden or disabled
// field may still take it when it is shown. A commit looks only while a field may be waiting: one
// was built or bound since the last look, or that look passed one not yet offered.
import { inertAncestor, treeWatch } from './navigation.js';
// False where the plan cannot carry an `autofocus` field or early focus on a rendered document (build.mjs): boot needs
// no autofocus tracking, deferred offer, waiting-row tracking, or mount-abort cleanup, and the bundler drops what they gate.
export const AUTOFOCUS = false;
export const BOOT_AUTOFOCUS = false;
export const EARLY_FOCUS = false;
const offered = AUTOFOCUS ? new WeakSet() : null;
const postBoot = BOOT_AUTOFOCUS ? new WeakSet() : null;
// `take`: while the boot's offer waits (`bootMode` 'focus'), what delivers the browser's own autofocus that the page
// module heard, where the offer lands on its field (page-checkpoint.js `early`); null otherwise.
let restarting = false, looking = true, waiting = null, inBoot = null, bootMode = null, take = null;
const candidates = '[autofocus], [data-autofocus="true"]';
const candidatesCache = AUTOFOCUS ? new WeakMap() : null;
function autofocusCandidates(root) {
  if (!root?.querySelectorAll) return [];
  if (!globalThis.MutationObserver?.prototype.takeRecords) return root.querySelectorAll(candidates);
  const watch = treeWatch(root);
  const gen = watch.generation('autofocus', 'data-autofocus');
  const cached = candidatesCache.get(root);
  if (cached && cached.gen === gen) return cached.list;
  const native = watch.carrying('autofocus');
  const data = watch.carrying('data-autofocus').filter(el => el.getAttribute('data-autofocus') === 'true');
  let list;
  if (!data.length) list = native;
  else if (!native.length) list = data;
  else list = [...new Set([...native, ...data])].sort((a, b) => (a.compareDocumentPosition(b) & 4 ? -1 : 1));
  candidatesCache.set(root, { gen, list });
  return list;
}

/** `mount.js` reports rows still waiting for their adoption slice (`wait`) and whether boot or lazy adoption is
 * currently constructing or adopting nodes (`booting`): `wait()` whether any remain, `wait(el)` whether one precedes
 * or contains `el`, and `wait(el, true)` whether one contains `el`. */
export const waitRows = (wait, booting = null) => {
  if (!AUTOFOCUS) return;
  waiting = wait;
  inBoot = booting;
};

/** Classify adopted initial boot candidates while suppressing the boot offer: focusable ones are marked offered,
 * and unfocusable ones move to `postBoot` so a later commit that shows or enables them still focuses them. */
function suppress(root) {
  if (!root?.querySelectorAll) return;
  for (const el of autofocusCandidates(root)) {
    if (offered.has(el) || postBoot.has(el)) continue;
    if (waiting?.(el, true)) { looking = true; continue; }
    if (focusable(el)) offered.add(el);
    else { postBoot.add(el); looking = true; }
  }
}

/** End a waiting boot offer (`bootMode` 'focus' -> 'suppress') and classify already-adopted boot candidates. */
function endBootOffer(root) {
  bootMode = 'suppress';
  take = null;
  suppress(root);
  if (!waiting?.()) bootMode = null;
}

/** The focus reached `el` other than by an offer (an early arrival delivered in place, a rebuilt row's control, the
 * reader on a waiting row): an autofocus field there has had its offer, and a boot offer still waiting is moot. A field
 * that is no candidate yet keeps its offer for when its `autofocus` becomes true. */
export const markOffered = (el, root = rootOf()) => {
  if (!AUTOFOCUS) return;
  if (el.matches(candidates)) offered.add(el);
  if (bootMode === 'focus') endBootOffer(root);
};

/** Fulfill a waiting boot offer (`bootMode` 'focus') on `el`, using `take` where the page module heard it. */
function deliver(el, by = null) {
  const active = document.activeElement, t = take;
  bootMode = take = null;
  offered.add(el);
  if ((!active || active === document.body || active === by) && !t?.(el)) el.focus({ preventScroll: true });
}

/** Run the boot's `autofocus` pass, and again as adoption slices progress or finish (mount.js `slice`, `lazyDone`). */
export function resumeAutofocus(root = rootOf()) {
  if (!AUTOFOCUS || restarting || !bootMode || !root?.querySelectorAll) return;
  const pending = !!waiting?.();
  if (bootMode === 'suppress') {
    suppress(root);
    if (!pending) bootMode = null;
    return;
  }
  looking = false;
  for (const el of autofocusCandidates(root)) {
    if (offered.has(el)) continue;
    looking = true;
    if (waiting?.(el)) return;
    if (!focusable(el)) continue;
    deliver(el);
    return;
  }
  if (!pending) bootMode = take = null;
}

/** A carried boot must not enqueue the browser's own autofocus candidates. */
export function restartAutofocus() { if (AUTOFOCUS) restarting = true; }

/** A field built or bound since the last look may be waiting: the next commit looks. */
export const mayFocus = () => {
  if (AUTOFOCUS) looking = true;
};

/** Keep the authored prop while a carried boot suppresses its DOM behavior. */
export function autofocusProp(el, on) {
  if (!AUTOFOCUS) return;
  mayFocus();
  if (BOOT_AUTOFOCUS) {
    const was = el.hasAttribute('autofocus') || el.getAttribute('data-autofocus') === 'true';
    if (on && !was && !inBoot?.()) postBoot.add(el);
    else if (!on) postBoot.delete(el);
  }
  el.toggleAttribute('autofocus', on && !restarting);
  if (on && !restarting) el.removeAttribute('data-autofocus');
  else if (el.getAttribute('data-autofocus') !== String(on)) el.setAttribute('data-autofocus', String(on));
}
/** A Markdown editor's element replaces its textarea and copies its attributes: it keeps the field's offer. */
export const replaced = (from, to) => {
  if (!AUTOFOCUS) return;
  if (offered.has(from)) offered.add(to);
  if (BOOT_AUTOFOCUS && postBoot.has(from)) postBoot.add(to);
};

/** The press a pointer is dispatching (a click with `detail` > 0: a key's activation keeps the
 * focus where it is, as the wasm host's): its own work may hand the pressed control's focus to a
 * field it mounts — the dispatch's synchronous commits (a due `then` the event runs first among
 * them) and a tree update it handed to a view transition (shared.js holds it and runs it `within`
 * that press). Nothing else may: not after that work has run, not an unrelated commit meanwhile,
 * and not once a later key, or a pointer on another control, supersedes the press, as the wasm
 * host's `pointerTarget` lasts only through `press()` (Charlie, 2026-10-07: no wall-clock window). */
const live = AUTOFOCUS ? new Set() : null; // the presses whose work may still run (each held until it has)
let dispatching = null; // the press whose synchronous dispatch is running
let running = null; // the press a held tree update runs for
const release = (token) => () => { if (--token.n === 0) live.delete(token); };
// A key supersedes every live press; a pointer, each press of another control.
const supersede = (ev) => {
  for (const token of live) if (ev.type === 'keydown' || !token.el.contains?.(ev.target)) { token.dead = true; live.delete(token); }
};
let listening = false;
export function press(el) {
  if (!AUTOFOCUS) return () => {};
  if (!listening && globalThis.document?.addEventListener) {
    listening = true;
    for (const kind of ['pointerdown', 'keydown']) document.addEventListener(kind, supersede, true);
  }
  const token = { el, n: 1, dead: false }, was = dispatching, done = release(token);
  live.add(token);
  dispatching = token;
  return () => { dispatching = was; done(); };
}
/** The press whose work is running now, kept for a tree update that work deferred; null when no
 * press's work is running (an unrelated commit holds nothing). */
export function hold() {
  if (!AUTOFOCUS) return null;
  const token = running ?? dispatching;
  if (!token || token.dead) return null;
  token.n++;
  return { token, release: release(token) };
}
/** Run a deferred tree update with the press that deferred it, then let that press go. */
export function within(held, f) {
  if (!AUTOFOCUS || !held) return f();
  const was = running;
  running = held.token;
  try { return f(); } finally { running = was; held.release(); }
}

const rootOf = () => globalThis.document?.getElementById?.('exact-root');
/** Whether `el` can take the focus as the plan shows it: rendered, visible, enabled and not inert. */
// Fast-reject closed `<dialog>` ancestors before `getClientRects()` so autofocus candidates inside unshown dialogs
// do not force synchronous style/layout on every boot or commit.
const inClosedDialog = el => {
  for (let n = el.parentElement; n; n = n.parentElement) {
    if (n.localName === 'dialog' && !n.hasAttribute('open')) return true;
  }
  return false;
};
export const focusable = el =>
  (AUTOFOCUS || EARLY_FOCUS) && !inClosedDialog(el) && el.getClientRects().length > 0 && !inertAncestor(el) && !el.matches(':disabled') && getComputedStyle(el).visibility === 'visible';

/** Boot's own `autofocus` pass on a page whose plan renders a document (mount.js), run by its early acts' replay
 * (page-checkpoint.js `early`). `stay` is true when the reader left focus on `body` on an adopted rendered page before
 * the runtime ran. When `stay` is true or focus already rests on a non-body element, every focusable initial boot
 * candidate is marked offered without moving focus (including candidates in rows still waiting for adoption slices:
 * `bootMode` 'suppress'). Otherwise the first eligible candidate takes the focus once the rows before it have adopted
 * (`bootMode` 'focus'), through `heard` where it is given (`take`). */
export function bootAutofocus(stay, heard, root = rootOf()) {
  if (!AUTOFOCUS || !BOOT_AUTOFOCUS || restarting || !root?.querySelectorAll) return;
  const active = document.activeElement;
  bootMode = stay || (active && active !== document.body) ? 'suppress' : 'focus';
  take = bootMode === 'focus' ? heard : null;
  resumeAutofocus(root);
}

/** Offer the first eligible autofocus candidate after a commit, and a boot's on a page whose plan renders none. */
export function autofocus(root = rootOf()) {
  if (!AUTOFOCUS) return;
  const token = running ?? dispatching, by = token && !token.dead ? token.el : null;
  if (restarting || !looking || !root?.querySelectorAll) return;
  looking = false;
  for (const el of autofocusCandidates(root)) {
    if (offered.has(el)) continue;
    looking = true;
    if (BOOT_AUTOFOCUS && bootMode === 'suppress' && !postBoot.has(el)) {
      if (!waiting?.(el, true)) {
        if (focusable(el)) offered.add(el);
        else postBoot.add(el);
      }
      continue;
    }
    if (BOOT_AUTOFOCUS && (postBoot.has(el) ? waiting?.(el, true) : waiting?.(el))) continue;
    if (!focusable(el)) continue;
    if (BOOT_AUTOFOCUS && bootMode === 'focus' && !postBoot.has(el)) {
      deliver(el, by);
      return;
    }
    offered.add(el);
    const active = document.activeElement;
    if (!active || active === document.body || active === by) {
      if (BOOT_AUTOFOCUS && bootMode === 'focus') endBootOffer(root);
      el.focus({ preventScroll: true });
    } else if (BOOT_AUTOFOCUS && bootMode === 'focus') {
      endBootOffer(root);
    }
    return;
  }
  if (BOOT_AUTOFOCUS && bootMode && !waiting?.()) bootMode = take = null;
}

/** A carried restart's rebuilt fields: none takes the focus later. */
export function offerAll(root = rootOf()) {
  if (!AUTOFOCUS) return;
  if (root?.querySelectorAll) for (const el of autofocusCandidates(root)) offered.add(el);
  restarting = false;
  if (BOOT_AUTOFOCUS) bootMode = take = null;
}
