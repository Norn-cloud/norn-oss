import { admitsFetchHop, admitsNetwork, admitsSecret, admittingGrant, bundledAsset, coversPath, createGrantSet, fetchConnectSrc, grantError, grantWords, hasGrant, isCloudMetadata, isLocalNetwork, isLoopback, isSelfGrant, keepaliveRefusal, knownFolderPath, rawGrantText, sameGrantDeclaration, sameOriginRequest, scopedGrantSet, selfWithoutPage, socketProtocols, timeoutRefusal, trimGrant, unionGrantSets } from "./grant-admission.js";
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/lists.js
let hasEl;
let hasFn;
let getEl;
let getFn;
let matchEl;
let matchFn;
let childEl;
let childrenGet;
let parentElCtor;
let parentElGet$1;
let parentNodeCtor;
let parentNodeGet;
let nodeTypeCtor;
let nodeTypeGet$1;
const hasAttr = (el, name) => {
	if (!el) return false;
	const E = globalThis.Element;
	if (E && el instanceof E) {
		if (hasEl !== E) {
			hasEl = E;
			hasFn = E.prototype?.hasAttribute ?? null;
		}
		if (hasFn) return hasFn.call(el, name);
	}
	return !!el.hasAttribute?.(name);
};
const getAttr = (el, name) => {
	if (!el) return null;
	const E = globalThis.Element;
	if (E && el instanceof E) {
		if (getEl !== E) {
			getEl = E;
			getFn = E.prototype?.getAttribute ?? null;
		}
		if (getFn) return getFn.call(el, name);
	}
	return el.getAttribute?.(name) ?? null;
};
const matchesEl = (el, sel) => {
	if (!el) return false;
	const E = globalThis.Element;
	if (E && el instanceof E) {
		if (matchEl !== E) {
			matchEl = E;
			matchFn = E.prototype?.matches ?? null;
		}
		if (matchFn) return matchFn.call(el, sel);
	}
	return !!el.matches?.(sel);
};
const parentEl = (el) => {
	if (!el) return null;
	const N = globalThis.Node;
	if (N && el instanceof N) {
		if (parentElCtor !== N) {
			parentElCtor = N;
			parentElGet$1 = N.prototype ? Object.getOwnPropertyDescriptor(N.prototype, "parentElement")?.get ?? null : null;
		}
		if (parentElGet$1) return parentElGet$1.call(el);
	}
	return el.parentElement ?? null;
};
const childrenOf = (el) => {
	if (!el) return [];
	const E = globalThis.Element;
	if (E && el instanceof E) {
		if (childEl !== E) {
			childEl = E;
			childrenGet = E.prototype ? Object.getOwnPropertyDescriptor(E.prototype, "children")?.get ?? null : null;
		}
		if (childrenGet) return childrenGet.call(el);
	}
	return el.children ?? [];
};
const parentNodeOf$1 = (el) => {
	if (!el) return null;
	const N = globalThis.Node;
	if (N && el instanceof N) {
		if (parentNodeCtor !== N) {
			parentNodeCtor = N;
			parentNodeGet = N.prototype ? Object.getOwnPropertyDescriptor(N.prototype, "parentNode")?.get ?? null : null;
		}
		if (parentNodeGet) return parentNodeGet.call(el);
	}
	return el.parentNode ?? null;
};
const nodeTypeOf$1 = (el) => {
	if (!el) return 0;
	const N = globalThis.Node;
	if (N && el instanceof N) {
		if (nodeTypeCtor !== N) {
			nodeTypeCtor = N;
			nodeTypeGet$1 = N.prototype ? Object.getOwnPropertyDescriptor(N.prototype, "nodeType")?.get ?? null : null;
		}
		if (nodeTypeGet$1) return nodeTypeGet$1.call(el);
	}
	return el.nodeType ?? 0;
};
const leaving = (el) => hasAttr(el, "data-exiting");
function markLeaving(el) {
	el.setAttribute("data-exiting", "");
	el.setAttribute("aria-hidden", "true");
	el.inert = true;
	for (const n of [el, ...el.querySelectorAll("[id]")]) {
		n.exactExitId = n.id;
		n.removeAttribute("id");
	}
	el.addEventListener("focusout", (event) => event.stopPropagation());
}
const live = (el) => {
	for (let n = el; n; n = parentEl(n)) if (leaving(n)) return false;
	return true;
};
const listRow = (el) => [...el.children].find((c) => !leaving(c));
function viewChildren(el) {
	return [...el?.children ?? []].flatMap((c) => hasAttr(c, "data-exact-list-item") ? [listRow(c)].filter(Boolean) : [c]);
}
const liveChildren = (el) => viewChildren(el).filter((child) => !leaving(child));
function viewParent(el) {
	const p = parentEl(el);
	return hasAttr(p, "data-exact-list-item") ? parentEl(p) : p;
}
const listOwner = (p) => p?.$listOwner ?? (p?.hasAttribute?.("data-exact-list") ? p : null);
const concreteRole = /^(?:alert|alertdialog|application|article|banner|blockquote|button|caption|cell|checkbox|code|columnheader|combobox|comment|complementary|contentinfo|definition|deletion|dialog|directory|doc-abstract|doc-acknowledgments|doc-afterword|doc-appendix|doc-backlink|doc-biblioentry|doc-bibliography|doc-biblioref|doc-chapter|doc-colophon|doc-conclusion|doc-cover|doc-credit|doc-credits|doc-dedication|doc-endnote|doc-endnotes|doc-epigraph|doc-epilogue|doc-errata|doc-example|doc-footnote|doc-foreword|doc-glossary|doc-glossref|doc-index|doc-introduction|doc-noteref|doc-notice|doc-pagebreak|doc-pagefooter|doc-pageheader|doc-pagelist|doc-part|doc-preface|doc-prologue|doc-pullquote|doc-qna|doc-subtitle|doc-tip|doc-toc|document|emphasis|feed|figure|form|generic|graphics-document|graphics-object|graphics-symbol|grid|gridcell|group|heading|image|img|insertion|link|list|listbox|listitem|log|main|mark|marquee|math|menu|menubar|menuitem|menuitemcheckbox|menuitemradio|meter|navigation|none|note|option|paragraph|presentation|progressbar|radio|radiogroup|region|row|rowgroup|rowheader|scrollbar|search|searchbox|sectionfooter|sectionheader|separator|slider|spinbutton|status|strong|subscript|suggestion|superscript|switch|tab|table|tablist|tabpanel|term|textbox|time|timer|toolbar|tooltip|tree|treegrid|treeitem)$/i;
const listRole = (el) => {
	const r = el.getAttribute("role");
	return r === "list" || r === "listitem" || r === "directory" ? r : r?.split(/[\t\n\f\r ]+/).find((r) => concreteRole.test(r))?.toLowerCase();
};
const listOwnerRole = (el) => !el || !el.hasAttribute("role") ? "list" : listRole(el);
function listItemRole(ownerRole, rowRole, fixed = false) {
	return !fixed && (ownerRole === "list" || ownerRole === "directory") && rowRole !== "listitem" ? "listitem" : "presentation";
}
function listItem(el, owner) {
	const p = el.parentElement;
	owner ??= listOwner(p?.hasAttribute("data-exact-list-item") ? p.parentNode : p);
	const marker = el.localName === "dialog" || el.hasAttribute("popover") ? "layer" : "";
	const role = listItemRole(listOwnerRole(owner), listRole(el), el.$collectionFixed || p?.$collectionFixed);
	if (p?.hasAttribute("data-exact-list-item")) {
		if (p.getAttribute("data-exact-list-item") !== marker) p.setAttribute("data-exact-list-item", marker);
		if (p.getAttribute("role") !== role) p.setAttribute("role", role);
		return p;
	}
	const w = document.createElement("div");
	w.setAttribute("role", role);
	w.setAttribute("data-exact-list-item", marker);
	w.style.setProperty("display", "contents");
	w.append(el);
	return w;
}
const itemRoles = new Map([
	["list", ["listitem"]],
	["directory", ["listitem"]],
	["listbox", ["option"]],
	["menu", [
		"menuitem",
		"menuitemcheckbox",
		"menuitemradio"
	]],
	["menubar", [
		"menuitem",
		"menuitemcheckbox",
		"menuitemradio"
	]],
	["grid", ["row"]],
	["tablist", ["tab"]],
	["radiogroup", ["radio"]],
	["feed", ["article"]]
]);
const menuItemSelector = "button, a[href], [data-exact-menuitem]";
const FOCUSABLE_MENU_NATIVE = "button, a[href], area[href], input:not([type=\"hidden\"]), select, textarea, details > summary:first-of-type, iframe, audio[controls], video[controls], [contenteditable]:not([contenteditable=\"false\"])";
const TABINDEX = /^\s*[+-]?\d+/;
const menuRowFocusable = (el) => {
	if (!el) return false;
	if (matchesEl(el, FOCUSABLE_MENU_NATIVE)) return true;
	const ti = getAttr(el, "tabindex");
	return ti !== null && TABINDEX.test(ti);
};
const isDisabled = (el) => hasAttr(el, "disabled") || globalThis.Element && el instanceof Element && matchesEl(el, ":disabled");
const rowFocusable = (el) => {
	const tag = el.localName;
	if (tag === "input" || tag === "button" || tag === "select" || tag === "textarea") return !isDisabled(el) && (tag !== "input" || getAttr(el, "type")?.toLowerCase() !== "hidden");
	const ce = getAttr(el, "contenteditable");
	if (ce !== null && ce.toLowerCase() !== "false") return true;
	const ti = getAttr(el, "tabindex");
	return ti !== null && TABINDEX.test(ti);
};
const menuItemMark = "data-exact-menuitem";
const nativeMenuItem = (el) => el.matches("button, a[href]");
function parentElementOf(node) {
	let parent = parentNodeOf$1(node) ?? node?.$parent;
	while (nodeTypeOf$1(parent) === 11) parent = parent.$parent;
	return nodeTypeOf$1(parent) === 1 ? parent : null;
}
function menuAncestor(el, wrapper, owner) {
	for (let parent = parentElementOf(el); parent; parent = parent === wrapper ? owner ?? parentElementOf(parent) : parentElementOf(parent)) {
		const role = getAttr(parent, "role");
		if (role === "menu") return true;
		if (role?.startsWith("menuitem") || matchesEl(parent, "[popover], dialog, button, a[href]")) break;
	}
	return false;
}
function writeMenuItemRole(el, wrapper, owner) {
	if (!el?.matches(menuItemSelector)) return;
	if (el.hasAttribute(menuItemMark) && el.getAttribute("role") !== "menuitem") el.removeAttribute(menuItemMark);
	const ours = el.hasAttribute(menuItemMark);
	if (!ours && el.hasAttribute("role")) return;
	const item = nativeMenuItem(el) && menuAncestor(el, wrapper, owner);
	if (item === ours) return;
	if (item) el.setAttribute("role", "menuitem");
	else el.removeAttribute("role");
	el.toggleAttribute(menuItemMark, item);
}
const authorRole = (el) => {
	el.removeAttribute(menuItemMark);
	delete el.$gripRole;
};
const projectedRole = (el) => el.hasAttribute(menuItemMark) || el.hasAttribute("data-exact-dialog") || !!el.$gripRole;
function syncMenuItem(el) {
	const wrapper = virtualRowFor(el);
	const row = wrapper && listRow(wrapper);
	const id = getAttr(el, "id");
	if (wrapper?.$listPosition && (el === row || id && getAttr(row, "swipeContent") === id)) syncVirtualRow(wrapper);
	else writeMenuItemRole(el);
}
function markMenuItems(root) {
	for (const el of root.getElementsByTagName("*")) if (el.localName === "button" || el.localName === "a") syncMenuItem(el);
}
const virtualRowRoleAttr = (name) => name === "role" || name === "id" || name === "swipeContent" || name === "type" || name === "href" || name === "popover" || name === "tabindex" || name === "disabled" || name === "contenteditable";
function rowRole(el) {
	if (!el) return;
	const authored = listRole(el);
	const implicit = el.localName === "input" && getAttr(el, "type")?.toLowerCase() === "radio" ? "radio" : el.localName === "article" ? "article" : void 0;
	if (authored === "none" || authored === "presentation") return implicit && rowFocusable(el) ? implicit : authored;
	return authored ?? implicit;
}
function containingVirtualRow(el) {
	for (let node = el; node; node = parentEl(node)) if (hasAttr(node, "data-listitemkey")) return node;
}
function swipeContents(wrapper, row) {
	const name = getAttr(row, "swipeContent");
	if (!name) return [];
	const found = [];
	for (const content of row.getElementsByTagName("*")) if (getAttr(content, "id") === name && containingVirtualRow(content) === wrapper && live(content)) found.push(content);
	return found;
}
function roleBearer(wrapper, ownerRole, wrapperRole, row, swipe) {
	if (wrapperRole === "listitem") return wrapper;
	const roles = itemRoles.get(ownerRole);
	if (roles?.includes(rowRole(row))) return row;
	return roles?.includes(rowRole(swipe)) ? swipe : null;
}
function virtualRowFor(el) {
	const wrapper = containingVirtualRow(el);
	if (!wrapper || el === wrapper) return wrapper;
	const row = listRow(wrapper);
	if (el === row || row?.hasAttribute("swipeContent")) return wrapper;
}
const positionAttrs = ["aria-posinset", "aria-setsize"];
const renderedPosition = "data-exact-list-position";
function adoptVirtualRowPosition(el) {
	if (!el.hasAttribute(renderedPosition)) return;
	if (!globalThis.__exactRender) el.removeAttribute(renderedPosition);
	const wrapper = containingVirtualRow(el);
	if (wrapper) {
		wrapper.$listRoleBearer = el;
		el.$listRoleOwner = wrapper;
	}
}
function clearVirtualRowBearer(wrapper) {
	const previous = wrapper.$listRoleBearer;
	if (!previous) return;
	wrapper.$listRoleBearer = null;
	if (previous.$listRoleOwner === wrapper) {
		previous.$listRoleOwner = null;
		for (const attr of positionAttrs) previous.removeAttribute(attr);
		if (globalThis.__exactRender) previous.removeAttribute(renderedPosition);
		if (!wrapper.contains(previous)) writeMenuItemRole(previous);
	}
}
function syncVirtualRow(wrapper, owner = parentElementOf(wrapper)) {
	const position = wrapper.$listPosition;
	if (!position || !owner || leaving(wrapper)) {
		if (wrapper.$listRoleBearer && (!leaving(wrapper) || !wrapper.contains(wrapper.$listRoleBearer))) clearVirtualRowBearer(wrapper);
		return;
	}
	const ownerRole = listOwnerRole(owner), row = listRow(wrapper);
	const role = listItemRole(ownerRole, row && listRole(row));
	if (wrapper.getAttribute("role") !== role) wrapper.setAttribute("role", role);
	const swipes = swipeContents(wrapper, row);
	writeMenuItemRole(row, wrapper, owner);
	for (const content of swipes) writeMenuItemRole(content, wrapper, owner);
	const bearer = position[0] == null || position[1] == null ? null : roleBearer(wrapper, ownerRole, role, row, swipes[0] ?? null);
	if (wrapper.$listRoleBearer !== bearer) {
		clearVirtualRowBearer(wrapper);
		if (bearer) {
			if (bearer.$listRoleOwner && bearer.$listRoleOwner !== wrapper && bearer.$listRoleOwner.$listRoleBearer === bearer) bearer.$listRoleOwner.$listRoleBearer = null;
			wrapper.$listRoleBearer = bearer;
			bearer.$listRoleOwner = wrapper;
			if (globalThis.__exactRender) bearer.setAttribute(renderedPosition, "");
		}
	}
	if (bearer) {
		if (bearer.getAttribute("aria-posinset") !== String(position[0])) bearer.setAttribute("aria-posinset", position[0]);
		if (bearer.getAttribute("aria-setsize") !== String(position[1])) bearer.setAttribute("aria-setsize", position[1]);
	}
}
function syncVirtualRowsFor(el, name, lists) {
	if (name !== void 0 && !virtualRowRoleAttr(name)) return;
	const wrapper = virtualRowFor(el);
	if (wrapper) syncVirtualRow(wrapper);
	const ancestorAttr = name === "role" || name === "popover" || name === "href";
	if (lists && ancestorAttr) {
		for (const list of lists.values()) if (el.contains(list.el)) for (const { wrapper } of list.mounted) syncVirtualRow(wrapper, list.el);
	} else if (ancestorAttr && el.$list) for (const { wrapper } of el.$list.mounted) syncVirtualRow(wrapper, el);
}
function watchVirtualLists(frag, lists) {
	if (!lists?.size) return null;
	const held = [];
	for (const list of lists.values()) if (frag.contains(list.el)) held.push(list);
	return held.length ? () => {
		for (const list of held) for (const { wrapper } of list.mounted) syncVirtualRow(wrapper, list.el);
	} : null;
}
function syncListItemRoles(el) {
	if (el.parentElement?.hasAttribute("data-exact-list-item")) listItem(el);
	if (el.hasAttribute("data-exact-list")) {
		for (const w of el.children) if (w.hasAttribute("data-exact-list-item") && !leaving(w)) listItem(listRow(w), el);
	}
}
function unwrapListItem(el) {
	if (!el?.hasAttribute?.("data-exact-list-item")) return el;
	const child = listRow(el);
	el.before(...el.childNodes);
	el.remove();
	return child;
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/type.js
const APP_ROOT = "exact-root-font-size";
const PERCENT = /^[+-]?(\d+|\d*\.\d+)(e[+-]?\d+)?%$/i;
const appRootListeners = new WeakMap();
let fitRefit = null;
function readRootFontSize(platform = globalThis) {
	const root = platform.document?.documentElement;
	if (typeof root?.computedStyleMap === "function") try {
		const value = root.computedStyleMap().get("font-size");
		if (value && value.unit === "px" && Number.isFinite(value.value) && value.value > 0) return value.value;
	} catch {}
	if (typeof platform.getComputedStyle === "function" && root) {
		const px = parseFloat(platform.getComputedStyle(root).fontSize);
		if (Number.isFinite(px) && px > 0) return px;
	}
	return 16;
}
function onAppRootFontSize(doc, fn) {
	if (!doc || typeof doc !== "object") return () => {};
	let set = appRootListeners.get(doc);
	if (!set) appRootListeners.set(doc, set = new Set());
	set.add(fn);
	return () => {
		set.delete(fn);
		if (set.size === 0) appRootListeners.delete(doc);
	};
}
function notifyAppRootFontSize(doc) {
	const set = appRootListeners.get(doc);
	if (!set) return;
	for (const fn of [...set]) fn();
}
function appRootFontSize(value, say, platform = globalThis) {
	const doc = platform.document, root = doc?.documentElement;
	const host = root && (typeof root.computedStyleMap === "function" || typeof platform.getComputedStyle === "function") ? beneathApp(platform, () => readRootFontSize(platform)) : 16;
	let rule = doc.getElementById(APP_ROOT);
	if (value === "medium") {
		rule?.remove();
		fitRefit?.();
		notifyAppRootFontSize(doc);
		platform.exact?.onRootFontSize?.();
		return;
	}
	const ratio = typeof value === "string" && PERCENT.test(value) ? parseFloat(value) / 100 : NaN, share = Math.fround(host * ratio), px = typeof value === "number" && Math.fround(value) > 0 && Number.isFinite(Math.fround(value));
	if (!px && !(share > 0 && Number.isFinite(share))) return say?.(`setRootFontSize(${JSON.stringify(value) ?? ""}) refused: the root font size is a number of px above 0, a percentage of the host's above 0 ("125%"), or "medium"`);
	if (!rule) {
		rule = doc.createElement("style");
		rule.id = APP_ROOT;
		doc.head.append(rule);
	}
	rule.textContent = px ? `:root{font-size:${value}px!important}` : `:root{font-size:calc(var(--exact-host-font-size, 100%) * ${ratio})!important}`;
	fitRefit?.();
	notifyAppRootFontSize(doc);
	platform.exact?.onRootFontSize?.();
}
const FIT_TEXT_PROPS = [
	"fontFamily",
	"fontSize",
	"fontWeight",
	"fontStyle",
	"fontStretch",
	"fontVariant",
	"fontVariantNumeric",
	"fontVariantLigatures",
	"fontVariantCaps",
	"fontVariantEastAsian",
	"fontVariantAlternates",
	"fontVariantPosition",
	"fontFeatureSettings",
	"fontVariationSettings",
	"fontOpticalSizing",
	"fontKerning",
	"fontSynthesis",
	"lineHeight",
	"letterSpacing",
	"wordSpacing",
	"textTransform",
	"textIndent",
	"tabSize",
	"whiteSpace",
	"wordBreak",
	"overflowWrap",
	"hyphens",
	"hyphenateCharacter",
	"direction",
	"unicodeBidi",
	"writingMode",
	"textOrientation",
	"textRendering"
];
const FIT_INLINE_BOX_PROPS = [
	"paddingLeft",
	"paddingRight",
	"borderLeftWidth",
	"borderRightWidth",
	"borderLeftStyle",
	"borderRightStyle",
	"marginLeft",
	"marginRight",
	"display"
];
const FIT_ATOMIC_TAGS = new Set([
	"IMG",
	"SVG",
	"CANVAS",
	"INPUT",
	"SELECT",
	"TEXTAREA",
	"VIDEO",
	"AUDIO",
	"IFRAME",
	"OBJECT",
	"EMBED",
	"PROGRESS",
	"METER"
]);
const fitMeasurers = new WeakMap();
const fitShrinkWrapped = new WeakMap();
const fitPctConstrained = new WeakSet();
const fitPx = (v) => parseFloat(v) || 0;
const fitPadH = (s) => fitPx(s.paddingLeft) + fitPx(s.paddingRight);
const fitBdrH = (s) => fitPx(s.borderLeftWidth) + fitPx(s.borderRightWidth);
const fitIsRowFlex = (s) => (s.display === "flex" || s.display === "inline-flex") && (s.flexDirection === "row" || s.flexDirection === "row-reverse");
const fitIsColFlex = (s) => (s.display === "flex" || s.display === "inline-flex") && (s.flexDirection === "column" || s.flexDirection === "column-reverse");
function fitLocalBorderWidth(el, s) {
	const w = parseFloat(s.width);
	if (Number.isFinite(w)) return s.boxSizing === "border-box" ? w : w + fitPadH(s) + fitBdrH(s);
	return el.offsetWidth;
}
function fitLocalContentWidth(el, s) {
	const w = parseFloat(s.width), bdr = fitBdrH(s);
	let content = Number.isFinite(w) ? s.boxSizing === "border-box" ? w - fitPadH(s) - bdr : w : el.offsetWidth - fitPadH(s) - bdr;
	if (s.overflowY === "scroll" || s.overflowY === "auto" || s.scrollbarGutter && s.scrollbarGutter !== "auto") {
		const gutter = el.offsetWidth - el.clientWidth - Math.round(bdr);
		if (gutter >= 4) content -= gutter;
	}
	return Math.max(0, content);
}
function fitRawStyle(el, prop) {
	if (typeof el.computedStyleMap === "function") try {
		const v = el.computedStyleMap().get(prop);
		if (v) return v.toString();
	} catch {}
	return null;
}
function fitNonAutoMargin(el, side, s) {
	const raw = fitRawStyle(el, side === "Left" ? "margin-left" : "margin-right");
	if (raw === "auto") return 0;
	if (raw === null && el.style?.[`margin${side}`] === "auto") return 0;
	return fitPx(s[`margin${side}`]);
}
function fitPosMargins(el, s) {
	return Math.max(0, fitNonAutoMargin(el, "Left", s)) + Math.max(0, fitNonAutoMargin(el, "Right", s));
}
function fitResolveBound(val, s, parentAvail, allowZero) {
	if (!val || val === "none" || val === "auto") return null;
	let v;
	if (val.endsWith("px")) v = parseFloat(val);
	else if (val.endsWith("%")) v = parseFloat(val) / 100 * parentAvail;
	else return null;
	if (!Number.isFinite(v) || (allowZero ? v < 0 : v <= 0)) return null;
	return s.boxSizing === "border-box" ? v : v + fitPadH(s) + fitBdrH(s);
}
function fitLayoutParent(node, win) {
	let p = viewParent(node);
	const rootEl = node.ownerDocument?.documentElement;
	while (p && p !== rootEl && win.getComputedStyle(p).display === "contents") p = viewParent(p);
	return p;
}
function fitLayoutChildren(container, win, out = [], watch = null, watchZero = null) {
	for (const c of childrenOf(container)) {
		if (leaving(c)) continue;
		const cs = win.getComputedStyle(c);
		if (cs.position === "absolute" || cs.position === "fixed") continue;
		if (cs.display === "none") {
			watch?.add(c);
			watchZero?.add(c);
			continue;
		}
		if (hasAttr(c, "data-exact-list-item") || cs.display === "contents") fitLayoutChildren(c, win, out, watch, watchZero);
		else {
			out.push([c, cs]);
			watch?.add(c);
		}
	}
	return out;
}
function fitFreeInParent(parent, ps, parentAvail, child, cs, childZoomed, win, plannedZoom = null, watch = null, watchZero = null) {
	const mPos = fitPosMargins(child, cs);
	if (fitIsRowFlex(ps) && ps.flexWrap === "nowrap") {
		const items = fitLayoutChildren(parent, win, [], watch, watchZero);
		let used = fitPx(ps.columnGap) * Math.max(0, items.length - 1);
		const childGrows = fitPx(cs.flexGrow) > 0;
		const doc = parent.ownerDocument;
		for (const [sib, ss] of items) {
			if (sib === child) continue;
			const sz = plannedZoom?.get(sib) ?? (parseFloat(ss.zoom) || 1);
			let bw = fitLocalBorderWidth(sib, ss);
			if (childZoomed && !childGrows && fitPx(ss.flexGrow) > 0) {
				const minBorder = fitResolveBound(ss.minWidth, ss, parentAvail, false) ?? 0;
				const inset = fitPadH(ss) + fitBdrH(ss);
				const rawFb = fitRawStyle(sib, "flex-basis") ?? ss.flexBasis;
				const zeroBasis = rawFb === "0%" || rawFb === "0px";
				if (sib.childNodes.length === 0) bw = Math.min(bw, Math.max(minBorder, inset));
				else if (zeroBasis && ss.minWidth === "0px") bw = Math.min(bw, inset);
				else if (sib.childElementCount === 0 && doc) {
					const intrinsic = fitMeasureIntrinsic(sib, ss, doc, win, zeroBasis ? "min-content" : "max-content");
					if (intrinsic !== null) bw = Math.min(bw, Math.max(minBorder, intrinsic + inset));
				}
			}
			const ml = fitNonAutoMargin(sib, "Left", ss), mr = fitNonAutoMargin(sib, "Right", ss);
			used += Math.max(0, (bw + ml + mr) * sz);
		}
		return Math.max(0, parentAvail - used - mPos);
	}
	return Math.max(0, parentAvail - mPos);
}
function fitAvailableContent(node, zoomedDescendant, wrapped, win, plannedZoom = null, watch = null, watchZero = null) {
	watch?.add(node);
	const s = win.getComputedStyle(node);
	const ownContent = fitLocalContentWidth(node, s);
	const doc = node.ownerDocument;
	const parent = fitLayoutParent(node, win);
	if (!parent || node === doc?.documentElement || node === doc?.body || s.position === "fixed" || s.position === "absolute") return ownContent;
	const ps = win.getComputedStyle(parent);
	if (ps.overflowX === "auto" || ps.overflowX === "scroll") return ownContent;
	const rowParent = fitIsRowFlex(ps) && ps.flexWrap === "nowrap";
	const colParent = fitIsColFlex(ps);
	const align = s.alignSelf === "auto" ? ps.alignItems : s.alignSelf;
	const rawW = fitRawStyle(node, "width");
	const autoW = rawW === "auto" || rawW === "fit-content" || rawW === "max-content" || rawW === "min-content" || rawW === null && !node.style?.width;
	if (!(rowParent ? fitPx(s.flexShrink) > 0 : colParent && align !== "stretch" && autoW || (s.display === "inline-flex" || s.display === "inline-block") && autoW)) return ownContent;
	const parentAvail = fitAvailableContent(parent, zoomedDescendant, wrapped, win, plannedZoom, watch, watchZero);
	const nz = parseFloat(s.zoom) || 1;
	let roomBorder = fitFreeInParent(parent, ps, parentAvail, node, s, zoomedDescendant, win, plannedZoom, watch, watchZero) / nz;
	const minBorder = fitResolveBound(s.minWidth, s, parentAvail, false);
	if (minBorder !== null) roomBorder = Math.max(roomBorder, minBorder);
	const maxBorder = fitResolveBound(s.maxWidth, s, parentAvail, true);
	if (maxBorder !== null) roomBorder = Math.min(roomBorder, maxBorder);
	const roomContent = Math.max(0, roomBorder - fitPadH(s) - fitBdrH(s));
	if (ownContent > roomContent + .5) {
		wrapped.add(node);
		return roomContent;
	}
	if (zoomedDescendant && autoW && wrapped.has(node)) return roomContent;
	return ownContent;
}
function fitMeasurer(doc) {
	let entry = fitMeasurers.get(doc);
	if (entry && entry.host.isConnected) return entry;
	const mount = doc.body || doc.documentElement;
	if (!mount) return null;
	const host = doc.createElement("div");
	host.setAttribute("aria-hidden", "true");
	host.style.cssText = "all:initial;display:block;position:fixed;top:0;left:0;width:0;height:0;overflow:hidden;visibility:hidden;pointer-events:none;contain:strict";
	const shadow = typeof host.attachShadow === "function" ? host.attachShadow({ mode: "closed" }) : null;
	const probe = doc.createElement("div");
	probe.style.cssText = "all:initial;display:block;position:absolute;top:0;left:0;width:min-content;max-width:none;min-width:0;box-sizing:content-box;zoom:1";
	const ruler = doc.createElement("div");
	ruler.style.cssText = "all:initial;display:block;position:absolute;top:0;left:0;width:1000px;height:0";
	(shadow || host).append(probe, ruler);
	mount.append(host);
	entry = {
		host,
		probe,
		ruler,
		shadow: !!shadow,
		owner: null
	};
	fitMeasurers.set(doc, entry);
	return entry;
}
function fitMirrorChildren(src, dst, doc, win) {
	for (const node of src.childNodes) {
		if (node.nodeType === 3) {
			dst.append(doc.createTextNode(node.data));
			continue;
		}
		if (node.nodeType !== 1 || leaving(node)) continue;
		const ccs = win.getComputedStyle(node);
		if (ccs.display === "none") continue;
		if (node.tagName === "BR") {
			dst.append(doc.createElement("br"));
			continue;
		}
		if (ccs.display === "contents") {
			fitMirrorChildren(node, dst, doc, win);
			continue;
		}
		const span = doc.createElement("span");
		if (FIT_ATOMIC_TAGS.has(node.tagName) || ccs.display !== "inline" && ccs.display !== "ruby" && !ccs.display.startsWith("ruby-")) {
			const sz = parseFloat(ccs.zoom) || 1;
			const bw = fitLocalBorderWidth(node, ccs) * sz;
			span.style.cssText = `display:${ccs.display.startsWith("inline") || FIT_ATOMIC_TAGS.has(node.tagName) ? "inline-block" : "block"};box-sizing:border-box;width:${bw}px;height:1px;margin-left:${fitPx(ccs.marginLeft) * sz}px;margin-right:${fitPx(ccs.marginRight) * sz}px`;
		} else {
			for (const p of FIT_TEXT_PROPS) span.style[p] = ccs[p];
			for (const p of FIT_INLINE_BOX_PROPS) span.style[p] = ccs[p];
			fitMirrorChildren(node, span, doc, win);
		}
		dst.append(span);
	}
}
function fitPrepareProbe(el, cs, doc, win, widthMode = "min-content") {
	const m = fitMeasurer(doc);
	if (!m) return null;
	const { probe } = m;
	probe.style.zoom = "1";
	probe.style.width = widthMode;
	for (const p of FIT_TEXT_PROPS) probe.style[p] = cs[p];
	const lang = el.closest?.("[lang]")?.getAttribute("lang");
	if (lang) probe.lang = lang;
	else probe.removeAttribute("lang");
	if (el.childElementCount === 0) probe.textContent = el.textContent;
	else {
		probe.textContent = "";
		fitMirrorChildren(el, probe, doc, win);
	}
	m.owner = widthMode === "min-content" ? el : null;
	return m;
}
function fitMeasureIntrinsic(el, cs, doc, win, widthMode) {
	const m = fitPrepareProbe(el, cs, doc, win, widthMode);
	if (!m) return null;
	const rulerScale = m.ruler.getBoundingClientRect().width / 1e3 || 1;
	const width = m.probe.getBoundingClientRect().width / rulerScale;
	if (!m.shadow) m.probe.textContent = "";
	return width;
}
const FIT_PROBE_CACHE_MAX = 512;
let fitSeen = false;
let fitListeners = false;
let fitScheduled = 0;
let fitFontGen = 0;
let fitGlobalGen = 0;
let fitRO = null;
const zoomed = new Set();
const fitTracked = new Set();
const fitState = new WeakMap();
const fitDirty = new Set();
const fitWatchers = new Map();
const fitObservedSize = new WeakMap();
const fitProbeCache = new Map();
function fitFontKey(cs) {
	let k = "";
	for (const p of FIT_TEXT_PROPS) k += `${cs[p]}\0`;
	return k;
}
function fitContentKey(el) {
	return el.childElementCount === 0 ? el.textContent : el.innerHTML;
}
function fitRootKey(doc) {
	const root = doc.documentElement;
	if (!root) return `${fitGlobalGen}|${fitFontGen}`;
	let k = `${fitGlobalGen}|${fitFontGen}|${root.className}|${root.getAttribute("style") ?? ""}|${root.getAttribute("lang") ?? ""}|${root.getAttribute("dir") ?? ""}`;
	if (root.dataset) for (const key in root.dataset) k += `|${key}=${root.dataset[key]}`;
	return k;
}
function fitSnapshotAncestors(el, doc) {
	const out = [];
	const root = doc.documentElement;
	for (let p = el.parentElement; p && p !== root; p = p.parentElement) out.push(p, p.className, p.getAttribute("style") ?? "", p.getAttribute("dir") ?? "", p.getAttribute("lang") ?? "", p.childElementCount);
	return out;
}
function fitAncestorsUnchanged(el, doc, snap) {
	const root = doc.documentElement;
	let i = 0;
	for (let p = el.parentElement; p && p !== root; p = p.parentElement) {
		if (i + 5 >= snap.length || snap[i] !== p || snap[i + 1] !== p.className || snap[i + 2] !== (p.getAttribute("style") ?? "") || snap[i + 3] !== (p.getAttribute("dir") ?? "") || snap[i + 4] !== (p.getAttribute("lang") ?? "") || snap[i + 5] !== p.childElementCount) return false;
		i += 6;
	}
	return i === snap.length;
}
function fitElementUnchanged(el, memo, doc, rootKey) {
	if (!memo || memo.rootKey !== rootKey) return false;
	if (memo.styleAttr !== (el.getAttribute("style") ?? "")) return false;
	if (memo.className !== el.className) return false;
	if (memo.zoom !== el.style.zoom) return false;
	if (!fitAncestorsUnchanged(el, doc, memo.ancestors)) return false;
	if (memo.off) return true;
	if (memo.childCount !== el.childElementCount) return false;
	return memo.text === fitContentKey(el);
}
function fitCollectAtomicChildren(el, watch) {
	if (!watch || el.childElementCount === 0) return;
	for (const c of el.children) if (FIT_ATOMIC_TAGS.has(c.tagName)) watch.add(c);
	else if (c.childElementCount > 0) fitCollectAtomicChildren(c, watch);
}
function fitEnsureRO() {
	if (fitRO || typeof ResizeObserver !== "function") return fitRO;
	fitRO = new ResizeObserver((entries) => {
		let changed = false;
		for (const entry of entries) {
			const node = entry.target;
			const deps = fitWatchers.get(node);
			if (!deps || deps.size === 0) continue;
			const cInline = entry.contentBoxSize?.[0]?.inlineSize ?? entry.contentRect?.width ?? 0;
			const bInline = entry.borderBoxSize?.[0]?.inlineSize ?? cInline;
			const prev = fitObservedSize.get(node);
			fitObservedSize.set(node, [cInline, bInline]);
			if (prev == null) {
				if (bInline > 0) for (const dep of [...deps]) {
					if (!dep.isConnected) {
						fitUntrack(dep);
						continue;
					}
					if (fitState.get(dep)?.hadZeroWidth) {
						fitDirty.add(dep);
						changed = true;
					}
				}
				continue;
			}
			if (Math.abs(prev[0] - cInline) > .01 || Math.abs(prev[1] - bInline) > .01) for (const dep of [...deps]) {
				if (!dep.isConnected) {
					fitUntrack(dep);
					continue;
				}
				fitDirty.add(dep);
				changed = true;
			}
		}
		if (changed) scheduleRefitTexts();
	});
	return fitRO;
}
function fitSyncObserved(el, next, zeroNodes = null) {
	const prev = fitState.get(el)?.observed ?? null;
	if (prev) for (const node of prev) {
		if (next && next.has(node)) continue;
		const deps = fitWatchers.get(node);
		if (!deps) continue;
		deps.delete(el);
		if (deps.size === 0) {
			fitWatchers.delete(node);
			fitObservedSize.delete(node);
			fitRO?.unobserve(node);
		}
	}
	if (!next || next.size === 0) return;
	const ro = fitEnsureRO();
	if (!ro) return;
	for (const node of next) {
		if (prev && prev.has(node)) continue;
		let deps = fitWatchers.get(node);
		if (!deps) {
			deps = new Set();
			fitWatchers.set(node, deps);
			fitObservedSize.set(node, zeroNodes?.has(node) ? [0, 0] : null);
			ro.observe(node);
		}
		deps.add(el);
	}
}
function fitUntrack(el) {
	fitSyncObserved(el, null);
	fitTracked.delete(el);
	fitDirty.delete(el);
	fitState.delete(el);
}
function fitClearZoom(el) {
	if (el.style.zoom) el.style.zoom = "";
	zoomed.delete(el);
	fitShrinkWrapped.delete(el);
	fitPctConstrained.delete(el);
}
function fitMeasureBatch(elements, doc, win, rootKey, track = true) {
	if (!elements.length) return;
	const rootSize = readRootFontSize(win);
	const plannedZoom = new Map();
	const writes = [];
	let probeBox = null, rulerScale = 0;
	const getRulerScale = () => {
		if (rulerScale) return rulerScale;
		probeBox ??= fitMeasurer(doc);
		if (!probeBox) return 0;
		return rulerScale = probeBox.ruler.getBoundingClientRect().width / 1e3 || 1;
	};
	for (const el of elements) {
		const cs = win.getComputedStyle(el);
		if (cs.getPropertyValue("--exact-fit").trim() !== "shrink") {
			writes.push({
				el,
				off: true
			});
			continue;
		}
		if (cs.display === "none" || !el.offsetWidth) {
			const watch = new Set([el]);
			const watchZero = new Set([el]);
			const up = fitLayoutParent(el, win);
			if (up) watch.add(up);
			writes.push({
				el,
				zero: true,
				watch,
				watchZero
			});
			continue;
		}
		const prev = fitState.get(el);
		const leaf = el.childElementCount === 0;
		const text = fitContentKey(el);
		const fontKey = fitFontKey(cs);
		const lang = el.closest?.("[lang]")?.getAttribute("lang") ?? "";
		const cacheKey = leaf ? `${lang}\0${fontKey}\0${text}` : null;
		let natural = null;
		if (prev && !prev.off && !prev.zero && prev.fontGen === fitFontGen && prev.text === text && prev.fontKey === fontKey && prev.lang === lang && prev.natural > 0 && (leaf || !prev.hasAtomic)) natural = prev.natural;
		else if (cacheKey !== null && fitProbeCache.has(cacheKey)) natural = fitProbeCache.get(cacheKey);
		else {
			probeBox = fitPrepareProbe(el, cs, doc, win);
			if (!probeBox) continue;
			const scale = getRulerScale();
			natural = probeBox.probe.getBoundingClientRect().width / scale;
			if (cacheKey !== null && natural > 0) {
				if (fitProbeCache.size >= FIT_PROBE_CACHE_MAX) fitProbeCache.clear();
				fitProbeCache.set(cacheKey, natural);
			}
		}
		if (!(natural > 0)) {
			writes.push({
				el,
				empty: true,
				text,
				fontKey,
				lang,
				natural: 0,
				rootSize
			});
			continue;
		}
		const watch = new Set([el]);
		const watchZero = new Set();
		let hasAtomic = false;
		if (!leaf) {
			const before = watch.size;
			fitCollectAtomicChildren(el, watch);
			hasAtomic = watch.size > before;
		}
		const ownZoom = parseFloat(cs.zoom) || 1;
		const inset = fitPadH(cs) + fitBdrH(cs);
		const localContent = fitLocalContentWidth(el, cs);
		const visualContent = cs.boxSizing === "border-box" ? Math.max(0, fitLocalBorderWidth(el, cs) * ownZoom - inset) : localContent * ownZoom;
		const up = fitLayoutParent(el, win);
		let room;
		if (!up) room = localContent;
		else {
			const ps = win.getComputedStyle(up);
			let wrapped = fitShrinkWrapped.get(el);
			if (!wrapped) fitShrinkWrapped.set(el, wrapped = new Set());
			const upAvail = fitAvailableContent(up, ownZoom < 1, wrapped, win, plannedZoom, watch, watchZero);
			let parentRoomBorder = fitFreeInParent(up, ps, upAvail, el, cs, ownZoom < 1, win, plannedZoom, watch, watchZero);
			const maxBorder = fitResolveBound(cs.maxWidth, cs, upAvail, true);
			if (maxBorder !== null) parentRoomBorder = Math.min(parentRoomBorder, maxBorder);
			const parentRoomContent = Math.max(0, parentRoomBorder - inset);
			const rawW = fitRawStyle(el, "width");
			const rawFb = fitIsRowFlex(ps) ? fitRawStyle(el, "flex-basis") : null;
			const pctSized = rawW && rawW.includes("%") || rawFb && rawFb.includes("%") && fitPx(cs.flexGrow) === 0;
			const gridParent = ps.display === "grid" || ps.display === "inline-grid";
			const js = cs.justifySelf === "auto" ? ps.justifyItems : cs.justifySelf;
			const gridStretched = gridParent && (js === "normal" || js === "stretch" || js === "auto");
			if (localContent + .5 < natural) {
				room = Math.min(localContent, parentRoomContent);
				if (rawW === null && ownZoom === 1 && localContent + .5 < parentRoomContent) fitPctConstrained.add(el);
			} else if (pctSized || gridStretched || rawW === null && ownZoom < 1 && fitPctConstrained.has(el)) room = Math.min(visualContent, parentRoomContent);
			else room = parentRoomContent;
		}
		let nextZoom = "";
		if (prev && !prev.off && !prev.zero && prev.fontGen === fitFontGen && prev.natural === natural && prev.room === room && prev.rootSize === rootSize && prev.fontKey === fontKey && prev.lang === lang && prev.text === text) nextZoom = prev.nextZoom;
		else if (natural > room + .01) {
			const size = fitPx(cs.fontSize);
			const floor = size > 0 && rootSize > 0 ? Math.min(.5, rootSize / size) : .5;
			let scale = Math.max(floor, Math.max(0, room) / natural);
			if (scale > floor && scale < 1) {
				probeBox ??= fitMeasurer(doc);
				if (probeBox) {
					if (probeBox.owner !== el) fitPrepareProbe(el, cs, doc, win);
					const rs = getRulerScale();
					probeBox.probe.style.zoom = String(scale);
					const scaled = probeBox.probe.getBoundingClientRect().width / rs;
					probeBox.probe.style.zoom = "1";
					if (scaled > room + .01) scale = Math.max(floor, scale * Math.max(0, room) / scaled);
				}
			}
			nextZoom = String(scale);
		}
		plannedZoom.set(el, nextZoom ? parseFloat(nextZoom) : 1);
		writes.push({
			el,
			nextZoom,
			natural,
			room,
			rootSize,
			fontKey,
			lang,
			text,
			hasAtomic,
			watch,
			watchZero
		});
	}
	probeBox ??= fitMeasurers.get(doc);
	if (probeBox) {
		if (!probeBox.shadow) probeBox.probe.textContent = "";
		probeBox.owner = null;
	}
	for (const w of writes) {
		const { el } = w;
		if (w.off) {
			fitClearZoom(el);
			if (track) {
				fitSyncObserved(el, null);
				fitTracked.add(el);
				fitState.set(el, {
					off: true,
					styleAttr: el.getAttribute("style") ?? "",
					className: el.className,
					zoom: el.style.zoom,
					rootKey,
					ancestors: fitSnapshotAncestors(el, doc),
					observed: null
				});
			}
			continue;
		}
		if (w.zero) {
			if (el.style.zoom) el.style.zoom = "";
			if (track) {
				fitSyncObserved(el, w.watch, w.watchZero);
				fitTracked.add(el);
				fitState.set(el, {
					zero: true,
					hadZeroWidth: true,
					childCount: el.childElementCount,
					text: fitContentKey(el),
					styleAttr: el.getAttribute("style") ?? "",
					className: el.className,
					zoom: el.style.zoom,
					rootKey,
					ancestors: fitSnapshotAncestors(el, doc),
					observed: w.watch
				});
			}
			continue;
		}
		if (w.empty) {
			fitClearZoom(el);
			if (track) {
				fitSyncObserved(el, null);
				fitTracked.add(el);
				fitState.set(el, {
					childCount: el.childElementCount,
					text: w.text,
					styleAttr: el.getAttribute("style") ?? "",
					className: el.className,
					zoom: el.style.zoom,
					rootKey,
					fontGen: fitFontGen,
					ancestors: fitSnapshotAncestors(el, doc),
					fontKey: w.fontKey,
					lang: w.lang,
					natural: 0,
					room: 0,
					rootSize: w.rootSize,
					nextZoom: "",
					hadZeroWidth: false,
					observed: null
				});
			}
			continue;
		}
		const cur = el.style.zoom;
		if (w.nextZoom) {
			if (!cur || Math.abs(parseFloat(cur) - parseFloat(w.nextZoom)) * w.natural > .25) el.style.zoom = w.nextZoom;
			zoomed.add(el);
		} else fitClearZoom(el);
		if (track) {
			fitSyncObserved(el, w.watch, w.watchZero);
			fitTracked.add(el);
			fitState.set(el, {
				childCount: el.childElementCount,
				text: w.text,
				styleAttr: el.getAttribute("style") ?? "",
				className: el.className,
				zoom: el.style.zoom,
				rootKey,
				fontGen: fitFontGen,
				ancestors: fitSnapshotAncestors(el, doc),
				fontKey: w.fontKey,
				lang: w.lang,
				natural: w.natural,
				room: w.room,
				rootSize: w.rootSize,
				nextZoom: w.nextZoom,
				hasAtomic: w.hasAtomic,
				hadZeroWidth: false,
				observed: w.watch
			});
		}
	}
}
function fitText(el) {
	const doc = el?.ownerDocument || (typeof document !== "undefined" ? document : null);
	const win = doc?.defaultView || globalThis;
	if (!doc || typeof win.getComputedStyle !== "function") return;
	fitDirty.delete(el);
	fitMeasureBatch([el], doc, win, fitRootKey(doc), fitSeen);
}
function runRefitPass(force) {
	if (!fitSeen || typeof document === "undefined") return;
	const doc = document, win = doc.defaultView || globalThis;
	if (typeof win.getComputedStyle !== "function") return;
	const fittedList = doc.querySelectorAll("[style*=\"--exact-fit\"]");
	const fitted = new Set(fittedList);
	for (const el of zoomed) if (!fitted.has(el)) fitClearZoom(el);
	for (const el of fitTracked) if (!fitted.has(el)) fitUntrack(el);
	if (fitted.size === 0) {
		fitDirty.clear();
		return;
	}
	const rootKey = fitRootKey(doc);
	const dirty = [];
	for (const el of fitted) {
		const wasDirty = fitDirty.delete(el);
		if (force || wasDirty || !fitElementUnchanged(el, fitState.get(el), doc, rootKey)) dirty.push(el);
	}
	fitDirty.clear();
	if (dirty.length) fitMeasureBatch(dirty, doc, win, rootKey);
}
function scheduleRefitTexts() {
	if (!fitSeen || typeof document === "undefined" || globalThis.__exactRender) return;
	if (typeof requestAnimationFrame !== "function") {
		runRefitPass(false);
		return;
	}
	if (fitScheduled) return;
	fitScheduled = requestAnimationFrame(() => {
		fitScheduled = 0;
		runRefitPass(false);
	});
}
function flushFits() {
	if (!fitScheduled) return;
	if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(fitScheduled);
	fitScheduled = 0;
	runRefitPass(false);
}
function onFitResize() {
	fitGlobalGen++;
	scheduleRefitTexts();
}
function onFitFonts() {
	fitFontGen++;
	fitGlobalGen++;
	fitProbeCache.clear();
	scheduleRefitTexts();
}
function installFitListeners() {
	if (fitListeners || typeof document === "undefined" || typeof addEventListener !== "function" || globalThis.__exactRender) return;
	fitListeners = true;
	(globalThis.exact ??= {}).flushFits = flushFits;
	addEventListener("resize", onFitResize);
	document.fonts?.ready.then(onFitFonts);
	document.fonts?.addEventListener?.("loadingdone", onFitFonts);
}
const noteFit = (css) => {
	if (!fitSeen && css?.includes("--exact-fit")) {
		fitSeen = true;
		fitRefit = () => {
			fitGlobalGen++;
			refitTexts();
		};
		installFitListeners();
	}
};
function refitTexts(defer = false) {
	if (!fitSeen) return;
	if (defer) {
		scheduleRefitTexts();
		return;
	}
	if (fitScheduled) {
		if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(fitScheduled);
		fitScheduled = 0;
	}
	fitGlobalGen++;
	runRefitPass(true);
}
function installFits(after) {
	if (fitSeen || typeof document === "undefined" || typeof addEventListener !== "function" || globalThis.__exactRender) return;
	fitSeen = true;
	fitRefit = () => {
		fitGlobalGen++;
		refitTexts();
	};
	after.push(scheduleRefitTexts);
	installFitListeners();
}
function beneathApp(platform, read) {
	const rule = platform.document.getElementById?.(APP_ROOT);
	if (!rule) return read();
	rule.disabled = true;
	try {
		return read();
	} finally {
		rule.disabled = false;
	}
}
const faultKeys = [
	"answerSource",
	"failSource",
	"passSource",
	"answerStream",
	"passStream",
	"answer",
	"fail",
	"hold",
	"release",
	"pass",
	"times",
	"method",
	"response",
	"stream",
	"value",
	"message"
];
function faultOperationError(req, canDropStream = false) {
	const unknown = Object.keys(req).find((key) => !faultKeys.includes(key) && !(canDropStream && key === "dropStream"));
	if (unknown !== void 0) return { error: `fault operation \`${unknown}\` is unavailable on the web` };
}
let probe;
function environment() {
	if (!probe) {
		probe = document.createElement("div");
		probe.style.cssText = "position:fixed;inset:0;visibility:hidden;pointer-events:none;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)";
		document.body.append(probe);
	}
	const cs = getComputedStyle(probe);
	return {
		"safe-area-inset-top": r2(parseFloat(cs.paddingTop) || 0),
		"safe-area-inset-right": r2(parseFloat(cs.paddingRight) || 0),
		"safe-area-inset-bottom": r2(parseFloat(cs.paddingBottom) || 0),
		"safe-area-inset-left": r2(parseFloat(cs.paddingLeft) || 0),
		"keyboard-inset-height": keyboardInset(),
		...foldEnv()
	};
}
function shortcutKeyboard(nav = globalThis.navigator) {
	const platform = nav?.userAgentData?.platform || nav?.platform;
	if (globalThis.__exactRender || platform == null) return 0;
	if (/^(Mac|iPhone|iPad|iPod|iOS)/i.test(platform)) return 1;
	if (/^Win/i.test(platform)) return 2;
	return /^Android/i.test(platform) ? 4 : 3;
}
const AGENT_PLATFORMS = {
	android: 4,
	ios: 1,
	linux: 3,
	macos: 1,
	terminal: null,
	tvos: 1,
	web: null,
	windows: 2,
	watchos: 1,
	headless: 0
};
function launchPlatform(params = null) {
	return null;
}
function resolveChord(chords, keyboard) {
	if (!chords || !/(?:^|[+\s\u0085])Mod(?=$|[+\s\u0085])/.test(chords)) return chords;
	if (!keyboard) return null;
	const primary = keyboard === 1 ? "Meta" : "Control";
	return chords.split(/[\s\u0085]+/).filter(Boolean).flatMap((chord) => {
		const parts = chord.split("+");
		if (!parts.includes("Mod")) return [chord];
		if (parts.at(-1) === "Mod") return [];
		if (parts.includes("Control") || parts.includes("Meta")) return [];
		const resolved = parts.map((part) => part === "Mod" ? primary : part).join("+");
		return shortcutParts(resolved) ? [resolved] : [];
	}).join(" ") || null;
}
function resolveShortcuts(chords, nav = globalThis.navigator) {
	return resolveChord(chords, shortcutKeyboard(nav));
}
let keyboardHeightOverride = null;
function readHostKeyboardInset(platform = globalThis) {
	const rect = platform.navigator?.virtualKeyboard?.boundingRect;
	if (rect?.height > 0) return r2(rect.height);
	const vv = platform.visualViewport, height = platform.document?.documentElement?.clientHeight ?? platform.innerHeight;
	if (!vv || !height) return 0;
	const keys = (height - vv.height * vv.scale) / vv.scale;
	return keys > 0 ? r2(Math.min(keys, Math.max(0, height - vv.height - vv.offsetTop))) : 0;
}
function keyboardInset(platform = globalThis) {
	return keyboardHeightOverride !== null ? keyboardHeightOverride : readHostKeyboardInset(platform);
}
function preferKeyboardHeight(points) {
	if (points === null || points === void 0) {
		keyboardHeightOverride = null;
		return keyboardInset();
	}
	if (typeof points !== "number" || !Number.isFinite(points) || points < 0) throw Object.assign(new Error("keyboard height: expected a finite number of logical points from 0 up, or clear"), { malformed: true });
	keyboardHeightOverride = r2(points);
	return keyboardHeightOverride;
}
function onKeyboard(changed, platform = globalThis, read = readHostKeyboardInset(platform)) {
	const record = () => {
		read = readHostKeyboardInset(platform);
	};
	platform.navigator?.virtualKeyboard?.addEventListener?.("geometrychange", () => {
		record();
		if (keyboardHeightOverride === null) changed();
	});
	platform.visualViewport?.addEventListener?.("resize", record);
	platform.addEventListener?.("resize", record);
	platform.visualViewport?.addEventListener?.("scroll", () => {
		const next = readHostKeyboardInset(platform);
		if (read !== next) {
			read = next;
			if (keyboardHeightOverride === null) changed();
		}
	});
}
function focusedEditor(root) {
	const active = document.activeElement;
	if (!active || !root.contains(active)) return null;
	let editor = active, target = active;
	while (editor?.shadowRoot?.activeElement) {
		editor = editor.shadowRoot.activeElement;
		target = editor;
	}
	if (editor?.tagName === "IFRAME") {
		try {
			let inner = editor.contentDocument?.activeElement;
			while (inner?.shadowRoot?.activeElement) inner = inner.shadowRoot.activeElement;
			if (inner?.matches?.(":read-write")) return {
				editor: inner,
				target: editor
			};
		} catch {}
		return null;
	}
	return editor?.matches?.(":read-write") ? {
		editor,
		target
	} : null;
}
function revealCaret(editor, rootBox) {
	if (editor.tagName === "INPUT" || editor.tagName === "TEXTAREA") return false;
	const s = editor.getRootNode?.()?.getSelection?.() ?? editor.ownerDocument?.getSelection?.();
	if (!s?.rangeCount || !editor.contains(s.focusNode)) return false;
	let caret = s.getRangeAt(0).getBoundingClientRect();
	if (!caret?.height) caret = (s.focusNode?.nodeType === 3 ? s.focusNode.parentElement : s.focusNode)?.getBoundingClientRect?.();
	if (!caret || !caret.height && !caret.top && !caret.bottom) return false;
	if (caret.top >= rootBox.top && caret.bottom <= rootBox.bottom) return true;
	let remaining = (caret.top + caret.bottom) / 2 - (rootBox.top + rootBox.bottom) / 2;
	let scrolled = false;
	for (let p = editor; p && p !== document.documentElement; p = p.parentElement ?? p.getRootNode?.()?.host) {
		const ov = getComputedStyle(p).overflowY;
		if ((ov === "auto" || ov === "scroll" || ov === "overlay") && p.scrollHeight > p.clientHeight) {
			const before = p.scrollTop;
			p.scrollTop += remaining;
			const moved = p.scrollTop - before;
			if (moved !== 0) scrolled = true;
			remaining -= moved;
			if (Math.abs(remaining) < 1) return true;
		}
	}
	return scrolled;
}
function fitVisualViewport(root, resizes) {
	const vv = globalThis.visualViewport;
	const fit = !!resizes && vv?.scale === 1 && !document.documentElement.hasAttribute("data-scrolldocument") && globalThis.navigator?.virtualKeyboard?.overlaysContent !== true;
	const above = fit && document.documentElement.clientHeight - vv.height >= 1, was = parseFloat(root.style.height);
	const height = fit ? `${Math.min(innerHeight, vv.height)}px` : "";
	root.toggleAttribute("data-exact-above-keys", above);
	if (root.style.height !== height) root.style.height = height;
	if (above && !(parseFloat(root.style.height) >= was)) requestAnimationFrame(() => {
		const found = focusedEditor(root);
		if (!found) return;
		const box = found.target.getBoundingClientRect(), rootBox = root.getBoundingClientRect();
		if (found.target === found.editor && box.height > rootBox.height && revealCaret(found.editor, rootBox)) return;
		if (box.top >= rootBox.top && box.bottom <= rootBox.bottom) return;
		found.target.scrollIntoView({
			block: "center",
			inline: "nearest",
			behavior: "instant"
		});
	});
}
function onVisualViewport(fit) {
	globalThis.visualViewport?.addEventListener("resize", fit);
	addEventListener("resize", fit);
	globalThis.navigator?.virtualKeyboard?.addEventListener?.("geometrychange", fit);
}
const r2 = (x) => Math.round(x * 100) / 100;
const readPosture = () => globalThis.navigator?.devicePosture?.type ?? (foldMedia("(device-posture: folded)") ? "folded" : "continuous");
function readFold() {
	const posture = readPosture();
	const segments = globalThis.viewport?.segments;
	if (Array.isArray(segments) && segments.length < 2) return {
		posture,
		cols: 1,
		rows: 1,
		rects: []
	};
	if (Array.isArray(segments)) {
		const rects = segments.map((s) => [
			s.x,
			s.y,
			s.width,
			s.height
		]).sort((a, b) => a[1] - b[1] || a[0] - b[0]);
		return {
			posture,
			cols: new Set(rects.map((r) => r[0])).size,
			rows: new Set(rects.map((r) => r[1])).size,
			rects
		};
	}
	const cols = foldCount("horizontal"), rows = foldCount("vertical");
	return {
		posture,
		cols,
		rows,
		rects: foldRects(cols, rows)
	};
}
const foldQueries = new Map();
const foldListeners = new Set();
let foldProbe;
function foldMedia(query) {
	let list = foldQueries.get(query);
	if (!list && typeof globalThis.matchMedia === "function") {
		list = matchMedia(query);
		foldQueries.set(query, list);
		list.addEventListener("change", () => {
			for (const changed of foldListeners) changed();
		});
	}
	return list?.matches === true;
}
function foldCount(axis) {
	let count = 1;
	while (count < 255 && foldMedia(`(${axis}-viewport-segments >= ${count + 1})`)) count++;
	return count;
}
function foldRects(cols, rows) {
	if (cols * rows === 1 || !globalThis.document?.body || typeof globalThis.getComputedStyle !== "function") return [];
	if (!foldProbe) {
		foldProbe = document.createElement("div");
		foldProbe.style.cssText = "position:fixed;width:0;height:0;visibility:hidden;pointer-events:none;contain:strict";
		document.body.append(foldProbe);
	}
	const rects = [], fields = [
		"left",
		"top",
		"width",
		"height"
	];
	for (let row = 0; row < rows; row++) for (let column = 0; column < cols; column++) {
		for (const field of fields) foldProbe.style.setProperty(`--exact-segment-${field}`, `env(viewport-segment-${field} ${column} ${row}, -1px)`);
		const style = getComputedStyle(foldProbe), rect = fields.map((field) => parseFloat(style.getPropertyValue(`--exact-segment-${field}`)));
		if (!rect.every((value) => Number.isFinite(value) && value >= 0)) return [];
		rects.push(rect);
	}
	return rects;
}
const fold = () => globalThis.exact?.foldSubstitute ?? readFold();
function foldEnv() {
	const f = fold();
	return {
		"device-posture": f.posture,
		"horizontal-viewport-segments": f.cols,
		"vertical-viewport-segments": f.rows,
		"viewport-segments": f.rects.map((r) => r.map(r2))
	};
}
function foldBits(fullscreen = rootFullscreen()) {
	const f = fold();
	return (f.posture === "folded" ? 256 : 0) | (f.cols & 255) << 9 | (f.rows & 255) << 17 | (fullscreen ? 1 << 25 : 0);
}
function onFold(changed) {
	readPosture();
	foldCount("horizontal");
	foldCount("vertical");
	foldListeners.add(changed);
	addEventListener(FOLD_EVENT, changed);
	globalThis.navigator?.devicePosture?.addEventListener?.("change", changed);
	addEventListener("resize", changed);
}
const MAX_FOLD_AXIS = 255;
const MAX_SEGMENT_RECTS = 256;
function segmentSpans(width, height, cols, rows, gap = 0) {
	if (!(Number.isInteger(cols) && Number.isInteger(rows) && cols >= 1 && rows >= 1)) throw Object.assign(new Error(`segments ${cols}x${rows}: each count is at least 1`), { malformed: true });
	if (cols > MAX_FOLD_AXIS || rows > MAX_FOLD_AXIS) throw new Error(`segments ${cols}x${rows}: each count is at most ${MAX_FOLD_AXIS}`);
	if (!(Number.isFinite(gap) && gap >= 0)) throw Object.assign(new Error(`segments: gap ${gap} is not a non-negative length`), { malformed: true });
	if (cols === 1 && rows === 1) return null;
	const span = (total, n) => {
		const bands = (n - 1) * gap;
		if (!(bands < total)) throw new Error(`segments ${cols}x${rows} gap ${gap}: the gap is wider than the viewport (${width} × ${height})`);
		return (total - bands) / n;
	};
	return [span(width, cols), span(height, rows)];
}
function evenSegments(width, height, cols, rows, gap = 0) {
	const spans = segmentSpans(width, height, cols, rows, gap);
	if (!spans) return [];
	if (cols * rows > MAX_SEGMENT_RECTS) throw new Error(`segments ${cols}x${rows}: at most ${MAX_SEGMENT_RECTS} segments`);
	const [w, h] = spans, out = [];
	for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) out.push([
		x * (w + gap),
		y * (h + gap),
		w,
		h
	]);
	return out;
}
const FOLD_EVENT = "exact-fold";
function checkFold(request, checkSize = true, current = null, size = null, buildRects = true) {
	if (request == null) return null;
	const next = { ...current ?? fold() };
	let gap = 0, grid = false;
	for (const [name, raw] of Object.entries(request)) {
		const n = typeof raw === "number" || typeof raw === "string" && raw.trim() !== "" ? Number(raw) : NaN;
		switch (name) {
			case "posture":
				if (raw !== "folded" && raw !== "continuous") throw Object.assign(new Error(`prefer: posture: ${raw} is folded or continuous`), { malformed: true });
				next.posture = raw;
				break;
			case "cols":
			case "rows":
				if (!(Number.isInteger(n) && n >= 1)) throw Object.assign(new Error(`prefer: segments: ${raw} ${name === "cols" ? "columns" : "rows"} is not a count`), { malformed: true });
				if (n > MAX_FOLD_AXIS) throw new Error(`prefer: segments: ${raw} ${name === "cols" ? "columns" : "rows"} is at most ${MAX_FOLD_AXIS}`);
				next[name] = n;
				grid = true;
				break;
			case "gap":
				if (!(Number.isFinite(n) && n >= 0)) throw Object.assign(new Error(`prefer: segments: gap ${raw} is not a length`), { malformed: true });
				gap = n;
				grid = true;
				break;
			default: throw Object.assign(new Error(`prefer: ${name} is not a fold fact this host sets`), { malformed: true });
		}
	}
	if (grid) {
		if (checkSize) {
			const w = size?.w ?? innerWidth, h = size?.h ?? innerHeight;
			try {
				if (buildRects) next.rects = evenSegments(w, h, next.cols, next.rows, gap);
				else segmentSpans(w, h, next.cols, next.rows, gap);
			} catch (e) {
				throw Object.assign(new Error(`prefer: ${e.message}`), { malformed: e.malformed });
			}
		} else if (buildRects && next.cols * next.rows > MAX_SEGMENT_RECTS) throw new Error(`prefer: segments ${next.cols}x${next.rows}: at most ${MAX_SEGMENT_RECTS} segments`);
	}
	return next;
}
function preferFold(request) {
	(globalThis.exact ??= {}).foldSubstitute = checkFold(request);
	return foldEnv();
}
const DISPLAY_MODES = [
	"standalone",
	"browser",
	"fullscreen",
	"minimal-ui",
	"window-controls-overlay",
	"picture-in-picture",
	"tabbed"
];
let preferenceQueries;
const queries = () => preferenceQueries ??= [
	["(prefers-reduced-motion: reduce)", 1],
	["(prefers-reduced-transparency: reduce)", 2],
	["(prefers-contrast: more)", 4],
	["(prefers-contrast: less)", 8],
	["(prefers-contrast: custom)", 12],
	["(prefers-color-scheme: dark)", 16],
	["(pointer: coarse)", 32],
	["(pointer: none)", 64],
	["(hover: none)", 128],
	["(color-gamut: p3)", 1 << 26],
	["(color-gamut: rec2020)", 1 << 27],
	["(dynamic-range: high)", 1 << 28],
	...DISPLAY_MODES.map((v, i) => [`(display-mode: ${v})`, i << 29])
].map(([q, bits]) => [matchMedia(q), bits]);
const rootFullscreen = () => Boolean(globalThis.document?.documentElement && globalThis.document.fullscreenElement === globalThis.document.documentElement);
const preferences = () => {
	const bits = queries().reduce((bits, [q, bit]) => bits | (q.matches ? bit : 0), 0), meta = globalThis.document?.querySelector?.("meta[name=\"color-scheme\"]")?.content, pinned = globalThis.exact?.systemScheme ?? (meta === "light" || meta === "dark" ? meta : null);
	const schemed = pinned ? bits & -17 | (pinned === "dark" ? 16 : 0) : bits, mode = DISPLAY_MODES.indexOf(globalThis.__exactDisplayMode);
	return mode < 0 ? schemed : schemed & 536870911 | mode << 29;
};
function checkDisplayMode(value) {
	if (!DISPLAY_MODES.includes(value)) throw Object.assign(new Error(`prefer: display-mode: ${value} is not a display mode`), { malformed: true });
}
function preferDisplayMode(value) {
	checkDisplayMode(value);
	globalThis.__exactDisplayMode = value;
}
const displayMode = () => DISPLAY_MODES[preferences() >>> 29 & 7];
let updateQueries;
const updates = () => updateQueries ??= ["(update: slow)", "(update: none)"].map((q) => globalThis.matchMedia?.(q));
const UPDATES = [
	"fast",
	"slow",
	"none"
];
const updateCode = () => updates()[1]?.matches ? 2 : updates()[0]?.matches ? 1 : 0;
const ANY_POINTERS = [
	"none",
	"coarse",
	"fine",
	"coarse fine"
];
let anyInputQueries;
const anyInputs = () => anyInputQueries ??= [
	"(any-pointer: coarse)",
	"(any-pointer: fine)",
	"(any-hover: hover)"
].map((q) => globalThis.matchMedia?.(q));
function parseAnyPointer(value) {
	if (value === null) return null;
	const words = typeof value === "string" ? value.trim().split(/\s+/).filter(Boolean) : [];
	if (words.length === 1 && words[0] === "none") return 0;
	if (words.length === 1 && words[0] === "coarse") return 1;
	if (words.length === 1 && words[0] === "fine") return 2;
	if (words.length === 2 && (words[0] === "coarse" && words[1] === "fine" || words[0] === "fine" && words[1] === "coarse")) return 3;
	throw Object.assign(new Error(`prefer: any-pointer: ${value} is not an any-pointer value`), { malformed: true });
}
function parseAnyHover(value) {
	if (value === null) return null;
	if (value === "none") return 0;
	if (value === "hover") return 4;
	throw Object.assign(new Error(`prefer: any-hover: ${value} is not an any-hover value`), { malformed: true });
}
function checkAnyInput(media, primary = null) {
	const hasPointer = Boolean(media && Object.hasOwn(media, "any-pointer"));
	const hasHover = Boolean(media && Object.hasOwn(media, "any-hover"));
	if (!hasPointer && !hasHover) return null;
	if (!primary) {
		const p = preferences();
		primary = {
			pointer: p & 64 ? "none" : p & 32 ? "coarse" : "fine",
			hover: p & 128 ? "none" : "hover"
		};
	}
	const primaryPtr = primary.pointer === "none" ? 0 : primary.pointer === "coarse" ? 1 : 2;
	const primaryHov = primary.hover === "none" ? 0 : 4;
	const pointer = hasPointer ? parseAnyPointer(media["any-pointer"]) : void 0;
	if (hasPointer && pointer !== null && (pointer & primaryPtr) !== primaryPtr) throw new Error(`prefer: any-pointer ${ANY_POINTERS[pointer]}: must include the primary pointer (${primary.pointer})`);
	const hover = hasHover ? parseAnyHover(media["any-hover"]) : void 0;
	if (hasHover && hover === 0 && primaryHov !== 0) throw new Error("prefer: any-hover none: cannot be none while the primary input hovers");
	return {
		hasPointer,
		pointer,
		hasHover,
		hover
	};
}
function mergeAnyInput(current, patch) {
	const next = { ...current ?? {} };
	if (patch.hasPointer) {
		if (patch.pointer == null) delete next.pointer;
		else next.pointer = patch.pointer;
	}
	if (patch.hasHover) {
		if (patch.hover == null) delete next.hover;
		else next.hover = patch.hover;
	}
	return next.pointer == null && next.hover == null ? null : next;
}
function preferAnyInput(next) {
	if (next == null) delete globalThis.__exactAnyInput;
	else globalThis.__exactAnyInput = { ...next };
}
function anyInputCode(p = preferences()) {
	const [coarse, fine, hover] = anyInputs();
	const primary = p & 64 ? 0 : p & 32 ? 1 : 2;
	const primaryHover = p & 128 ? 0 : 4;
	const sub = globalThis.__exactAnyInput;
	return (sub?.pointer != null ? primary | sub.pointer : primary | (coarse?.matches ? 1 : 0) | (fine?.matches ? 2 : 0)) | (sub?.hover != null ? primaryHover | sub.hover : primaryHover | (hover?.matches ? 4 : 0));
}
const handheld = (platform = globalThis) => Math.min(platform.screen?.width ?? Infinity, platform.screen?.height ?? Infinity) < 600;
function screenOrientation() {
	const screen = globalThis.screen;
	return screen?.orientation ?? {
		type: (screen?.height ?? innerHeight) >= (screen?.width ?? innerWidth) ? "portrait-primary" : "landscape-primary",
		angle: 0
	};
}
function orientationCode() {
	const { type, angle } = screenOrientation();
	const kind = [
		"portrait-primary",
		"landscape-primary",
		"portrait-secondary",
		"landscape-secondary"
	].indexOf(type);
	return 16 | angle / 90 << 2 | kind;
}
const onPreferences = (changed, watchAnyInput = true) => {
	globalThis.screen?.orientation?.addEventListener?.("change", changed);
	queries().forEach(([q]) => q.addEventListener("change", changed));
	updates().forEach((q) => q?.addEventListener?.("change", changed));
	if (watchAnyInput) anyInputs().forEach((q) => q?.addEventListener?.("change", changed));
	let resolution;
	const watch = () => {
		resolution?.removeEventListener?.("change", rescaled);
		resolution = globalThis.matchMedia?.(`(resolution: ${globalThis.devicePixelRatio || 1}dppx)`);
		resolution?.addEventListener("change", rescaled);
	};
	const rescaled = () => {
		watch();
		changed();
	};
	watch();
};
const BOOL_PAGE = new Set([
	"frozen",
	"online",
	"can-share",
	"can-share-files",
	"can-share-pictures",
	"can-open-files",
	"has-focus",
	"iframe-partition",
	"presented"
]);
const ENUM_PAGE = new Map([
	["screen-reader", [
		"on",
		"off",
		"unknown"
	]],
	["visibility-state", ["visible", "hidden"]],
	["gpu-tier", [
		"low",
		"mid",
		"high"
	]]
]);
function checkPage(page, platform = globalThis) {
	const scale = platform.devicePixelRatio > 0 ? platform.devicePixelRatio : 1, next = {};
	for (const [name, raw] of Object.entries(page ?? {})) {
		const value = String(raw), n = Number(value);
		if (ENUM_PAGE.get(name)?.includes(value)) next[name] = value;
		else if (BOOL_PAGE.has(name) && (value === "true" || value === "false")) next[name] = value === "true";
		else if (name === "root-font-size" && n > 0 && Number.isFinite(n)) next[name] = n;
		else if (name === "display-scale" && n > 0 && Number.isFinite(n)) {
			if (Math.abs(scale - n) > .01) throw new Error(`prefer: display-scale: ${value}: the page's is ${scale}, which the browser sets (its own emulation, or the device)`);
		} else throw Object.assign(new Error(`prefer: ${name}: ${value} is not a page fact this host sets`), [
			"keyboard-navigation",
			"bold-text",
			"ask-siri"
		].includes(name) ? {} : { malformed: true });
	}
	return next;
}
function preferSteps(restoring, steps) {
	const failed = [];
	for (const step of steps) try {
		step();
	} catch (e) {
		if (!restoring) throw e;
		failed.push(e?.message ?? String(e));
	}
	return failed.length ? ` (rollback failed: ${failed.join("; ")})` : "";
}
const PREFER_ROOT_FONT = "exact-prefer-root-font-size";
const isPendingFontSize = (style) => Boolean(style && style.length > 0 && Array.prototype.includes.call(style, "font-size") && !style.getPropertyValue?.("font-size"));
function preferRootFontRule(doc, root, text) {
	const existing = doc?.getElementById?.(PREFER_ROOT_FONT);
	if (text == null) {
		existing?.remove();
		return;
	}
	const rule = existing ?? doc?.createElement?.("style");
	if (!rule) return;
	if (!existing) {
		rule.id = PREFER_ROOT_FONT;
		const host = doc.head ?? root;
		if (host?.prepend) host.prepend(rule);
		else host?.append?.(rule);
	}
	rule.textContent = text;
}
function snapshotRootFont(root) {
	const el = root?.style ? root : null, style = el ? el.style : root, doc = el?.ownerDocument ?? null;
	const val = (p) => style.getPropertyValue?.(p) ?? (p === "font-size" ? style.fontSize ?? "" : "");
	const prio = (p) => style.getPropertyPriority?.(p) ?? "";
	const has = (p) => style.length > 0 ? Array.prototype.includes.call(style, p) : Boolean(val(p) || prio(p));
	const size = val("font-size"), sizePrio = prio("font-size"), pending = isPendingFontSize(style);
	const ruleText = doc?.getElementById?.(PREFER_ROOT_FONT)?.textContent ?? null;
	const host = val("--exact-host-font-size"), hostPrio = prio("--exact-host-font-size"), hasHost = has("--exact-host-font-size");
	return () => {
		const set = (p, v, pr) => style.setProperty ? style.setProperty(p, v, pr) : p === "font-size" && (style.fontSize = v);
		const del = (p) => style.removeProperty ? style.removeProperty(p) : p === "font-size" && (style.fontSize = "");
		const failed = [];
		const step = (fn) => {
			try {
				fn();
			} catch (e) {
				failed.push(e);
			}
		};
		step(() => preferRootFontRule(doc, el, ruleText));
		if (!pending) step(() => {
			if (size) set("font-size", size, sizePrio);
			else del("font-size");
		});
		step(() => {
			if (hasHost) set("--exact-host-font-size", host || " ", hostPrio);
			else del("--exact-host-font-size");
		});
		step(() => {
			doc?.defaultView?.exact?.onRootFontSize?.();
		});
		if (failed.length) throw failed.length === 1 ? failed[0] : new Error(failed.map((e) => e?.message ?? String(e)).join("; "));
	};
}
function preparePrefer(req, readBefore, root, checkFoldSize = true) {
	const display = req.media?.["display-mode"] ?? void 0, foldReq = req.fold ? Object.keys(req.fold).length ? req.fold : null : void 0;
	if (req.page) checkPage(req.page);
	if (display != null) checkDisplayMode(display);
	const anyInputPatch = checkAnyInput(req.media);
	const anyInput = anyInputPatch ? mergeAnyInput(globalThis.__exactAnyInput ?? null, anyInputPatch) : void 0;
	const nextFold = foldReq !== void 0 ? checkFold(foldReq, checkFoldSize) : void 0;
	const read = req.page ? readBefore() : null;
	return {
		display,
		anyInput,
		foldReq,
		nextFold,
		before: {
			page: read ? Object.fromEntries(Object.keys(req.page).filter((k) => k !== "display-scale" && Object.hasOwn(read, k)).map((k) => [k, read[k]])) : void 0,
			font: req.page?.["root-font-size"] !== void 0 && root ? snapshotRootFont(root) : null,
			fold: req.fold ? globalThis.exact?.foldSubstitute ? { ...globalThis.exact.foldSubstitute } : null : void 0,
			display: display != null ? "__exactDisplayMode" in globalThis ? globalThis.__exactDisplayMode : null : void 0,
			anyInput: anyInputPatch ? globalThis.__exactAnyInput ? { ...globalThis.__exactAnyInput } : null : void 0
		}
	};
}
function watchRootFontSize(changed, platform = globalThis) {
	const doc = platform.document, root = doc?.documentElement;
	if (!doc || !root || typeof root.computedStyleMap !== "function" && typeof platform.getComputedStyle !== "function") return () => {};
	let wrap = null, probe = null, resize = null, mutate = null, waiting = false, stopped = false;
	const check = () => {
		if (!stopped) changed();
	};
	const attachProbe = () => {
		waiting = false;
		if (stopped || resize || !doc.body || typeof platform.ResizeObserver !== "function") return;
		wrap = doc.createElement("div");
		wrap.setAttribute("aria-hidden", "true");
		wrap.style.cssText = "all:initial;display:block;position:fixed;top:0;left:0;width:0;height:0;overflow:hidden;visibility:hidden;pointer-events:none;contain:strict";
		probe = doc.createElement("div");
		probe.style.cssText = "all:initial;display:block;width:10000rem;height:1rem";
		wrap.append(probe);
		doc.body.append(wrap);
		resize = new platform.ResizeObserver(check);
		resize.observe(probe);
	};
	if (typeof platform.ResizeObserver === "function") {
		if (doc.body) attachProbe();
		else if (typeof doc.addEventListener === "function") {
			waiting = true;
			doc.addEventListener("DOMContentLoaded", attachProbe, { once: true });
		}
	}
	if (typeof platform.MutationObserver === "function") {
		mutate = new platform.MutationObserver(check);
		mutate.observe(root, {
			attributes: true,
			attributeFilter: ["style", "class"]
		});
	}
	return () => {
		stopped = true;
		if (waiting) doc.removeEventListener?.("DOMContentLoaded", attachProbe);
		resize?.disconnect();
		mutate?.disconnect();
		wrap?.remove();
		resize = mutate = probe = wrap = null;
	};
}
function pageReporter(agent, platform = globalThis) {
	const facts = {
		"visibility-state": "visible",
		frozen: false,
		online: true,
		"can-share": true,
		"can-share-files": true,
		"can-share-pictures": false,
		"can-open-files": true,
		"has-focus": true,
		"root-font-size": 16,
		"screen-reader": "unknown",
		"gpu-tier": "high",
		"iframe-partition": false,
		presented: true
	}, cache = {
		persisted: false,
		restores: 0
	};
	let frozen = false;
	let seen = false;
	let sharesFiles;
	const canShareFiles = () => sharesFiles ??= (() => {
		try {
			return typeof platform.navigator.canShare === "function" && platform.navigator.canShare({ files: [new platform.File([""], "a.txt", { type: "text/plain" })] }) === true;
		} catch {
			return false;
		}
	})();
	const rootFontSize = () => agent ? facts["root-font-size"] : beneathApp(platform, () => readRootFontSize(platform)), displayScale = () => platform.devicePixelRatio > 0 ? platform.devicePixelRatio : 1;
	const loaded = agent ? "" : platform.performance?.getEntriesByType?.("navigation")?.[0]?.type;
	let told;
	const gpuTier = () => told ?? (handheld(platform) ? "low" : "high");
	const navigationType = ["reload", "back_forward"].includes(loaded) ? loaded : "navigate";
	const read = () => agent ? {
		...facts,
		"navigation-type": navigationType,
		...cache
	} : {
		...cache,
		"screen-reader": "unknown",
		frozen,
		"visibility-state": platform.document.visibilityState === "hidden" ? "hidden" : "visible",
		online: platform.navigator.onLine !== false,
		"can-share": typeof platform.navigator.share === "function",
		"can-share-files": canShareFiles(),
		"can-share-pictures": false,
		"can-open-files": typeof platform.showOpenFilePicker === "function",
		"has-focus": typeof platform.document.hasFocus !== "function" || platform.document.hasFocus(),
		"navigation-type": navigationType,
		"gpu-tier": gpuTier(),
		"iframe-partition": false,
		presented: seen
	};
	const bits = () => {
		const f = read();
		return ((f["visibility-state"] === "hidden" ? 1 : 0) | (f.frozen ? 128 : 0) | (f.online ? 0 : 2) | (f["can-share"] ? 4 : 0) | (f["can-open-files"] ? 8 : 0) | (f["has-focus"] ? 0 : 16) | (f["can-share-files"] ? 256 : 0) | (f["can-share-pictures"] ? 512 : 0) | [
			"navigate",
			"reload",
			"back_forward"
		].indexOf(f["navigation-type"]) + 1 << 5 | (f.persisted ? 1024 : 0) | Math.max(0, [
			"high",
			"mid",
			"low"
		].indexOf(f["gpu-tier"])) << 11 | (f["iframe-partition"] ? 8192 : 0) | (f.restores & 65535) << 16) >>> 0;
	};
	const prefer = (page) => {
		Object.assign(facts, checkPage(page, platform));
		if (page?.["root-font-size"] !== void 0) {
			const doc = platform.document, root = doc.documentElement, { style } = root, px = `${facts["root-font-size"]}px`;
			if (isPendingFontSize(style)) preferRootFontRule(doc, root, `:where(:root){font-size:${px}!important}`);
			else {
				preferRootFontRule(doc, root, null);
				style.fontSize = px;
			}
			style.setProperty("--exact-host-font-size", px);
			platform.exact?.onRootFontSize?.();
		}
	};
	const onChange = (changed) => {
		if (agent) return;
		platform.document.addEventListener("visibilitychange", changed);
		for (const name of ["freeze", "resume"]) platform.document.addEventListener(name, () => {
			frozen = name === "freeze";
			changed();
		});
		for (const name of [
			"online",
			"offline",
			"focus",
			"blur"
		]) platform.addEventListener(name, changed);
		for (const name of ["pagehide", "pageshow"]) platform.addEventListener(name, (e) => {
			if (!e.persisted) return;
			cache.persisted = name === "pagehide";
			if (name === "pageshow") cache.restores = cache.restores + 1 & 65535;
			changed();
		});
		const rootEl = platform.document?.documentElement;
		const canReadRoot = Boolean(rootEl && (typeof rootEl.computedStyleMap === "function" || typeof platform.getComputedStyle === "function"));
		let lastRoot = canReadRoot ? rootFontSize() : null;
		const checkRoot = () => {
			const next = rootFontSize();
			if (next !== lastRoot) {
				lastRoot = next;
				changed();
			}
		};
		watchRootFontSize(checkRoot, platform);
		if (canReadRoot) {
			let queued = false;
			onAppRootFontSize(platform.document, () => {
				if (queued) return;
				queued = true;
				queueMicrotask(() => {
					queued = false;
					checkRoot();
				});
			});
		}
	};
	return {
		bits,
		screenReaderCode: () => [
			"unknown",
			"off",
			"on"
		].indexOf(read()["screen-reader"]),
		fields: read,
		read: () => ({
			...read(),
			"root-font-size": rootFontSize(),
			"display-scale": displayScale()
		}),
		prefer,
		onChange,
		rootFontSize,
		displayScale,
		agent,
		tell: (tier) => {
			if (!agent) told = tier;
		},
		presentedNow: () => !agent && !seen && (seen = true)
	};
}
function placeReporter(params, platform = globalThis) {
	let seed;
	return () => {
		if (seed === void 0) seed = platform.__exactRender ? 0 : platform.crypto.getRandomValues(new Uint32Array(1))[0];
		return [
			platform.navigator.language,
			platform.Intl.DateTimeFormat().resolvedOptions().timeZone,
			seed,
			platform.Intl.DateTimeFormat().resolvedOptions().locale
		].join("\0");
	};
}
function timeReporter(params, platform = globalThis) {
	return (elapsed) => {
		return [Math.max(0, Math.floor(platform.Date.now() - elapsed)), -new platform.Date().getTimezoneOffset() || 0];
	};
}
function launchLocation(platform = globalThis, launch = launchURL(platform)) {
	const { pathname, search, hash = "" } = platform.location;
	return pathname + search + hash;
}
function launchVisits(platform = globalThis) {
	const entries = platform.navigation?.entries?.() ?? [], at = platform.navigation?.currentEntry?.index ?? -1;
	if (at <= 0 || at >= entries.length) return [];
	const urls = [];
	for (let i = at - 1; i >= 0; i--) {
		const entry = entries[i];
		if (!entry?.sameDocument || typeof entry.url !== "string" || !entry.url) break;
		try {
			urls.push(new URL(entry.url));
		} catch {
			break;
		}
	}
	if (!urls.length) return [];
	urls.reverse();
	const launch = launchURL(platform);
	return urls.map((location) => launchLocation({ location }, launch));
}
const launchURL = (platform = globalThis) => new URL(platform.performance?.getEntriesByType?.("navigation")[0]?.name || platform.location.href);
const launched = () => launchURL().searchParams;
let pageTime;
const reportTime = (elapsed) => (pageTime ??= timeReporter(launched()))(elapsed);
let pagePlace;
const reportPlace = () => (pagePlace ??= placeReporter(launched()))();
function shortcutParts(chord) {
	const parts = chord.split("+");
	let key;
	if (chord === "+") {
		parts.length = 0;
		key = "Plus";
	} else if (chord.endsWith("++")) {
		parts.splice(-2);
		key = "Plus";
	} else key = parts.pop();
	if (!parts.every((m) => [
		"Control",
		"Alt",
		"Shift",
		"Meta"
	].includes(m))) return null;
	if (key.length === 1 && !/[\s\p{Cc}]/u.test(key) || /^(Arrow(?:Up|Down|Left|Right)|Enter|Escape|Space|Tab|Backspace|Delete|Home|End|PageUp|PageDown|Insert|PrintScreen|Plus|F(?:[1-9]|[12]\d|3[0-5]))$/.test(key)) return {
		key,
		parts
	};
	return null;
}
function shortcutDisplayKeyboard(nav, platform) {
	const preferred = platform !== void 0 ? platform : nav === globalThis.navigator ? launchPlatform() : null;
	if (preferred && Object.hasOwn(AGENT_PLATFORMS, preferred)) {
		const code = AGENT_PLATFORMS[preferred];
		if (code !== null) return code;
	}
	return shortcutKeyboard(nav);
}
function formatShortcut(chord, nav = globalThis.navigator, platform = void 0) {
	const keyboard = shortcutDisplayKeyboard(nav, platform);
	if (!keyboard || /[\s\p{Cc}]/u.test(chord)) return "";
	const resolved = resolveChord(chord, keyboard);
	if (!resolved) return "";
	const parsed = shortcutParts(resolved);
	if (!parsed) return "";
	let { key, parts } = parsed;
	const mods = [
		"Control",
		"Alt",
		"Shift",
		"Meta"
	];
	const apple = keyboard === 1, windows = keyboard === 2;
	const named = {
		ArrowUp: [
			"↑",
			"Up arrow",
			"Up"
		],
		ArrowDown: [
			"↓",
			"Down arrow",
			"Down"
		],
		ArrowLeft: [
			"←",
			"Left arrow",
			"Left"
		],
		ArrowRight: [
			"→",
			"Right arrow",
			"Right"
		],
		Enter: [
			"↩",
			"Enter",
			"Enter"
		],
		Escape: [
			"⎋",
			"Esc",
			"Esc"
		],
		Space: [
			"Space",
			"Spacebar",
			"Space"
		],
		Tab: [
			"⇥",
			"Tab",
			"Tab"
		],
		Backspace: [
			"⌫",
			"Backspace",
			"Backspace"
		],
		Delete: [
			"⌦",
			"Delete",
			"Delete"
		],
		Home: [
			"↖",
			"Home",
			"Home"
		],
		End: [
			"↘",
			"End",
			"End"
		],
		PageUp: [
			"⇞",
			"Page up",
			"Page Up"
		],
		PageDown: [
			"⇟",
			"Page down",
			"Page Down"
		],
		Insert: [
			"Insert",
			"Insert",
			"Insert"
		],
		PrintScreen: [
			"Print Screen",
			"Print Screen",
			"Print"
		],
		Plus: [
			"+",
			"Plus sign",
			"+"
		],
		",": [
			",",
			"Comma",
			","
		],
		".": [
			".",
			"Period",
			"."
		],
		"-": [
			"-",
			"Minus sign",
			"-"
		]
	};
	if (Object.hasOwn(named, key)) key = named[key][apple ? 0 : windows ? 1 : 2];
	else if (/^[a-z]$/.test(key)) key = key.toUpperCase();
	const names = apple ? [
		"⌃",
		"⌥",
		"⇧",
		"⌘"
	] : [
		"Ctrl",
		"Alt",
		"Shift",
		windows ? "Windows logo key" : keyboard === 3 ? "Super" : "Meta"
	];
	return [...(windows ? [
		3,
		0,
		1,
		2
	] : [
		0,
		1,
		2,
		3
	]).filter((i) => parts.includes(mods[i])).map((i) => names[i]), key].join(apple ? "" : "+");
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/watch.js
const SCANNED_MAX = 64;
const NAME = /^[A-Za-z_][\w-]*$/;
const watches = new WeakMap();
const attribute = (name) => {
	if (!NAME.test(name)) throw new Error(`treeWatch: ${JSON.stringify(name)} is not an attribute name a selector can hold`);
};
function treeWatch(root) {
	let watch = watches.get(root);
	if (!watch) watches.set(root, watch = globalThis.MutationObserver?.prototype.takeRecords ? observed(root) : unobserved(root));
	return watch;
}
let nodeTypeGet;
let ownerDocGet;
const nodeType = (node) => (nodeTypeGet ??= Object.getOwnPropertyDescriptor(Node.prototype, "nodeType").get).call(node);
const ownerDoc = (node) => (ownerDocGet ??= Object.getOwnPropertyDescriptor(Node.prototype, "ownerDocument").get).call(node);
const has = (el, name) => Element.prototype.hasAttribute.call(el, name);
const query = (el, selector) => Element.prototype.querySelectorAll.call(el, selector);
const contains = (node, other) => globalThis.MutationObserver?.prototype.takeRecords ? Node.prototype.contains.call(node, other) : node.contains(other);
const rootNode = (node) => Node.prototype.getRootNode.call(node);
const inTreeOrder = (a, b) => Node.prototype.compareDocumentPosition.call(a, b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1;
function changes(records) {
	let changed = false;
	const before = new Map(), written = [];
	for (const record of records) {
		if (record.type === "childList" || record.attributeNamespace) {
			changed = true;
			continue;
		}
		const values = before.get(record.target) ?? new Map();
		before.set(record.target, values);
		if (!values.has(record.attributeName)) values.set(record.attributeName, record.oldValue);
	}
	for (const [target, values] of before) for (const [name, old] of values) {
		if ((name === null ? target.data : Element.prototype.getAttribute.call(target, name)) === old) continue;
		changed = true;
		if (name !== null) written.push([target, name]);
	}
	return {
		changed,
		written
	};
}
let documentGeneration = 0;
let documentObserver = null;
let documentElement;
function documentChanges() {
	if (document.documentElement !== documentElement) {
		documentObserver?.disconnect();
		documentElement = document.documentElement;
		documentObserver = new MutationObserver((records) => {
			if (changes(records).changed) documentGeneration++;
		});
		if (documentElement) documentObserver.observe(documentElement, { attributeOldValue: true });
		documentGeneration++;
	}
	if (changes(documentObserver.takeRecords()).changed) documentGeneration++;
	return documentGeneration;
}
function observed(root) {
	const carriers = new Map();
	let generation = 0, selector = "";
	const under = (node) => node !== root && contains(root, node);
	const add = (el) => {
		for (const kept of carriers.values()) {
			if (!has(el, kept.name)) continue;
			kept.set.add(el);
			kept.generation++;
		}
	};
	const scan = () => {
		for (const kept of carriers.values()) {
			kept.set.clear();
			kept.generation++;
		}
		for (const el of query(root, selector)) add(el);
	};
	const leave = (el) => {
		for (const kept of carriers.values()) if (kept.set.delete(el)) kept.generation++;
	};
	const take = (records) => {
		if (!records.length) return;
		const { changed, written } = changes(records);
		if (changed) generation++;
		if (!carriers.size) return;
		const removed = new Set(), added = new Set();
		const listItemCarrier = carriers.get("data-exact-list-item");
		for (const record of records) {
			if (record.type !== "childList") continue;
			if (listItemCarrier && nodeType(record.target) === 1 && has(record.target, listItemCarrier.name)) listItemCarrier.generation++;
			for (const node of record.removedNodes) if (nodeType(node) === 1) removed.add(node);
			for (const node of record.addedNodes) if (nodeType(node) === 1) added.add(node);
		}
		for (const [target, name] of written) {
			const kept = carriers.get(name.toLowerCase());
			if (!kept) continue;
			if (!under(target)) {
				if (kept.set.delete(target)) kept.generation++;
				continue;
			}
			kept.generation++;
			if (has(target, kept.name)) kept.set.add(target);
			else kept.set.delete(target);
		}
		if (added.size > SCANNED_MAX) return scan();
		for (const node of removed) {
			if (under(node)) continue;
			leave(node);
			for (const el of query(node, selector)) leave(el);
		}
		for (const el of added) {
			if (!under(el)) continue;
			add(el);
			for (const inner of query(el, selector)) add(inner);
		}
	};
	const observer = new MutationObserver(take);
	observer.observe(root, {
		subtree: true,
		childList: true,
		attributeOldValue: true,
		characterDataOldValue: true
	});
	const carried = (name) => {
		attribute(name);
		let kept = carriers.get(name.toLowerCase());
		if (!kept) {
			carriers.set(name.toLowerCase(), kept = {
				name,
				set: new Set(),
				generation: 0
			});
			selector = [...carriers.values()].map((c) => `[${c.name}]`).join(", ");
			for (const el of query(root, `[${name}]`)) kept.set.add(el);
		}
		return kept;
	};
	return {
		generation(...names) {
			take(observer.takeRecords());
			if (!names.length) return generation + documentChanges();
			let sum = 0;
			for (const name of names) sum += carried(name).generation;
			return sum;
		},
		carrying(name) {
			take(observer.takeRecords());
			return [...carried(name).set].sort(inTreeOrder);
		}
	};
}
const documentIds = new WeakMap();
const ID = (id) => `[id="${CSS.escape(id)}"]`;
const IDS_MAX = 64;
function withId(doc, id) {
	if (!id) throw new Error("withId: an empty id is no id");
	if (!globalThis.MutationObserver?.prototype.takeRecords) return [...doc.querySelectorAll(ID(id))];
	let ids = documentIds.get(doc);
	if (!ids) documentIds.set(doc, ids = idsOf(doc));
	return ids(id);
}
function descendantsWithId(container, id, doc, named) {
	const observed = !!globalThis.MutationObserver?.prototype.takeRecords;
	const targetDoc = doc ?? (observed ? ownerDoc(container) : container.ownerDocument);
	const root = observed ? rootNode(container) : container.getRootNode?.();
	if (targetDoc && root === targetDoc) return (named ?? withId(targetDoc, id)).filter((el) => el !== container && contains(container, el));
	return [...observed ? query(container, ID(id)) : container.querySelectorAll(ID(id))];
}
function idsOf(doc) {
	const byId = new Map(), keptAs = new Map();
	let selector = "";
	const place = (el) => {
		const was = keptAs.get(el);
		if (was !== void 0) {
			byId.get(was).delete(el);
			keptAs.delete(el);
		}
		const id = Element.prototype.getAttribute.call(el, "id"), set = contains(doc, el) && byId.get(id);
		if (set) {
			set.add(el);
			keptAs.set(el, id);
		}
	};
	const take = (records) => {
		if (!byId.size) return;
		const touched = new Set();
		for (const record of records) {
			if (record.type === "attributes") {
				touched.add(record.target);
				continue;
			}
			for (const nodes of [record.removedNodes, record.addedNodes]) for (const node of nodes) {
				if (nodeType(node) !== 1) continue;
				touched.add(node);
				for (const el of query(node, selector)) touched.add(el);
			}
		}
		for (const el of touched) place(el);
	};
	const observer = new MutationObserver(take);
	observer.observe(doc, {
		subtree: true,
		childList: true,
		attributeFilter: ["id"]
	});
	return (id) => {
		take(observer.takeRecords());
		let set = byId.get(id);
		byId.delete(id);
		if (!set) {
			if (byId.size === IDS_MAX) {
				const [oldest, left] = byId.entries().next().value;
				for (const el of left) keptAs.delete(el);
				byId.delete(oldest);
			}
			set = new Set(doc.querySelectorAll(ID(id)));
			for (const el of set) keptAs.set(el, id);
			selector = [...byId.keys(), id].map(ID).join(", ");
		}
		byId.set(id, set);
		return [...set].sort(inTreeOrder);
	};
}
function unobserved(root) {
	let generation = 0;
	return {
		generation: (...names) => (names.forEach(attribute), ++generation),
		carrying: (name) => (attribute(name), [...root.querySelectorAll(`[${name}]`)])
	};
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/page-scroll.js
const PAGE = "data-exact-page-scroller";
const HELD = "data-exact-page-held";
const HOLDS = "data-exact-page-holds";
const FITS = "data-exact-page-fits";
const offers = new Map();
let marker = null;
let changed = false;
let holding = null;
let place = null;
let room = 0;
let resized$1 = null;
let resizeFrame = 0;
const fit = () => holding && holding.scroller !== holding.route && holding.route.toggleAttribute(FITS, holding.scroller.getBoundingClientRect().bottom - holding.route.getBoundingClientRect().top < parseFloat(getComputedStyle(holding.route).minHeight) + 1);
const places = new WeakMap();
const placeOf = (el) => places.get(el) ?? [el.scrollLeft, el.scrollTop];
const keepPlace = (el, at) => places.set(el, at);
function onPageOffer(mark) {
	marker = mark;
}
function projected() {
	if (changed) {
		changed = false;
		marker?.();
	}
}
const authored$1 = (el) => el.getAttribute("data-scrolldocument") === "true";
const offpage = (el) => el.hasAttribute("data-exact-offpage");
function routeScroller(route) {
	const scrolls = (el) => !offpage(el) && (el.hasAttribute(PAGE) || authored$1(el) || /^(auto|scroll)$/.test(getComputedStyle(el).overflowY)), named = route.getAttribute("data-navigationscroll");
	if (named) return descendantsWithId(route, named).find(scrolls) ?? null;
	let level = [route];
	for (let depth = 0; depth < 8 && level.length && level.length <= 256; depth++) {
		const hit = level.find(scrolls);
		if (hit) return hit;
		level = level.flatMap((el) => offpage(el) || getComputedStyle(el).display === "none" ? [] : [...el.children].filter((child) => !child.hasAttribute("popover") && child.localName !== "dialog"));
	}
	return null;
}
function pageOffer(owns) {
	let found = null;
	for (const [nav, offer] of offers) if (!nav.isConnected) offers.delete(nav);
	else if (!found && offer.held && offer.route.isConnected && offer.scroller.isConnected && !owns(offer.scroller)) found = offer;
	return found;
}
function holdPage(offer) {
	if (offer !== holding) hold$1(offer);
}
function hold$1(offer) {
	for (const { el } of holding?.held.boxes ?? []) {
		el.removeAttribute(HELD);
		for (const name of [
			"--exact-page-top",
			"--exact-page-left",
			"--exact-page-right"
		]) el.style.removeProperty(name);
	}
	holding?.route.removeAttribute(HOLDS);
	holding?.route.removeAttribute(FITS);
	holding?.route.style.removeProperty("--exact-page-room");
	if (resizeFrame) {
		(typeof cancelAnimationFrame === "function" ? cancelAnimationFrame : clearTimeout)(resizeFrame);
		resizeFrame = 0;
	}
	resized$1?.disconnect();
	holding = offer;
	place = null;
	room = 0;
	if (!offer) return;
	const { route, scroller, held } = offer;
	route.toggleAttribute(FITS, held.fits);
	resized$1 ??= typeof ResizeObserver === "function" ? new ResizeObserver(() => {
		place?.(false, true);
		if (resizeFrame) return;
		resizeFrame = (typeof requestAnimationFrame === "function" ? requestAnimationFrame : (f) => setTimeout(f, 0))(() => {
			resizeFrame = 0;
			if (!holding) return;
			place ? place(true) : fit();
		});
	}) : null;
	resized$1?.observe(scroller);
	if (!held.boxes.length) return;
	for (const { el, left, right } of held.boxes) {
		const start = el.parentElement === route && el.localName === "header" ? "0px" : "var(--exact-page-start, 0px)";
		el.setAttribute(HELD, "");
		el.style.setProperty("--exact-page-left", held.rtl ? `${left}px` : `calc(${start} + ${left}px)`);
		el.style.setProperty("--exact-page-right", held.rtl ? `calc(${start} + ${right}px)` : `${right}px`);
	}
	route.setAttribute(HOLDS, "");
	place = (checkFit = false, inObserver = false) => {
		const grown = (above) => above.reduce((by, [el, height]) => by + el.offsetHeight - height, 0);
		const { bar } = held, lift = !bar || offer.clear && bar.over ? 0 : bar.el.getBoundingClientRect().height + bar.margin;
		const at = ({ top, under, above }) => top + (under ? lift : 0) + grown(above);
		const tops = held.boxes.map(at);
		const scrollerRect = scroller.getBoundingClientRect(), routeRect = route.getBoundingClientRect();
		const minHeight = checkFit || inObserver ? parseFloat(getComputedStyle(route).minHeight) : NaN;
		const self = scroller === route, nextRoom = self ? lift : Math.max(0, room + at(held) - (scrollerRect.top - routeRect.top));
		const delta = nextRoom - room;
		const fits = !self && scrollerRect.bottom + delta - routeRect.top < minHeight + 1;
		if (inObserver && (route.hasAttribute(FITS) || fits)) return;
		room = nextRoom;
		held.boxes.forEach(({ el }, i) => {
			const val = `${tops[i]}px`;
			if (el.style.getPropertyValue("--exact-page-top") !== val) el.style.setProperty("--exact-page-top", val);
		});
		const roomVal = `${room}px`;
		if (route.style.getPropertyValue("--exact-page-room") !== roomVal) route.style.setProperty("--exact-page-room", roomVal);
		if (checkFit) route.toggleAttribute(FITS, fits);
	};
	if (held.exactTop !== null) {
		const { bar } = held, lift = !bar || offer.clear && bar.over ? 0 : bar.flow;
		const at0 = ({ top, under }) => top + (under ? lift : 0);
		room = Math.max(0, at0(held) - held.exactTop);
		for (const box of held.boxes) box.el.style.setProperty("--exact-page-top", `${at0(box)}px`);
		route.style.setProperty("--exact-page-room", `${room}px`);
	} else {
		route.style.setProperty("--exact-page-room", "0px");
		place(false);
	}
	for (const { el } of held.boxes) resized$1?.observe(el);
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/facts.js
function drawnBox(el, space, node) {
	if (!el?.getClientRects().length) return null;
	const r = el.getBoundingClientRect();
	const origin = space === "owner" ? [-(globalThis.scrollX ?? 0), -(globalThis.scrollY ?? 0)] : space === "window" ? [0, 0] : node?.getClientRects().length && !transformed(node) ? [node.getBoundingClientRect().left, node.getBoundingClientRect().top] : null;
	return {
		size: [r.width, r.height],
		frame: origin && [
			r.left - origin[0],
			r.top - origin[1],
			r.width,
			r.height
		]
	};
}
function transformed(el) {
	for (let e = el; e?.nodeType === 1; e = e.parentElement) {
		const s = getComputedStyle(e);
		if (s.transform && s.transform !== "none" || s.scale && s.scale !== "none" || s.rotate && s.rotate !== "none" || s.translate && s.translate !== "none") return true;
	}
	return false;
}
let PopoverOpen;
const knowsPopoverOpen = () => PopoverOpen ??= globalThis.CSS?.supports?.("selector(:popover-open)") ?? true;
const openPopover = (el) => !!el && knowsPopoverOpen() && (globalThis.Element?.prototype?.matches && el instanceof Element ? Element.prototype.matches.call(el, ":popover-open") : el.matches(":popover-open"));
const withOpenPopovers = (selector, popovers = ":popover-open") => knowsPopoverOpen() ? `${selector},${popovers}` : selector;
let TopLayer;
const topLayer = () => TopLayer ??= [
	":popover-open",
	":modal",
	":fullscreen"
].filter((p) => globalThis.CSS?.supports?.(`selector(${p})`) ?? true).join(", ");
const containsFixed = (s) => [
	"transform",
	"translate",
	"rotate",
	"scale",
	"perspective",
	"filter",
	"backdropFilter"
].some((p) => (s[p] ?? "none") !== "none") || s.transformStyle === "preserve-3d" || ["auto", "hidden"].includes(s.contentVisibility) || /\b(layout|paint|strict|content)\b/.test(s.contain ?? "") || (s.willChange ?? "").split(",").some((name) => WILL_CONTAIN.has(name.trim()));
const WILL_CONTAIN = new Set([
	"transform",
	"translate",
	"rotate",
	"scale",
	"perspective",
	"transform-style",
	"filter",
	"backdrop-filter",
	"contain"
]);
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/layers.js
const opening = [];
let order = 0;
let stamping = false;
function stampOpenings() {
	if (stamping || !globalThis.addEventListener) return;
	stamping = true;
	addEventListener("beforetoggle", (e) => {
		for (let i = opening.length - 1; i >= 0; i--) if (opening[i].eventPhase === Event.NONE) opening.splice(i, 1);
		if (e.exactStamped || e.newState !== "open" || e.target.localName !== "dialog" && !Element.prototype.hasAttribute.call(e.target, "popover")) return;
		e.exactStamped = true;
		e.target.exactOpened = ++order;
		for (let i = opening.length - 1; i >= 0; i--) {
			const target = opening[i].target;
			if (!Element.prototype.matches.call(target, withOpenPopovers("dialog:modal"))) target.exactOpened = ++order;
		}
		opening.push(e);
	}, true);
}
function openLayers() {
	const top = [...document.querySelectorAll(withOpenPopovers("dialog:modal"))];
	const modals = top.filter((el) => el.matches?.("dialog:modal"));
	if (!modals.length) return {
		modal: null,
		layers: null,
		popovers: top
	};
	const front = Math.max(0, ...modals.map((el) => el.exactOpened ?? 0));
	const modal = modals.findLast((el) => (el.exactOpened ?? 0) === front);
	const layers = top.filter((el) => el === modal || modal.contains(el) && (el.exactOpened ?? 0) >= front);
	return {
		modal,
		layers,
		popovers: layers.filter((el) => el !== modal && !el.matches?.("dialog:modal"))
	};
}
function modalLayers() {
	return openLayers().layers;
}
let parentElGet;
function inertAncestor(el) {
	const has = (n, a) => globalThis.Element?.prototype?.hasAttribute && n instanceof Element ? Element.prototype.hasAttribute.call(n, a) : n.hasAttribute(a);
	const next = (n) => {
		if (globalThis.Node?.prototype && n instanceof Node) {
			parentElGet ??= Object.getOwnPropertyDescriptor(Node.prototype, "parentElement")?.get ?? false;
			return parentElGet ? parentElGet.call(n) : n.parentElement;
		}
		return n.parentElement;
	};
	for (let node = el; node; node = next(node)) {
		if (has(node, "inert") || has(node, "data-exact-dismissing") && has(node, "popover") && node.localName !== "dialog" && !openPopover(node)) return node;
		if (node.localName === "dialog" && (globalThis.Element?.prototype?.matches && node instanceof Element ? Element.prototype.matches.call(node, ":modal") : node.matches(":modal"))) return null;
	}
	return null;
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/scroll.js
function scrollFollowers(positionContexts, schedule = (fn, ms) => setTimeout(fn, ms), cancel = (t) => clearTimeout(t)) {
	const followedScrolls = new Map();
	const docTarget = () => typeof globalThis.addEventListener === "function" ? globalThis : globalThis.document ?? null;
	function documentTargets(el) {
		const doc = el.ownerDocument ?? globalThis.document;
		const out = [];
		for (const node of [
			doc?.documentElement,
			doc?.scrollingElement,
			doc?.body,
			doc?.getElementById?.("exact-root")
		]) if (node && node !== el && !out.includes(node)) out.push(node);
		return out;
	}
	function isDocPort(el, scroller) {
		const doc = scroller.ownerDocument ?? globalThis.document;
		return el === doc || el === globalThis || el === doc?.scrollingElement || el === doc?.documentElement || el === doc?.body;
	}
	function unbind(s) {
		const t = s.target;
		if (!t) return;
		t.removeEventListener("scroll", s.scrolled);
		t.removeEventListener("scrollend", s.ended);
		t.removeEventListener("touchstart", s.touchStart);
		t.removeEventListener("touchend", s.touchEnd);
		t.removeEventListener("touchcancel", s.touchEnd);
		t.removeEventListener("wheel", s.wheeled);
		s.target = null;
	}
	function bind(s, target) {
		if (s.target === target) return;
		unbind(s);
		s.touching = false;
		s.userScrolling = false;
		cancel(s.userQuiet);
		s.userQuiet = null;
		if (!target?.addEventListener) return;
		target.addEventListener("scroll", s.scrolled, { passive: true });
		target.addEventListener("scrollend", s.ended, { passive: true });
		target.addEventListener("touchstart", s.touchStart, { passive: true });
		target.addEventListener("touchend", s.touchEnd, { passive: true });
		target.addEventListener("touchcancel", s.touchEnd, { passive: true });
		target.addEventListener("wheel", s.wheeled, { passive: true });
		s.target = target;
	}
	function rememberScroll(s) {
		const port = scrollPort(s.el);
		s.top = port.scrollTop;
		s.height = port.scrollHeight;
		s.port = port.clientHeight;
		s.end = s.top >= s.height - s.port - 1;
	}
	const QUIET_MS = 300;
	function quiet(s) {
		cancel(s.owned.quiet);
		s.owned.quiet = schedule(() => release(s), QUIET_MS);
	}
	function release(s) {
		if (!s.owned) return;
		cancel(s.owned.quiet);
		s.owned = null;
		rememberScroll(s);
	}
	function own(el, direct = false) {
		const owned = [];
		for (const s of [...followedScrolls.values()]) {
			if (!s.el.isConnected) {
				followScroll(s.el, false);
				continue;
			}
			const page = pageScroller(s.el);
			const port = page ? scrollPort(s.el) : s.el;
			if (s.el === el || page && isDocPort(el, s.el) || !direct && (s.el.contains(el) || page && port?.contains?.(el))) {
				s.owned ??= { quiet: null };
				quiet(s);
				owned.push(s);
			}
		}
		return owned;
	}
	function syncObservers(s, page) {
		const docs = page ? documentTargets(s.el) : [];
		const docsChanged = docs.length !== s.docs.length || docs.some((node, i) => node !== s.docs[i]);
		s.listChanged ||= !s.list || s.list.takeRecords().length > 0;
		if (!s.listChanged && !docsChanged) return;
		let children = s.children;
		let childrenChanged = false;
		if (s.listChanged) {
			s.listChanged = false;
			children = [...s.el.children];
			childrenChanged = children.length !== s.children.length || children.some((el, i) => el !== s.children[i]);
		}
		if (childrenChanged || docsChanged) {
			s.observer.disconnect();
			s.observer.observe(s.el);
			for (const child of children) s.observer.observe(child);
			for (const node of docs) if (!children.includes(node)) s.observer.observe(node);
			s.children = children;
			s.docs = docs;
		}
	}
	function settleFollow(s) {
		if (!s.el.isConnected) {
			followScroll(s.el, false);
			return;
		}
		const page = pageScroller(s.el);
		if (page !== s.page) {
			s.page = page;
			bind(s, page ? docTarget() : s.el);
		}
		const port = scrollPort(s.el);
		const max = Math.max(0, port.scrollHeight - port.clientHeight);
		if (s.end && !s.owned && !s.touching && !s.userScrolling && port.scrollTop >= -.5 && port.scrollTop <= max + .5) {
			if (Math.abs(port.scrollTop - max) > .5) port.scrollTop = max;
		}
		rememberScroll(s);
		syncObservers(s, page);
	}
	function followScroll(el, enabled) {
		const old = followedScrolls.get(el);
		if (old || !enabled) {
			if (old && !enabled) {
				old.observer.disconnect();
				old.list?.disconnect();
				unbind(old);
				if (old.owned) cancel(old.owned.quiet);
				cancel(old.userQuiet);
				followedScrolls.delete(el);
			}
			return;
		}
		const page = pageScroller(el);
		const s = {
			el,
			page,
			target: null,
			top: 0,
			height: 0,
			port: 0,
			end: true,
			owned: null,
			touching: false,
			userScrolling: false,
			userQuiet: null,
			children: [],
			docs: [],
			list: null,
			listChanged: true
		};
		if (globalThis.MutationObserver?.prototype.takeRecords) {
			s.list = new MutationObserver(() => {
				s.listChanged = true;
			});
			s.list.observe(el, { childList: true });
		}
		const markUserScroll = () => {
			s.userScrolling = true;
			cancel(s.userQuiet);
			s.userQuiet = schedule(() => {
				s.userScrolling = false;
				s.userQuiet = null;
			}, QUIET_MS);
		};
		s.observed = () => {
			const port = scrollPort(s.el);
			if (port.scrollTop < s.top - 1 && port.scrollTop < port.scrollHeight - port.clientHeight - 1) {
				s.end = false;
				s.top = port.scrollTop;
				return;
			}
			if (port.scrollHeight === s.height && port.clientHeight === s.port) rememberScroll(s);
		};
		const ignoreDocEvent = (event) => s.page && (!pageScroller(s.el) || event && !isDocumentScroll(event));
		s.scrolled = (event) => {
			if (ignoreDocEvent(event)) return;
			if (s.owned) quiet(s);
			s.observed();
		};
		s.ended = (event) => {
			if (ignoreDocEvent(event)) return;
			s.userScrolling = false;
			cancel(s.userQuiet);
			s.userQuiet = null;
			release(s);
		};
		s.touchStart = () => {
			if (!s.page || pageScroller(s.el)) s.touching = true;
		};
		s.touchEnd = () => {
			s.touching = false;
		};
		s.wheeled = () => {
			if (!s.page || pageScroller(s.el)) markUserScroll();
		};
		s.observer = new ResizeObserver(() => {
			settleFollow(s);
			positionContexts();
		});
		s.docs = page ? documentTargets(el) : [];
		s.observer.observe(el);
		for (const node of s.docs) s.observer.observe(node);
		bind(s, page ? docTarget() : el);
		followedScrolls.set(el, s);
	}
	return {
		followedScrolls,
		followScroll,
		settleFollow,
		rememberScroll,
		own,
		release
	};
}
const pageScroller = (el) => !!el?.isConnected && (el.getAttribute?.("data-scrolldocument") === "true" && !el.hasAttribute?.("data-exact-offpage") || !!el.hasAttribute?.(PAGE)) && !!globalThis.document?.documentElement?.hasAttribute?.("data-scrolldocument");
const scrollPort = (el) => pageScroller(el) ? document.scrollingElement ?? document.documentElement : el;
const scrollValues = (port) => [
	port.scrollLeft,
	port.scrollTop,
	port.scrollWidth,
	port.scrollHeight,
	port.clientWidth,
	port.clientHeight
];
const isDocumentScroll = (event) => {
	const doc = globalThis.document;
	const t = event?.target;
	return t === doc || t === globalThis || t === doc?.scrollingElement || t === doc?.documentElement;
};
let scrollLocked = false;
let lockedScroll = null;
let lockWatchInstalled = false;
let lockedTouch = null;
let lockedScrollChain = null;
let lockedActive = [];
let clippedEls = new Set();
const isDocumentScrollLocked = () => scrollLocked;
const MAY_BE_MODAL = "dialog, [role=\"alertdialog\"]";
let mayBeModal = null;
let mayBeModalIn = null;
let mayBeModalWatch = null;
const keepMayBeModal = (records) => {
	const matches = (el) => Element.prototype.matches.call(el, MAY_BE_MODAL);
	const within = (el) => Element.prototype.querySelectorAll.call(el, MAY_BE_MODAL);
	for (const record of records) {
		if (record.type === "attributes") {
			if (matches(record.target) && mayBeModalIn.contains(record.target)) mayBeModal.add(record.target);
			else mayBeModal.delete(record.target);
			continue;
		}
		for (const node of record.removedNodes) {
			if (nodeType(node) !== 1 || mayBeModalIn.contains(node)) continue;
			mayBeModal.delete(node);
			for (const inner of within(node)) mayBeModal.delete(inner);
		}
		for (const node of record.addedNodes) {
			if (nodeType(node) !== 1 || !mayBeModalIn.contains(node)) continue;
			if (matches(node)) mayBeModal.add(node);
			for (const inner of within(node)) mayBeModal.add(inner);
		}
	}
};
const openModals = () => {
	const doc = globalThis.document;
	if (typeof doc?.querySelectorAll !== "function") return [];
	const selector = withOpenPopovers("dialog:modal", "[role=\"alertdialog\"]:popover-open");
	if (!globalThis.MutationObserver?.prototype.takeRecords) return [...doc.querySelectorAll(selector)];
	if (mayBeModalIn !== doc) {
		mayBeModalWatch?.disconnect();
		mayBeModalIn = doc;
		mayBeModal = new Set(doc.querySelectorAll(MAY_BE_MODAL));
		mayBeModalWatch = new MutationObserver(keepMayBeModal);
		mayBeModalWatch.observe(doc, {
			subtree: true,
			childList: true,
			attributeFilter: ["role"]
		});
	}
	keepMayBeModal(mayBeModalWatch.takeRecords());
	return [...mayBeModal].filter((el) => Element.prototype.matches.call(el, selector)).sort(inTreeOrder);
};
function canScrollAxis(offset, max, rev, delta) {
	const pos = rev ? -offset : offset;
	return (rev ? delta < 0 : delta > 0) ? pos > 0 : pos < max - 1;
}
function canScrollInDirection(node, oy, ox, revX, revY, dx, dy) {
	const canY = (oy === "auto" || oy === "scroll") && node.scrollHeight > node.clientHeight + 1;
	const canX = (ox === "auto" || ox === "scroll") && node.scrollWidth > node.clientWidth + 1;
	if (!canY && !canX) return false;
	if (dx === null || dy === null || dx === 0 && dy === 0) return true;
	if (Math.abs(dy) >= Math.abs(dx)) return canY && canScrollAxis(node.scrollTop, node.scrollHeight - node.clientHeight, revY, dy);
	return canX && canScrollAxis(node.scrollLeft, node.scrollWidth - node.clientWidth, revX, dx);
}
function resolveLockedScrollChain(target, modals) {
	let node = typeof Element === "function" && target instanceof Element ? target : target?.parentElement;
	if (!node) return [];
	if (modals.length) {
		const front = modals.sort((a, b) => (a.exactOpened ?? 0) - (b.exactOpened ?? 0)).at(-1);
		if (front && !front.contains(node)) return [];
	}
	if (inertAncestor(node) !== null) return [];
	if (node.closest?.("input[type=\"range\"]")) return "range";
	const chain = [], docEl = document.documentElement, body = document.body;
	while (node && node !== body && node !== docEl) {
		if (!pageScroller(node)) {
			const style = getComputedStyle(node);
			const oy = style.overflowY, ox = style.overflowX;
			if (oy === "auto" || oy === "scroll" || ox === "auto" || ox === "scroll") {
				const flex = !!style.display?.endsWith("flex");
				const revX = style.direction === "rtl" !== (flex && style.flexDirection === "row-reverse");
				const revY = flex && style.flexDirection === "column-reverse";
				chain.push({
					node,
					oy,
					ox,
					revX,
					revY
				});
			}
		}
		node = node.parentElement;
	}
	return chain;
}
function hasLiveInnerScroller(chain, dx, dy) {
	if (chain === "range") return true;
	for (const entry of chain) if (canScrollInDirection(entry.node, entry.oy, entry.ox, entry.revX, entry.revY, dx, dy)) return true;
	return false;
}
function onLockedTouchStart(event) {
	if (!scrollLocked) return;
	const t = event.touches?.length === 1 ? event.touches[0] : null;
	lockedTouch = t ? [t.clientX, t.clientY] : null;
	lockedScrollChain = resolveLockedScrollChain(event.target, openModals());
}
function clearLockedTouch() {
	lockedTouch = null;
	lockedScrollChain = null;
}
function onLockedTouchMove(event) {
	if (!scrollLocked || !event.cancelable || (event.touches?.length ?? 0) > 1) return;
	let dx = null, dy = null;
	const t = event.touches?.length === 1 ? event.touches[0] : null;
	if (t) {
		if (lockedTouch) {
			dx = t.clientX - lockedTouch[0];
			dy = t.clientY - lockedTouch[1];
		}
		lockedTouch = [t.clientX, t.clientY];
	}
	if (!hasLiveInnerScroller(lockedScrollChain ?? resolveLockedScrollChain(event.target, openModals()), dx, dy)) event.preventDefault();
}
function clearLockedClips() {
	for (const el of clippedEls) {
		el.removeAttribute?.("data-exact-scroll-clip");
		el.style?.removeProperty?.("--exact-scroll-clip-bottom");
	}
	clippedEls.clear();
}
function syncLockedClips(active = lockedActive, modals = openModals()) {
	const doc = globalThis.document, docEl = doc?.documentElement;
	if (!docEl || !scrollLocked) {
		clearLockedClips();
		return;
	}
	const bottom = globalThis.innerHeight || docEl.clientHeight || 0;
	const next = new Set();
	if (bottom > 0) for (const e of active) {
		if (!e?.isConnected) continue;
		const root = inertAncestor(e);
		const target = root && root !== docEl && root !== doc.body && root.id !== "exact-root" && !modals.some((m) => root.contains(m)) ? root : e;
		if (typeof target.getBoundingClientRect !== "function") continue;
		const below = Math.max(0, Math.ceil(target.getBoundingClientRect().bottom - bottom));
		if (below > 0) {
			if (!target.hasAttribute?.("data-exact-scroll-clip")) target.setAttribute?.("data-exact-scroll-clip", "");
			const px = `${below}px`;
			if (target.style?.getPropertyValue?.("--exact-scroll-clip-bottom") !== px) target.style?.setProperty?.("--exact-scroll-clip-bottom", px);
			next.add(target);
		}
	}
	for (const el of clippedEls) if (!next.has(el)) {
		el.removeAttribute?.("data-exact-scroll-clip");
		el.style?.removeProperty?.("--exact-scroll-clip-bottom");
	}
	clippedEls = next;
}
function onLockedResize() {
	if (scrollLocked) syncLockedClips();
}
function onLayerChange(event) {
	const target = event?.target;
	if (target?.localName === "dialog" || target?.hasAttribute?.("popover")) syncDocumentScrollLock();
}
function syncDocumentScrollLock(live, { restore = true } = {}) {
	const doc = globalThis.document, docEl = doc?.documentElement;
	if (!docEl || globalThis.__exactRender) return;
	const active = live ?? (docEl.hasAttribute("data-scrolldocument") && typeof doc.querySelectorAll === "function" ? [...doc.querySelectorAll(`[data-scrolldocument="true"]:not([data-exact-offpage]), [${PAGE}]`)] : []);
	if (active.length > 0 && !lockWatchInstalled && typeof doc.addEventListener === "function") {
		lockWatchInstalled = true;
		doc.addEventListener("toggle", onLayerChange, true);
		doc.addEventListener("close", onLayerChange, true);
	}
	const modals = active.length > 0 ? openModals() : [];
	const shouldLock = active.length > 0 && (modals.some((m) => !active.some((e) => m.contains(e))) || active.every((e) => inertAncestor(e) !== null));
	if (shouldLock === scrollLocked) {
		if (shouldLock) {
			lockedActive = active;
			syncLockedClips(active, modals);
		}
		return;
	}
	const scrolls = typeof globalThis.scrollTo === "function" && typeof globalThis.scrollY === "number";
	if (shouldLock) {
		lockedScroll = scrolls ? [globalThis.scrollX || 0, globalThis.scrollY || 0] : null;
		const gutter = !(typeof globalThis.getComputedStyle === "function" && globalThis.getComputedStyle(docEl).scrollbarGutter?.startsWith("stable")) && typeof globalThis.innerWidth === "number" && typeof docEl.clientWidth === "number" ? Math.max(0, globalThis.innerWidth - docEl.clientWidth) : 0;
		docEl.setAttribute("data-exact-scroll-locked", "");
		if (gutter > 0) docEl.style?.setProperty?.("--exact-scroll-gutter", `${gutter}px`);
		else docEl.style?.removeProperty?.("--exact-scroll-gutter");
		scrollLocked = true;
		lockedActive = active;
		syncLockedClips(active, modals);
		doc.addEventListener?.("touchstart", onLockedTouchStart, { passive: true });
		doc.addEventListener?.("touchmove", onLockedTouchMove, { passive: false });
		doc.addEventListener?.("touchend", clearLockedTouch, { passive: true });
		doc.addEventListener?.("touchcancel", clearLockedTouch, { passive: true });
		globalThis.addEventListener?.("resize", onLockedResize);
		globalThis.visualViewport?.addEventListener?.("resize", onLockedResize);
	} else {
		const saved = lockedScroll;
		scrollLocked = false;
		lockedScroll = null;
		lockedTouch = null;
		lockedScrollChain = null;
		lockedActive = [];
		clearLockedClips();
		docEl.removeAttribute("data-exact-scroll-locked");
		docEl.style?.removeProperty?.("--exact-scroll-gutter");
		doc.removeEventListener?.("touchstart", onLockedTouchStart, { passive: true });
		doc.removeEventListener?.("touchmove", onLockedTouchMove, { passive: false });
		doc.removeEventListener?.("touchend", clearLockedTouch, { passive: true });
		doc.removeEventListener?.("touchcancel", clearLockedTouch, { passive: true });
		globalThis.removeEventListener?.("resize", onLockedResize);
		globalThis.visualViewport?.removeEventListener?.("resize", onLockedResize);
		if (restore && saved && active.length > 0 && scrolls && (Math.abs((globalThis.scrollX || 0) - saved[0]) > .5 || Math.abs((globalThis.scrollY || 0) - saved[1]) > .5)) globalThis.scrollTo(saved[0], saved[1]);
	}
}
function scrollDrag(el, listen, began, ended) {
	const o = { passive: true };
	let down = 0, finger = null, dragging = false, from = null, dragPort = null, seen = [];
	const own = (e) => [...e.touches].filter((t) => el.contains(t.target));
	const follow = (e) => {
		if (!down) {
			const doc = globalThis.document?.scrollingElement ?? globalThis.document?.documentElement;
			from = new Map([[el, [el.scrollLeft, el.scrollTop]]]);
			if (doc && doc !== el) from.set(doc, [doc.scrollLeft, doc.scrollTop]);
			dragPort = null;
			finger = null;
		}
		const touches = own(e);
		down = touches.length;
		if (!touches.some((t) => t.identifier === finger)) {
			finger = touches[0]?.identifier ?? null;
			seen = [];
		}
	};
	const at = (e, t) => {
		seen.push([
			e.timeStamp,
			t.clientX,
			t.clientY
		]);
		while (e.timeStamp - seen[0][0] > 200) seen.shift();
	};
	listen("touchstart", follow, o);
	listen("touchmove", (e) => {
		const t = [...e.touches].find((t) => t.identifier === finger);
		if (t) at(e, t);
	}, o);
	const scrolled = (port) => {
		if (down && !dragging) {
			dragging = true;
			dragPort = port ?? scrollPort(el);
			began();
		}
	};
	listen("scroll", () => {
		if (!pageScroller(el)) scrolled(el);
	}, o);
	const lift = (e) => {
		if (own(e).length) return follow(e);
		down = 0;
		const port = dragPort ?? scrollPort(el);
		const origin = from?.get(port) ?? [port.scrollLeft, port.scrollTop];
		from = null;
		dragPort = null;
		if (!dragging) return;
		dragging = false;
		const b = seen.at(-1), a = b && (seen.findLast((s) => b[0] - s[0] >= 100) ?? seen[0]), dt = b && e.timeStamp - b[0] < 100 ? b[0] - a[0] : 0, axis = (i, moved) => moved && dt > 0 ? (a[i] - b[i]) / dt : 0;
		seen = [];
		ended(axis(1, port.scrollLeft !== origin[0]), axis(2, port.scrollTop !== origin[1]));
	};
	listen("touchend", lift, o);
	listen("touchcancel", lift, o);
	return () => scrolled(scrollPort(el));
}
const paddingCache = new Map();
let paddingProbe = null;
let paddingWatching = false;
function scrollPadding(value, basis) {
	if (value === "auto") return 0;
	if (value.endsWith("%")) return parseFloat(value) * basis / 100;
	if (!value.includes("(")) return parseFloat(value) || 0;
	const key = `${basis}|${value}`;
	if (paddingCache.has(key)) return paddingCache.get(key);
	if (!paddingWatching) {
		paddingWatching = true;
		const clear = () => paddingCache.clear();
		globalThis.addEventListener?.("resize", clear, { passive: true });
		globalThis.visualViewport?.addEventListener?.("resize", clear, { passive: true });
	}
	if (!paddingProbe || !paddingProbe.box.isConnected) {
		const box = document.createElement("div"), measure = document.createElement("div");
		box.style.cssText = "all:initial;position:fixed;visibility:hidden;contain:strict;height:0;pointer-events:none";
		measure.style.cssText = "all:initial;display:block";
		box.append(measure);
		document.documentElement.append(box);
		paddingProbe = {
			box,
			measure
		};
	}
	paddingProbe.box.style.width = `${basis}px`;
	paddingProbe.measure.style.width = value;
	const length = Math.max(0, parseFloat(getComputedStyle(paddingProbe.measure).width) || 0);
	if (paddingCache.size > 128) paddingCache.clear();
	paddingCache.set(key, length);
	return length;
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/inputs.js
let styleOf;
const inlineStyle = (el) => {
	if (styleOf === void 0) styleOf = (globalThis.HTMLElement?.prototype && Object.getOwnPropertyDescriptor(HTMLElement.prototype, "style")?.get) ?? null;
	return styleOf && el instanceof HTMLElement ? styleOf.call(el) : el.style;
};
const owned = new WeakMap();
const ever = new Set();
function own(el, name, value) {
	let held = owned.get(el);
	if (!held) owned.set(el, held = {
		names: new Map(),
		text: null
	});
	ever.add(name);
	held.names.set(name, value);
	held.text = null;
	inlineStyle(el).setProperty(name, value);
}
function drop(el, name) {
	const held = owned.get(el);
	if (!held?.names.delete(name)) return;
	if (held.names.size) held.text = null;
	else owned.delete(el);
	inlineStyle(el).removeProperty(name);
}
function carry(el, text) {
	let out = text;
	if (out.includes("--exact-") && [...ever].some((name) => out.includes(name))) {
		scratch ??= document.createElement("div").style;
		scratch.cssText = out;
		for (const name of ever) scratch.removeProperty(name);
		out = scratch.cssText;
	}
	const held = owned.get(el);
	if (!held) return out;
	held.text ??= [...held.names].map(([name, value]) => `;${name}:${value}`).join("");
	return out + held.text;
}
let scratch;
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/dismissal.js
const closingDialogs = new WeakMap();
const closingMark = "data-exact-dismissing";
const reducedMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const playableExit = (el) => {
	const exit = (typeof globalThis.getComputedStyle === "function" && typeof Element === "function" && el instanceof Element ? getComputedStyle(el) : inlineStyle(el)).getPropertyValue("--exact-exit-animation").trim();
	return exit && exit !== "none" && !reducedMotion() ? exit : "";
};
function clearDialogExit(dialog) {
	closingDialogs.delete(dialog);
	dialog.removeAttribute(closingMark);
}
function leaveDialog(dialog, returnValue) {
	if (closingDialogs.has(dialog)) return true;
	if (!dialog.open || !playableExit(dialog)) return false;
	for (const fn of globalThis.exact?.timelineReleasers ?? []) fn(dialog);
	dialog.setAttribute(closingMark, "start");
	dialog.getAnimations();
	dialog.setAttribute(closingMark, "play");
	const animations = dialog.getAnimations().filter((a) => a.animationName !== void 0 && a.effect?.target === dialog);
	if (!animations.length) {
		clearDialogExit(dialog);
		return false;
	}
	closingDialogs.set(dialog, animations);
	Promise.allSettled(animations.map((a) => a.finished)).then(() => {
		if (closingDialogs.get(dialog) !== animations) return;
		clearDialogExit(dialog);
		if (dialog.open && dialog.isConnected && !dialog.closest("[data-exiting]")) {
			dialog.close(returnValue);
			syncDocumentScrollLock();
		}
	});
	return true;
}
function splitList(text) {
	const out = [];
	let depth = 0, start = 0;
	for (let i = 0; i < text.length; i++) {
		const c = text[i];
		if (c === "(") depth++;
		else if (c === ")") depth--;
		else if (c === "," && !depth) {
			out.push(text.slice(start, i).trim());
			start = i + 1;
		}
	}
	out.push(text.slice(start).trim());
	return out;
}
const cssAnimations = (el) => Element.prototype.getAnimations.call(el).filter((a) => a.animationName !== void 0);
function appendExit(el, css) {
	const cs = getComputedStyle(el);
	const names = cs.animationName && cs.animationName !== "none" ? splitList(cs.animationName) : [];
	const [durations, easings, delays, counts, directions, fills, states] = [
		cs.animationDuration,
		cs.animationTimingFunction,
		cs.animationDelay,
		cs.animationIterationCount,
		cs.animationDirection,
		cs.animationFillMode,
		cs.animationPlayState
	].map((v) => names.length ? splitList(v) : []);
	const [timelines, rangeStarts, rangeEnds] = [
		cs.animationTimeline,
		cs.animationRangeStart,
		cs.animationRangeEnd
	].map((v) => v ? splitList(v) : []);
	const before = new Set(cssAnimations(el));
	const exits = splitList(css).length;
	const nth = (list, i) => list[i % list.length];
	const followed = (list, fallback) => [...names.map((_, i) => nth(list, i)), ...Array(exits).fill(fallback)].join(", ");
	const ranged = rangeStarts.some((v) => v !== "normal") || rangeEnds.some((v) => v !== "normal");
	const playing = names.map((name, i) => [
		durations,
		easings,
		delays,
		counts,
		directions,
		fills,
		states
	].map((list) => nth(list, i)).concat(name).join(" "));
	return {
		animation: playing.length ? `${playing.join(", ")}, ${css}` : css,
		timeline: timelines.some((v) => v !== "auto") ? followed(timelines, "auto") : null,
		rangeStart: ranged ? followed(rangeStarts, "normal") : null,
		rangeEnd: ranged ? followed(rangeEnds, "normal") : null,
		started() {
			const written = cssAnimations(el);
			const reused = [...before].filter((a) => a.playState === "finished" && !written.includes(a));
			for (const a of reused) try {
				a.currentTime = 0;
				a.play();
			} catch {}
			const all = reused.length ? cssAnimations(el) : written;
			const take = Math.min(exits, Math.max(0, all.length - before.size));
			const exit = take ? all.slice(all.length - take) : [];
			for (const a of exit) if (before.has(a)) try {
				a.currentTime = 0;
				a.play();
			} catch {}
			return exit;
		}
	};
}
const closingPopovers = new WeakMap();
const held$1 = {
	inset: "--exact-dismissal-inset",
	width: "--exact-dismissal-width",
	height: "--exact-dismissal-height",
	padding: "--exact-dismissal-padding",
	duration: "--exact-dismissal-duration"
};
const playing = {
	animation: "--exact-dismissal-animation",
	timeline: "--exact-dismissal-timeline",
	rangeStart: "--exact-dismissal-range-start",
	rangeEnd: "--exact-dismissal-range-end"
};
const mark$1 = (el, value) => value ? Element.prototype.setAttribute.call(el, closingMark, value) : Element.prototype.removeAttribute.call(el, closingMark);
const PADDING_SIDES = [
	"padding-top",
	"padding-right",
	"padding-bottom",
	"padding-left"
];
function usedPadding(popover, cs, w, h, zoom) {
	const area = cs.positionArea;
	if (!area || area === "none" || cs.display === "contents") return `${cs.paddingTop} ${cs.paddingRight} ${cs.paddingBottom} ${cs.paddingLeft}`;
	const map = Element.prototype.computedStyleMap?.call(popover);
	if (map && !PADDING_SIDES.some((p) => map.get(p)?.toString().includes("%"))) return `${cs.paddingTop} ${cs.paddingRight} ${cs.paddingBottom} ${cs.paddingLeft}`;
	const s = inlineStyle(popover);
	s.setProperty("--exact-dismissal-area", area);
	try {
		mark$1(popover, "measure-tl");
		const tl = Element.prototype.getBoundingClientRect.call(popover);
		mark$1(popover, "measure-br");
		const br = Element.prototype.getBoundingClientRect.call(popover);
		const px = (n) => `${Math.max(0, n)}px`;
		return `${px(tl.height / zoom - h)} ${px(br.width / zoom - w)} ${px(br.height / zoom - h)} ${px(tl.width / zoom - w)}`;
	} finally {
		s.removeProperty("--exact-dismissal-area");
	}
}
let holds;
let toldNoHold = false;
const canHold = () => holds ??= !!globalThis.CSS?.supports?.("overlay", "auto") && CSS.supports("transition-behavior", "allow-discrete");
function leavePopover(popover, say) {
	const leaving = Element.prototype.hasAttribute.call(popover, "data-exiting");
	if (popover.localName === "dialog" || closingPopovers.has(popover)) return;
	const css = leaving ? "" : playableExit(popover);
	if (leaving ? reducedMotion() : !css) return;
	if (!canHold()) {
		if (!toldNoHold) say("-exact-exit-animation: a dismissed popover closes at once in this browser, which has no CSS overlay to keep it shown (LLP 1063 D11)");
		toldNoHold = true;
		return;
	}
	let exit;
	if (!leaving) {
		for (const fn of globalThis.exact?.timelineReleasers ?? []) fn(popover);
		exit = appendExit(popover, css);
	}
	mark$1(popover, "measure");
	const box = Element.prototype.getBoundingClientRect.call(popover), cs = getComputedStyle(popover);
	const zoom = Reflect.get(Element.prototype, "currentCSSZoom", popover) ?? 1;
	const w = box.width / zoom, h = box.height / zoom;
	own(popover, held$1.inset, `${box.top / zoom}px auto auto ${box.left / zoom}px`);
	own(popover, held$1.width, `${w}px`);
	own(popover, held$1.height, `${h}px`);
	own(popover, held$1.padding, usedPadding(popover, cs, w, h, zoom));
	let started;
	if (leaving) {
		started = cssAnimations(popover).filter((a) => a.effect?.target === popover);
		mark$1(popover, "hold");
	} else {
		for (const [key, name] of Object.entries(playing)) if (exit[key]) own(popover, name, exit[key]);
		mark$1(popover, "play");
		started = exit.started();
	}
	let holdMs = 0;
	const animations = started.filter((a) => {
		const leftMs = a.effect.getComputedTiming().endTime - (a.currentTime ?? 0);
		if (Number.isFinite(leftMs)) holdMs = Math.max(holdMs, leftMs);
		return Number.isFinite(leftMs);
	});
	const closing = {
		animations,
		gone: null
	};
	closingPopovers.set(popover, closing);
	if (!(holdMs > 0)) return endPopoverExit(popover);
	own(popover, held$1.duration, `${holdMs}ms`);
	Promise.allSettled(animations.map((a) => a.finished)).then(() => {
		if (closingPopovers.get(popover) === closing) endPopoverExit(popover);
	});
}
function endPopoverExit(popover) {
	const { gone } = closingPopovers.get(popover);
	closingPopovers.delete(popover);
	mark$1(popover, "");
	for (const name of [...Object.values(held$1), ...Object.values(playing)]) drop(popover, name);
	for (const a of Element.prototype.getAnimations.call(popover)) if (a.transitionProperty === "display" || a.transitionProperty === "overlay") a.cancel();
	gone?.remove();
}
function reopenPopover(popover) {
	if (!closingPopovers.has(popover)) return;
	endPopoverExit(popover);
	mark$1(popover, "restart");
	getComputedStyle(popover).display;
	mark$1(popover, "");
}
const dismissing = (popover) => closingPopovers.has(popover);
function dismissalLeaves(el) {
	const closing = closingPopovers.get(el);
	if (!closing) return false;
	if (closing.gone) return true;
	const parent = el.parentElement, item = parent?.hasAttribute("data-exact-list-item") ? parent : null;
	markLeaving(el);
	item?.setAttribute("data-exiting", "");
	item?.setAttribute("aria-hidden", "true");
	closing.gone = item ?? el;
	return true;
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/popover.js
const contextPoints = new WeakMap();
function placeAtPoint(p, [x, y]) {
	own(p, "--exact-context-x", `${x}px`);
	own(p, "--exact-context-y", `${y}px`);
	p.setAttribute("data-exact-context-point", "");
	p.toggleAttribute("data-exact-popover-lower", y > innerHeight / 2);
	p.exactAt ??= (p.addEventListener("toggle", (t) => {
		if (t.newState === "closed") {
			for (const axis of "xy") drop(p, `--exact-context-${axis}`);
			p.removeAttribute("data-exact-context-point");
			p.removeAttribute("data-exact-popover-lower");
		}
	}), true);
}
function contextAt(e, find) {
	const open = () => {
		const [p, source] = find() ?? [];
		if (!p) return;
		if (e.clientX || e.clientY) contextPoints.set(p, [e.clientX, e.clientY]);
		try {
			p.showPopover({ source });
		} catch {}
		const point = contextPoints.get(p);
		contextPoints.delete(p);
		if (point && openPopover(p)) placeAtPoint(p, point);
	}, ends = [
		"pointerup",
		"pointercancel",
		"mouseup"
	], end = () => {
		for (const type of ends) removeEventListener(type, end, true);
		setTimeout(open);
	};
	if (!e.buttons) {
		setTimeout(open);
		return;
	}
	for (const type of ends) addEventListener(type, end, true);
}
const dialogExitListeners = new WeakSet();
const dialogOpenings = new WeakMap();
const cancelOpenings = new WeakMap();
const cancelRoots = new WeakSet();
let openingWatch = null;
const isTreeRoot = (node) => node != null && (node === globalThis.document || node.nodeType === 9 || node.nodeType === 11 && "host" in node);
function recordRootCancel(event) {
	if (dialogExitListeners.has(event.target)) cancelOpenings.set(event, openings(event.target));
}
function watchCancelRoot(root) {
	if (!isTreeRoot(root) || typeof root.addEventListener !== "function" || cancelRoots.has(root)) return;
	cancelRoots.add(root);
	root.addEventListener("cancel", recordRootCancel, true);
}
function countOpenings(records) {
	for (const r of records) if (r.oldValue === null) {
		dialogOpenings.set(r.target, (dialogOpenings.get(r.target) ?? 0) + 1);
		watchCancelRoot(r.target.getRootNode());
	}
}
function openings(dialog) {
	countOpenings(openingWatch.takeRecords());
	return dialogOpenings.get(dialog) ?? 0;
}
function watchDialogRoot(event) {
	watchCancelRoot(event.currentTarget.getRootNode());
}
function dispatchRoot(event) {
	for (const n of event.composedPath()) if (isTreeRoot(n)) return n;
	return null;
}
function recordDialogCancel(event) {
	const dialog = event.currentTarget;
	if (event.target !== dialog || cancelOpenings.has(event)) return;
	cancelOpenings.set(event, openings(dialog));
	watchCancelRoot(dispatchRoot(event));
}
function requestDialogExit(event) {
	const dialog = event.currentTarget;
	if (event.target !== dialog || cancelOpenings.get(event) !== openings(dialog)) return;
	if (event.cancelable && !event.defaultPrevented && leaveDialog(dialog)) event.preventDefault();
}
function moveDialogExitLast(dialog) {
	if (!dialogExitListeners.has(dialog)) return;
	dialog.removeEventListener("cancel", requestDialogExit);
	dialog.addEventListener("cancel", requestDialogExit);
}
function dialogCommand(event) {
	if (event.defaultPrevented || !event.cancelable) return;
	if (event.command === "close" && leaveDialog(event.currentTarget, event.source?.getAttribute("value") ?? void 0)) event.preventDefault();
	if (event.command === "show-modal" && closingDialogs.has(event.currentTarget)) clearDialogExit(event.currentTarget);
}
const authoredDialogObservers = new WeakMap();
function markAuthoredAlertDialog(dialog) {
	const authored = dialog.getAttribute("role") === "alertdialog" && [...dialog.children].some((child) => child.localName !== "button" && child.localName !== "input" && !child.hasAttribute("data-exact-text") && !child.hasAttribute("data-alertpart"));
	dialog.toggleAttribute("data-exact-authored-dialog", authored);
}
function unwatchAuthoredAlertDialog(dialog) {
	authoredDialogObservers.get(dialog)?.disconnect();
	authoredDialogObservers.delete(dialog);
	dialog.removeAttribute("data-exact-authored-dialog");
}
function watchAuthoredAlertDialog(dialog) {
	markAuthoredAlertDialog(dialog);
	if (authoredDialogObservers.has(dialog)) return;
	const observer = new MutationObserver(() => {
		if (dialog.open) markAuthoredAlertDialog(dialog);
		else unwatchAuthoredAlertDialog(dialog);
	});
	observer.observe(dialog, {
		attributes: true,
		attributeFilter: ["role"],
		childList: true
	});
	authoredDialogObservers.set(dialog, observer);
	dialog.addEventListener("close", () => unwatchAuthoredAlertDialog(dialog), { once: true });
}
function noteShared(method, id, say) {
	const carriers = [...document.querySelectorAll(`[id="${CSS.escape(id)}"]`)].filter(live).length;
	if (carriers > 1) say(`${method} "${id}": ${carriers} elements have that id; it names the first in tree order`);
}
let popoverOf$1;
const popoverMode = (el) => {
	if (popoverOf$1 === void 0) popoverOf$1 = Object.getOwnPropertyDescriptor(globalThis.HTMLElement?.prototype ?? {}, "popover")?.get ?? null;
	return popoverOf$1 && el instanceof HTMLElement ? popoverOf$1.call(el) : el?.popover;
};
function modalCommand(element, id, method, say) {
	noteShared(method, id, say);
	if (element instanceof HTMLDialogElement) {
		if (method === "close") {
			if (!leaveDialog(element)) {
				element.close();
				syncDocumentScrollLock();
			}
		} else if (closingDialogs.has(element)) clearDialogExit(element);
		else if (!element.open) {
			watchAuthoredAlertDialog(element);
			element.showModal();
			syncDocumentScrollLock();
		} else say(`showModal "${id}" ignored: dialog is already open`);
	} else if (popoverMode(element) != null && Element.prototype.getAttribute.call(element, "role") === "alertdialog") {
		if (method === "close") {
			element.hidePopover();
			syncDocumentScrollLock();
		} else if (!openPopover(element)) {
			element.showPopover();
			syncDocumentScrollLock();
		}
	} else if (method === "showModal") say(`showModal "${id}" refused: no dialog or alertdialog popover has that id`);
}
function popoverCommand(method, id, source, say) {
	noteShared(method, id, say);
	if (source != null) noteShared(`${method} source`, source, say);
	const pop = liveById(id), anchor = source == null ? null : liveById(source);
	if (!pop?.hasAttribute("popover")) return say(`${method} "${id}" refused: no popover has that id`);
	if (source != null && !anchor) return say(`${method} "${id}" refused: no source has id "${source}"`);
	if (method !== "hidePopover" && pop.hasAttribute("data-exact-anchor-inset")) warnAnchorInsets();
	try {
		pop[method](method === "hidePopover" || !anchor ? void 0 : { source: anchor });
	} catch (e) {
		say(`${method} "${id}" refused: ${e.name}`);
	}
}
let supportsAnchorInsets;
function implicitAnchorWorks() {
	if (!globalThis.CSS?.supports?.("top", "anchor(bottom)") || !CSS.supports("position-anchor", "auto") || !CSS.supports("position-try-fallbacks", "flip-block") || !globalThis.HTMLElement?.prototype.showPopover || !document.body) return false;
	const host = document.createElement("div");
	const shadow = host.attachShadow({ mode: "closed" });
	const source = document.createElement("div");
	const probe = document.createElement("div");
	source.style.cssText = "position:fixed;top:17px;height:1px;visibility:hidden";
	probe.style.cssText = "position:fixed;position-anchor:auto;inset:auto;top:anchor(bottom, 29px);margin:0;visibility:hidden";
	probe.popover = "manual";
	shadow.append(source, probe);
	document.body.append(host);
	try {
		probe.showPopover({ source });
		return Math.abs(probe.getBoundingClientRect().top - source.getBoundingClientRect().bottom) < .5;
	} catch (error) {
		if (!(error instanceof DOMException)) throw error;
		return false;
	} finally {
		host.remove();
	}
}
function warnAnchorInsets() {
	if (supportsAnchorInsets !== void 0) return;
	supportsAnchorInsets = implicitAnchorWorks();
	if (!supportsAnchorInsets) console.warn("popover-anchor-inset: this browser does not support implicit popover anchors with anchor() insets and flip-block");
}
function insetAt(p, open) {
	if (Element.prototype.hasAttribute.call(p, "data-exact-anchor-inset")) {
		warnAnchorInsets();
		return;
	}
	const style = inlineStyle(p);
	if (!open && style.getPropertyValue("--exact-context-x")) return;
	const set = (axis, v) => {
		if (style.getPropertyValue(`--exact-inset-${axis}`) !== v) v ? style.setProperty(`--exact-inset-${axis}`, v) : style.removeProperty(`--exact-inset-${axis}`);
		if (axis === "x") Element.prototype.toggleAttribute.call(p, "data-exact-inset-point", !!v);
	}, has = (v) => !!v && v !== "auto", area = style.getPropertyValue("position-area"), hasArea = !!area && area !== "none";
	const computed = getComputedStyle(p), rtl = computed.direction === "rtl";
	const logical = (side) => side === "left" ? rtl ? ["insetInlineEnd", "inset-inline-end"] : ["insetInlineStart", "inset-inline-start"] : side === "right" ? rtl ? ["insetInlineStart", "inset-inline-start"] : ["insetInlineEnd", "inset-inline-end"] : null;
	const own = (side) => style[side] || (logical(side) ? style[logical(side)[0]] : "");
	if (open) {
		if (!p.exactInsetOn && !p.exactInsetAuthor) return;
		const left = own("left"), top = style.top, right = own("right"), bottom = style.bottom;
		const edge = !hasArea && (has(right) || has(bottom) || p.exactInsetAuthor && !p.exactInsetInline);
		const on = !edge && !hasArea && (has(left) || has(top));
		set("x", on ? left || "auto" : "");
		set("y", on ? top || "auto" : "");
		Element.prototype.toggleAttribute.call(p, "data-exact-inset-author", edge);
		return;
	}
	const said = Element.prototype.getAttribute.call(p, "data-exact-inset")?.split(" ") ?? [];
	const written = (side) => own(side) || (said.includes(side) || logical(side) && said.includes(logical(side)[1]) ? computed[side] : "auto");
	const { left, top, right, bottom } = computed.position !== "static" && Element.prototype.checkVisibility.call(p) ? {
		left: written("left"),
		top: written("top"),
		right: written("right"),
		bottom: written("bottom")
	} : computed;
	const uaZero = left === "0px" && top === "0px" && right === "0px" && bottom === "0px" && !has(own("left")) && !has(style.top) && !has(own("right")) && !has(style.bottom);
	p.exactInsetAuthor = !uaZero && (right !== "auto" || bottom !== "auto") && !hasArea;
	p.exactInsetInline = has(own("right")) || has(style.bottom);
	p.exactInsetOn = !uaZero && !p.exactInsetAuthor && !(left === "auto" && top === "auto") && !hasArea;
	set("x", p.exactInsetOn ? left : "");
	set("y", p.exactInsetOn ? top : "");
	Element.prototype.toggleAttribute.call(p, "data-exact-inset-author", p.exactInsetAuthor);
	p.exactInset ??= (EventTarget.prototype.addEventListener.call(p, "toggle", (t) => {
		if (t.newState === "closed") {
			p.exactInsetOn = false;
			p.exactInsetAuthor = false;
			p.exactInsetInline = false;
			set("x", "");
			set("y", "");
			Element.prototype.removeAttribute.call(p, "data-exact-inset-author");
		}
	}), new MutationObserver(() => {
		if (openPopover(p)) insetAt(p, true);
	}).observe(p, {
		attributes: true,
		attributeFilter: ["style"]
	}), true);
}
const popoverSources = new WeakMap();
const popoverSource = (pop) => popoverSources.get(pop) ?? null;
function placeOpening(pop, source) {
	reopenPopover(pop);
	const point = contextPoints.get(pop);
	if (point) {
		contextPoints.delete(pop);
		placeAtPoint(pop, point);
	}
	popoverSources.set(pop, source);
	Element.prototype.toggleAttribute.call(pop, "data-exact-chooser", !!(source && Element.prototype.checkVisibility.call(source)) && Element.prototype.getAttribute.call(pop, "role") === "alertdialog" && !Element.prototype.querySelector.call(pop, ":scope > [data-exact-text], input"));
	if (!inlineStyle(pop).getPropertyValue("--exact-context-x")) {
		const anchorY = source ? Element.prototype.getBoundingClientRect.call(source).bottom : 0;
		Element.prototype.toggleAttribute.call(pop, "data-exact-popover-lower", anchorY > innerHeight / 2);
	}
	insetAt(pop);
}
const leavingOpenings = new WeakMap();
function placeWhenCertain(e) {
	const pop = e.currentTarget, opening = leavingOpenings.get(pop);
	if (opening?.event !== e) return;
	leavingOpenings.delete(pop);
	if (!e.defaultPrevented) placeOpening(pop, opening.source);
}
let placing = false;
function placePopovers(say = () => {}) {
	if (placing) return;
	placing = true;
	globalThis.document?.addEventListener?.("beforetoggle", (e) => {
		if (e.target.localName === "dialog") {
			if (e.newState === "open") {
				watchAuthoredAlertDialog(e.target);
				if (!dialogExitListeners.has(e.target)) {
					e.target.addEventListener("beforetoggle", watchDialogRoot, true);
					e.target.addEventListener("cancel", recordDialogCancel, true);
					e.target.addEventListener("cancel", requestDialogExit);
					dialogExitListeners.add(e.target);
					(openingWatch ??= new MutationObserver(countOpenings)).observe(e.target, {
						attributeFilter: ["open"],
						attributeOldValue: true
					});
					e.target.addEventListener("command", dialogCommand);
				}
			} else {
				unwatchAuthoredAlertDialog(e.target);
				if (closingDialogs.has(e.target)) clearDialogExit(e.target);
			}
		}
		if (Element.prototype.hasAttribute.call(e.target, "popover") && e.newState === "open") {
			const pop = e.target, source = e.source ?? null;
			if (!dismissing(pop)) placeOpening(pop, source);
			else {
				leavingOpenings.set(pop, {
					event: e,
					source
				});
				EventTarget.prototype.removeEventListener.call(pop, "beforetoggle", placeWhenCertain);
				EventTarget.prototype.addEventListener.call(pop, "beforetoggle", placeWhenCertain);
			}
		} else if (Element.prototype.hasAttribute.call(e.target, "popover") && e.newState === "closed") {
			leavingOpenings.delete(e.target);
			if (dismissing(e.target) && openPopover(e.target)) reopenPopover(e.target);
			leavePopover(e.target, say);
			Element.prototype.removeAttribute.call(e.target, "data-exact-popover-lower");
		}
	}, true);
	globalThis.addEventListener?.("toggle", (e) => {
		const pop = e.target;
		if (!(pop instanceof Element) || !Element.prototype.hasAttribute.call(pop, "popover")) return;
		const opening = leavingOpenings.get(pop);
		leavingOpenings.delete(pop);
		if (!openPopover(pop)) return;
		if (dismissing(pop)) placeOpening(pop, opening?.source ?? e.source ?? null);
	}, true);
	watchCancelRoot(globalThis.document);
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/urls.js
const HEX = "0123456789ABCDEF";
let utf8;
const encodeUtf8 = (s) => (utf8 ??= new TextEncoder()).encode(s);
const enc = (s, esc) => {
	let o = "";
	for (const b of encodeUtf8(s)) o += esc(b) ? "%" + HEX[b >> 4] + HEX[b & 15] : String.fromCharCode(b);
	return o;
};
const dec = (s, plus) => {
	const out = [];
	for (let i = 0; i < s.length; i++) {
		const c = s.charCodeAt(i);
		if (c === 37 && /^[0-9a-f]{2}$/i.test(s.substr(i + 1, 2))) {
			out.push(parseInt(s.substr(i + 1, 2), 16));
			i += 2;
		} else if (plus && c === 43) out.push(32);
		else out.push(...encodeUtf8(s[i]));
	}
	return new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array(out));
};
function cleanURL(s) {
	let start = 0;
	let end = s.length;
	while (start < end && s.charCodeAt(start) <= 32) start++;
	while (end > start && s.charCodeAt(end - 1) <= 32) end--;
	return s.slice(start, end).replace(/[\t\n\r]/g, "");
}
function canonical(location) {
	let [path, ...q] = cleanURL(location[0] === "/" ? location : "/" + location).split("#")[0].split("?");
	const query = q.join("?");
	path = path.replace(/\\/g, "/").replace(/^\//, "");
	const segs = [], parts = path.split("/");
	parts.forEach((seg, i) => {
		const d = seg.toLowerCase(), last = i === parts.length - 1;
		if (d === "." || d === "%2e") {
			if (last) segs.push("");
		} else if ([
			"..",
			".%2e",
			"%2e.",
			"%2e%2e"
		].includes(d)) {
			segs.pop();
			if (last) segs.push("");
		} else segs.push(enc(seg, (b) => b < 33 || b > 126 || "\"#<>?^`{}|".includes(String.fromCharCode(b))));
	});
	return "/" + segs.join("/") + (query ? "?" + enc(query, (b) => b < 33 || b > 126 || "\"#<>'".includes(String.fromCharCode(b))) : "");
}
const fragmentOf = (location) => {
	const s = cleanURL(location), at = s.indexOf("#");
	return at < 0 ? "" : enc(s.slice(at + 1), (b) => b < 33 || b > 126 || "\"<>`".includes(String.fromCharCode(b)));
};
function locationOf(href) {
	const input = cleanURL(href), scheme = /^([A-Za-z][A-Za-z0-9+.-]*):([\s\S]*)$/.exec(input), fragment = fragmentOf(input), hash = fragment ? "#" + fragment : "";
	if (!scheme) return canonical(input) + hash;
	if (!/^https?$/i.test(scheme[1])) {
		const path = scheme[2].replace(/^\/\//, "").replace(/^\\/, "/");
		return canonical(path[0] === "/" ? path : "/" + path) + hash;
	}
	const after = scheme[2].replace(/^[/\\]+/, ""), end = after.search(/[/\\?#]/);
	const rest = end < 0 ? "" : after.slice(end);
	return canonical(rest[0] === "\\" ? "/" + rest.slice(1) : rest) + hash;
}
const withBase = (location, base = "/") => base === "/" ? location : base.slice(0, -1) + location;
function mountedHref(value, base = "/") {
	if (value == null) return value;
	const href = cleanURL(value);
	if (href === "" || /^[?#]|^[a-z][a-z0-9+.-]*:|^\/\//i.test(href)) return base === "/" ? value : href;
	if (base === "/" && /^[/\\]/.test(href)) return value;
	const path = withBase(canonical(href), base), fragment = fragmentOf(href);
	return (path.startsWith("//") ? "/." + path : path) + (fragment ? "#" + fragment : "");
}
const HREF_BASE = "/";
const linkHref = (value) => mountedHref(value, HREF_BASE);
const pageReference = (href) => href[0] === "#" || href[0] === "?";
const HREF = "data-exact-href";
const htmlAnchor = (el) => el.localName === "a" && (el.namespaceURI == null || el.namespaceURI === "http://www.w3.org/1999/xhtml");
const pageAuthoredHref = (el) => el.getAttribute(HREF);
const authoredHref = (el) => pageAuthoredHref(el) ?? el.getAttribute("href");
function webPathQuery({ pathname, search, href }) {
	return pathname + (search || (href.split("#", 1)[0].endsWith("?") ? "?" : ""));
}
function pageHref(href, path, origin) {
	const resolved = new URL(href, origin + path).href.slice(origin.length);
	return resolved.startsWith("//") ? "/." + resolved : resolved;
}
function linkDestination(link, shown) {
	const href = cleanURL(pageAuthoredHref(link) ?? "");
	try {
		return new URL(shown?.startsWith("/") && location.origin !== "null" && pageReference(href) ? pageHref(href, shown.split("#")[0], location.origin) : link.href, location.href);
	} catch {
		return null;
	}
}
function setHref(el, href) {
	if (el.getAttribute("href") === href) return;
	if (href == null) el.removeAttribute("href");
	else el.setAttribute("href", href);
}
function refreshLinkHref(link) {
	if (!htmlAnchor(link)) return;
	const authored = pageAuthoredHref(link);
	if (authored !== null) writeLinkHref(link, authored);
}
function refreshLinkHrefs(root) {
	for (const link of root.querySelectorAll(`a[${HREF}]`)) refreshLinkHref(link);
}
let address$1;
function refreshPreparedLinkHrefs(root) {
	if (address$1 !== void 0) refreshLinkHrefs(root);
}
function refreshPageHrefs() {
	const path = webPathQuery(location);
	if (address$1 === path) return;
	address$1 = path;
	refreshLinkHrefs(document);
}
function watchPageHrefs() {
	if (address$1 !== void 0 || globalThis.__exactRender || !globalThis.history) return;
	address$1 = webPathQuery(location);
	addEventListener("popstate", refreshPageHrefs, true);
	if (globalThis.navigation?.currentEntry) globalThis.navigation.addEventListener("currententrychange", refreshPageHrefs);
	else for (const method of ["pushState", "replaceState"]) {
		const owner = Object.hasOwn(history, method) ? history : Object.getPrototypeOf(history);
		const descriptor = Object.getOwnPropertyDescriptor(owner, method);
		if (!descriptor?.writable || typeof descriptor.value !== "function") continue;
		const original = descriptor.value;
		const wrapped = function(...args) {
			const result = original.apply(this, args);
			if (this === history) refreshPageHrefs();
			return result;
		};
		Object.defineProperty(owner, method, {
			...descriptor,
			value: wrapped
		});
	}
}
function writeLinkHref(el, authored, written = authored) {
	const href = authored == null ? "" : cleanURL(authored);
	if (pageReference(href)) {
		if (pageAuthoredHref(el) !== authored) el.setAttribute(HREF, authored);
		const { pathname, origin } = location;
		written = pathname.startsWith("/") && origin !== "null" ? pageHref(href, webPathQuery(location), origin) : authored;
		watchPageHrefs();
	} else {
		if (el.hasAttribute(HREF)) el.removeAttribute(HREF);
		if (written != null && /^https?:(?![/\\]{2})/i.test(href) && globalThis.document?.baseURI && !navigableURL(written)) written = null;
	}
	setHref(el, written);
}
function leavesApp(href, protocol = globalThis.location?.protocol) {
	const [, scheme, rest] = /^(https?:)?([\s\S]*)$/i.exec(cleanURL(href ?? ""));
	return /^[/\\]{2}/.test(rest) || !!(scheme && (!protocol || scheme.toLowerCase() !== protocol.toLowerCase()) && /^[/\\]*[^/\\?#]/.test(rest));
}
const declaredScheme = (protocol) => !/^(javascript|vbscript|data|file|filesystem|blob|about|view-source|jar|intent|content):$/.test(protocol) && (globalThis.exact?.openSchemes ?? []).includes(protocol.slice(0, -1));
function navigableURL(href, base = document.baseURI) {
	try {
		const url = new URL(href, base);
		return [
			"http:",
			"https:",
			"mailto:",
			"tel:"
		].includes(url.protocol) ? url.href : null;
	} catch {
		return null;
	}
}
function openBlank(href, answered, say) {
	if (answered && navigator.userActivation && !navigator.userActivation.isActive) {
		say(`openURL refused: ${new URL(href).protocol} outside a press; a browser's pop-up blocker opens no window there, and a noopener open cannot say whether it did`);
		return false;
	}
	window.open(href, "_blank", "noopener,noreferrer");
	return true;
}
const navigates = (el, name) => name === "href" || name === "src" && el.localName === "iframe";
const opaqueSandbox = (sandbox) => sandbox != null && !sandbox.toLowerCase().split(/[\t\n\f\r ]+/).includes("allow-same-origin");
function dataURL(src, base = document.baseURI) {
	try {
		return src != null && new URL(src, base).protocol === "data:";
	} catch {
		return false;
	}
}
const frameURL = (src, sandbox, base = document.baseURI) => navigableURL(src, base) !== null || opaqueSandbox(sandbox) && dataURL(src, base);
const pageGivenFiles = (src, base = document.baseURI) => {
	try {
		const url = new URL(src, base);
		return url.origin === new URL(base).origin && /[?&][^&=]*=app(:|%3a)/i.test(url.search);
	} catch {
		return false;
	}
};
function refuseURL(el, name, value) {
	console.warn(`exact: refused ${name} ${JSON.stringify(String(value).slice(0, 80))}: only http, https, mailto and tel navigate${name === "src" ? ", and data: in a sandbox without allow-same-origin" : ""}`);
	if (name === "src") el.setAttribute("src", "about:blank");
	else el.removeAttribute(name);
}
const iframeOrigins = new WeakMap();
function commitGuestOrigin(el) {
	const src = el.getAttribute("src"), sandbox = el.getAttribute("sandbox"), previous = iframeOrigins.get(el);
	if (previous?.src === src && previous?.sandbox === sandbox) return;
	if (previous) el.removeEventListener("load", previous.loaded);
	const opaque = opaqueSandbox(sandbox);
	let origin = null;
	if (!opaque) {
		try {
			origin = !src || src === "about:blank" ? location.origin : new URL(src, document.baseURI).origin;
		} catch {}
		if (origin === "null") origin = null;
	}
	const state = {
		src,
		sandbox,
		origin,
		opaque,
		committed: false,
		revoked: false
	};
	state.loaded = () => {
		if (iframeOrigins.get(el) !== state) return;
		if (state.committed && !state.revoked) {
			state.revoked = true;
			if (!el.hasAttribute("partition")) el.dispatchEvent(new Event("close"));
		}
		state.committed = true;
	};
	iframeOrigins.set(el, state);
	el.exactFrameChannel = state;
	el.addEventListener("load", state.loaded);
}
function guestMessageAuthorized(el, eventOrigin) {
	const state = iframeOrigins.get(el);
	return Boolean(state && !state.revoked && (state.opaque ? eventOrigin === "null" : eventOrigin === state.origin));
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/history-replace.js
function placeOf$1({ top, visits, roots, tab }) {
	const at = visits?.findIndex(([id]) => id === top) ?? -1;
	const root = at < 0 || !roots ? -1 : visits.findLastIndex(([id], i) => i <= at && roots.includes(id));
	return root < 0 ? {} : {
		tab,
		beneath: root < at ? visits.slice(root, at).map(([id]) => id).join() : void 0
	};
}
const misplaced = (entry, op) => entry.tab !== placeOf$1(op).tab || entry.beneath !== placeOf$1(op).beneath;
function replaces(op, { written, cursor, memory, traversing }, canonicalOf) {
	const place = placeOf$1(op), shown = written[cursor], beneath = written[cursor - 1];
	if (place.beneath === void 0 || place.beneath.includes(",") || op.chain?.length !== 2) return false;
	if (op.held?.has(String(op.top)) !== false || !shown || !beneath) return false;
	if (Object.values(written).some((e) => e.id === op.top)) return false;
	if (shown.tab !== place.tab || beneath.tab !== place.tab || shown.beneath !== place.beneath) return false;
	const visits = op.visits, at = visits.findIndex(([id]) => id === op.top), [parent, address] = visits[at - 1];
	if (visits.some(([id]) => id === shown.id) || parent !== beneath.id) return false;
	if (canonicalOf(beneath.url.split("#")[0]) !== address || op.chain[0][0] !== address || op.chain[0][1] !== place.tab) return false;
	if (visits.slice(at - place.beneath.split(",").length, at).some(([, url]) => url === visits[at][1])) return false;
	const index = memory ? null : globalThis.navigation?.currentEntry?.index ?? null;
	const listed = index === null ? null : globalThis.navigation.entries();
	if (Object.keys(written).some((k) => Number(k) > cursor) || listed && index < listed.length - 1) return false;
	if (globalThis.top !== globalThis || window.length || document.querySelector("iframe")) return false;
	if (globalThis.navigation?.transition || traversing) return false;
	if (memory) return shown.nid !== void 0 && beneath.nid !== void 0;
	return listed !== null && listed[index]?.id === (shown.nid ?? NaN) && listed[index - 1]?.id === (beneath.nid ?? NaN);
}
const pathOf = (url) => url.split(/[?#]/)[0];
const anotherPage = (url, next) => pathOf(url) !== pathOf(next);
const firstDisplay = (record, url) => !!record && (!!record.unshown || anotherPage(record.url, url));
function restamped(places, at, url, next) {
	if (!anotherPage(url, next)) return false;
	places?.renewed(at, at);
	return true;
}
function landed(places, record, j, url, now, id) {
	if (firstDisplay(record, url)) places?.replaced(j, now, id);
	else places?.arrived(j);
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/history.js
let memory = false;
let written = [];
let gone = new Set();
let cursor = 0;
let first = null;
let echo = null;
let draining = false;
let popping = false;
let deliveries = 0;
let syncingTarget = false;
const isSyncingTarget = () => syncingTarget;
function decodeFragment(fragment) {
	const bytes = [], utf8 = new TextEncoder();
	for (let i = 0; i < fragment.length; i++) if (fragment[i] === "%" && /^[0-9a-f]{2}$/i.test(fragment.slice(i + 1, i + 3))) {
		bytes.push(parseInt(fragment.slice(i + 1, i + 3), 16));
		i += 2;
	} else bytes.push(...utf8.encode(fragment[i]));
	try {
		return new TextDecoder("utf-8", {
			fatal: true,
			ignoreBOM: true
		}).decode(new Uint8Array(bytes));
	} catch {
		return null;
	}
}
function indicatedElement(fragment) {
	if (!fragment || typeof document?.getElementById !== "function") return null;
	const direct = document.getElementById(fragment);
	if (direct) return direct;
	const decoded = decodeFragment(fragment);
	return decoded && decoded !== fragment ? document.getElementById(decoded) : null;
}
function syncTarget(entry = written[cursor], url = entry ? historyURL(entry.url) : typeof location === "object" ? location.href : "") {
	if (memory || !url || typeof location !== "object" || typeof document !== "object" || typeof location.replace !== "function" || typeof document.querySelector !== "function") return;
	const hashAt = url.indexOf("#"), hasFragment = hashAt >= 0 && hashAt < url.length - 1;
	const rawFragment = hasFragment ? url.slice(hashAt + 1) : "";
	const currentTarget = document.querySelector(":target");
	if (!hasFragment && !currentTarget) return;
	const targetEl = hasFragment ? indicatedElement(rawFragment) : null;
	if (hasFragment && targetEl && currentTarget === targetEl) return;
	if (hasFragment && !targetEl && !currentTarget) return;
	const base = hashAt < 0 ? url : url.slice(0, hashAt);
	const here = location.href;
	if (base !== (here.includes("#") ? here.slice(0, here.indexOf("#")) : here)) return;
	const saved = [], docEl = document.scrollingElement;
	if (docEl) saved.push([
		docEl,
		docEl.scrollTop,
		docEl.scrollLeft
	]);
	if (root?.querySelectorAll) {
		for (const el of [root, ...root.querySelectorAll("*")]) if (el !== docEl && (el.scrollTop || el.scrollLeft || el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth)) saved.push([
			el,
			el.scrollTop,
			el.scrollLeft
		]);
	}
	const active = document.activeElement;
	const keepFocus = active?.matches?.("input, textarea, select, [contenteditable]") ? active : null;
	syncingTarget = true;
	try {
		location.replace(hasFragment ? url : `${base}#`);
		if (entry && (!hasFragment || history.state?.exact !== entry.exact || history.state?.id !== entry.id)) try {
			history.replaceState(entry, "", url);
		} catch {}
	} catch {} finally {
		syncingTarget = false;
		for (const [el, top, left] of saved) if (Math.abs(el.scrollTop - top) > .5 || Math.abs(el.scrollLeft - left) > .5) el.scrollTo({
			top,
			left,
			behavior: "instant"
		});
		if (keepFocus?.isConnected && document.activeElement !== keepFocus) keepFocus.focus({ preventScroll: true });
	}
}
let pop = null;
const queue = [];
const waiters = new Set();
let rebound = new Map();
const now = (id) => {
	while (rebound.has(id)) id = rebound.get(id);
	return id;
};
const fullCanonical = (url) => {
	const i = url.indexOf("#");
	return i < 0 || i === url.length - 1 ? canonicalOf(i < 0 ? url : url.slice(0, i)) : canonicalOf(url.slice(0, i)) + url.slice(i);
};
const matchesReconstructed = (entry, key, state, url) => !!entry?.reconstructed && !!key && entry.key === key && typeof entry.tab === "string" && state?.tab === entry.tab && entry.url === fullCanonical(url);
const stamp = (index, op) => {
	const place = placeOf$1(op), under = place.beneath?.split(",").map((id) => op.visits.find(([v]) => String(v) === id)?.[1] ?? null);
	return {
		exact: index,
		id: op.top,
		url: op.url,
		...place,
		...under && { under }
	};
};
function delivery(stamp, url = stamp?.url ?? "") {
	const record = {
		delivery: ++deliveries,
		from: last?.top,
		visit: stamp ? now(stamp.id) : null,
		tab: stamp?.tab ?? "",
		url,
		beneath: stamp?.beneath?.split(",").map((id, i) => [now(Number(id)), stamp.under?.[i] ?? null]) ?? []
	};
	record.ran = () => {
		record.done = true;
		if (pop?.record === record && pop.held) {
			pop.held = false;
			judge();
			drain();
			settled();
		}
	};
	return record;
}
const ran = (id) => {
	if (pop?.record.delivery === id) pop.record.ran();
};
const entryShown = () => {
	const e = pop?.entry ?? written[cursor];
	if (!e) return e;
	const id = pop ? resolved(e.id, pop, pop.op) : now(e.id);
	return id === e.id ? e : {
		...e,
		id
	};
};
const entryBeneath = (id, below) => cursor > first && now(written[cursor]?.id) === id && now(written[cursor - 1]?.id) === below ? written[cursor - 1] : null;
function resolved(id, p, op) {
	let v = now(id);
	const receipt = op?.traversed?.delivery === p.record.delivery ? op.traversed : null;
	for (const [stamped, fresh] of receipt?.rebound ?? []) if (stamped === v) v = fresh;
	return v;
}
function accepts(p, op) {
	const visit = p.owned ? resolved(p.entry.id, p, op) : null;
	if (op) return op.url === p.target && (visit === null || op.top === visit);
	return (!p.owned || visit === last?.top || !last?.visits?.some(([id]) => id === visit)) && last?.url === p.target;
}
const settling = () => popping || echo !== null;
const returning = () => !!pop && !pop.entry?.unshown && (!pop.op || accepts(pop, pop.op));
const carries = (op) => written[cursor]?.id === op.top;
function writeEntry(method, entry) {
	if (memory) {
		entry.nid = "memory";
		return;
	}
	const url = historyURL(entry.url);
	try {
		history[method](entry, "", url);
	} catch {
		try {
			history[method]({
				...entry,
				address: launchLocation()
			}, "");
		} catch {
			memory = true;
		}
	}
	if (!memory) syncTarget(entry, url);
	const current = globalThis.navigation?.currentEntry, ours = history.state?.exact === entry.exact && history.state.id === entry.id;
	entry.nid = memory ? "memory" : ours ? current?.id ?? "written" : void 0;
	entry.key = ours ? current?.key : void 0;
	for (const k in written) if (written[k] !== entry && entry.key && written[k].key === entry.key) written[k].key = void 0;
}
function traverseBrowser(delta) {
	if (memory) return false;
	try {
		history.go(delta);
		return true;
	} catch {
		memory = true;
		return false;
	}
}
function browserDelta(to) {
	const nav = globalThis.navigation, here = nav?.currentEntry;
	if (!here) return void 0;
	const there = written[to]?.key && nav.entries().find((e) => e.key === written[to].key);
	return there ? there.index - here.index : null;
}
function entryIndex(state) {
	if (memory) return null;
	const nav = globalThis.navigation, here = nav?.currentEntry;
	if (!here) return Number.isInteger(state?.exact) ? state.exact : null;
	for (const k in written) if (written[k].key === here.key) return Number(k);
	const shown = written[cursor]?.key && nav.entries().find((e) => e.key === written[cursor].key);
	return shown ? cursor + here.index - shown.index : null;
}
function go(to, from, finish = () => {}, verify = false) {
	if (memory) return finish();
	const delta = browserDelta(to) ?? (globalThis.navigation?.currentEntry ? 0 : to - from);
	if (delta === 0) {
		finish();
		return;
	}
	echo = {
		index: to,
		finish,
		verify
	};
	if (!traverseBrowser(delta)) {
		echo = null;
		finish();
	}
}
function backIndex(op) {
	if (first === null) return null;
	let j = cursor;
	while (j > first && (gone.has(now(written[j]?.id)) || op.removed.includes(now(written[j]?.id)))) {
		j--;
		if (now(written[j]?.id) === op.top) return j;
		if (written[j]?.reconstructed && (op.roots?.length ?? 0) > 1) return null;
	}
	return null;
}
function commit(op, carried) {
	for (const id of op.removed) gone.add(id);
	if (first === null) {
		const priorTab = !memory && typeof history.state?.tab === "string" ? history.state.tab : null;
		first = cursor = !memory && !globalThis.navigation?.currentEntry && Number.isInteger(history.state?.exact) ? history.state.exact : 0;
		written[cursor] = stamp(cursor, op);
		writeEntry("replaceState", written[cursor]);
		const launched = op.launched ?? [], listed = globalThis.navigation?.entries?.() ?? [], at = globalThis.navigation?.currentEntry?.index;
		if (launched.length && (priorTab === null || op.tab === void 0 || priorTab === op.tab)) for (let k = 1; k <= launched.length; k++) {
			const item = launched[launched.length - k];
			if (!item) continue;
			const entry = {
				exact: cursor - k,
				id: item.id,
				url: item.url,
				tab: item.tab,
				...item.beneath?.length && {
					beneath: item.beneath.join(),
					under: item.under
				}
			};
			const key = at !== void 0 ? listed[at - k]?.key : void 0;
			if (key) {
				entry.key = key;
				entry.reconstructed = true;
			}
			written[cursor - k] = entry;
			first = cursor - k;
		}
	} else if (now(written[cursor]?.id) === op.top && !(pop === null && written[cursor].url !== op.url && written[cursor].url.split("#")[0] === op.url.split("#")[0])) {
		if (written[cursor].url !== op.url || written[cursor].id !== op.top || misplaced(written[cursor], op)) {
			restamped(navigation.places, cursor, written[cursor].url, op.url);
			writeEntry("replaceState", written[cursor] = stamp(cursor, op));
		}
	} else {
		const j = backIndex(op);
		if (j !== null) {
			const from = cursor;
			if (written[j].reconstructed) {
				const leaving = carried ?? navigation.places?.sample() ?? null;
				return go(j, from, (arrived) => {
					if (arrived && matchesReconstructed(written[j], arrived.key, arrived.state, arrived.url)) {
						cursor = j;
						navigation.places?.left(from, leaving);
						landed(navigation.places, written[j], j, op.url, false, op.top);
						navigation.places?.echoed();
						writeEntry("replaceState", written[j] = stamp(j, op));
						return;
					}
					navigation.places?.echoed();
					for (let k = first; k <= j; k++) if (written[k]?.reconstructed) delete written[k];
					while (first < cursor && !written[first]) first++;
					if (arrived) go(from, j, () => pushCommit(op, leaving));
					else pushCommit(op, leaving);
				}, true);
			}
			cursor = j;
			if (written[j].unshown) op.firstShow = true;
			navigation.places?.left(from, carried);
			landed(navigation.places, written[j], j, op.url, false, op.top);
			return go(j, from, () => {
				if (written[j].url !== op.url || written[j].id !== op.top || written[j].unshown || misplaced(written[j], op) || !memory && (history.state?.exact !== j || history.state.id !== written[j].id)) writeEntry("replaceState", written[j] = stamp(j, op));
			});
		}
		pushCommit(op, carried);
	}
}
function pushCommit(op, carried) {
	if (replaces(op, {
		written,
		cursor,
		memory,
		traversing: waiters.size > 0
	}, canonicalOf)) {
		writeEntry("replaceState", written[cursor] = stamp(cursor, op));
		globalThis.exact?.fragment?.forget(cursor);
		navigation.places?.renewed(cursor, cursor);
		return;
	}
	const [shown, at] = op.previous ?? [];
	let replacedShown = false;
	if (at !== void 0 && shown !== op.top && now(written[cursor]?.id) === shown && written[cursor].url !== at) {
		replacedShown = restamped(navigation.places, cursor, written[cursor].url, at);
		if (replacedShown) globalThis.exact?.fragment?.forget(cursor);
		writeEntry("replaceState", written[cursor] = {
			...written[cursor],
			id: shown,
			url: at,
			...replacedShown && { unshown: true }
		});
	}
	for (const index of Object.keys(written)) if (Number(index) > cursor) delete written[index];
	written.length = Math.max(0, cursor + 1);
	op.pushed = now(written[cursor]?.id) === op.top;
	navigation.places?.left(cursor, replacedShown ? null : op.pushed ? navigation.places.sample() : carried);
	written[++cursor] = stamp(cursor, op);
	writeEntry("pushState", written[cursor]);
	globalThis.exact?.fragment?.forget(cursor);
	navigation.places?.renewed(cursor);
}
function popped({ j, key, state, url, ua, sample = null }) {
	const entry = written[j];
	const reconstructed = matchesReconstructed(entry, key, state, url);
	const owned = !!entry && (reconstructed || state?.exact === j && state.id === entry.id && state.url === entry.url);
	const stamped = state?.address === url && Number.isInteger(state?.exact) && typeof state.url === "string";
	const target = owned ? entry.url : stamped ? state.url : url;
	const nav = NAV_ROOTS ? root.querySelector("[navigationBack]") : null;
	const step = owned && j === cursor - 1 && now(entry.id) !== now(written[cursor]?.id), beneath = step && underlayOf(nav)?.id === now(entry.id);
	const [sheetNav, route] = j === cursor - 1 && shownSheet() || [], sheeted = !!route && !(owned && now(entry.id) === now(written[cursor]?.id));
	const underlay = sheeted && step && underlayOf(sheetNav)?.id === now(entry.id);
	if (sheeted && !underlay) {
		go(cursor, j, () => {
			const why = sheetBack(sheetNav, route);
			if (why) log(`history: Back refused: ${why}; restoring the entry`);
		});
		return;
	}
	const record = delivery(owned ? entry : null, target);
	pop = {
		ua,
		sample,
		entry: owned ? entry : stamped ? state : null,
		record,
		j,
		owned,
		target,
		step,
		beneath,
		back: sheeted || beneath && !!backControl(nav),
		own: false,
		why: null
	};
	try {
		if (sheeted) pop.why = sheetBack(sheetNav, route, record);
		else if (pop.back) pop.why = pressBack(nav, record);
		else if (navigate(target, record) === false) {
			pop.own = true;
			pop.back = step && !!backControl(nav);
			if (pop.back) pop.why = pressBack(nav, record);
			else hostGo?.(target, record);
		}
	} catch (e) {
		pop = null;
		throw e;
	}
	if (record.held && !record.done) {
		pop.held = true;
		return;
	}
	judge();
}
function judge() {
	const { j, entry, target, step, beneath, back, own, why, record, op, overtaken, sample } = pop;
	try {
		const accepted = accepts(pop, op);
		const receipt = op?.traversed?.delivery === record.delivery ? op.traversed : null;
		for (const [stamped, fresh] of receipt?.rebound ?? []) rebound.set(stamped, fresh);
		if (overtaken) {
			log(`history: ${JSON.stringify(target)} was overtaken by another change before its delivery's own result; restoring the entry`);
			if (j !== null && j !== cursor) go(cursor, j);
			else writeEntry("replaceState", written[cursor]);
		} else if (accepted) {
			const from = cursor;
			cursor = j ?? cursor;
			if (cursor !== from) {
				navigation.places?.left(from, sample);
				landed(navigation.places, written[cursor], cursor, (op ?? last).url, true, (op ?? last).top);
			}
			first = Math.min(first, cursor);
			written[cursor] = stamp(cursor, op ?? last);
			go(cursor, j ?? cursor, () => writeEntry("replaceState", written[cursor]));
			if (!op) globalThis.exact?.fragment?.traverse(root, last, navigation, log);
		} else if (op) {
			navigation.places?.echoed(op);
			pop = null;
			if (j !== null && j !== cursor) go(cursor, j, () => commit(op, sample));
			else {
				writeEntry("replaceState", written[cursor]);
				commit(op, sample);
			}
		} else {
			const nav = NAV_ROOTS ? root.querySelector("[navigationBack]") : null;
			if (back) log(`history: Back refused: ${why ?? `pressing the Back control did not select entry ${entry.id}`}; restoring the entry`);
			else log(`history: ${own ? `${step ? "Back to" : "navigate"} ${JSON.stringify(target)} refused: the navigation root has no navigate handler (navigate=…), and the runner's own go there committed no router change` : `${beneath ? `Back to ${JSON.stringify(target)} refused: route ${nav.getAttribute("navigationKey")} has no id="${nav.getAttribute("navigationBack")}" control, and` : `navigate ${JSON.stringify(target)} refused:`} the navigation root's navigate handler (navigate=…) committed no router change, or the root has none`}; restoring the entry`);
			if (j !== null && j !== cursor) go(cursor, j);
			else writeEntry("replaceState", written[cursor]);
		}
	} finally {
		pop = null;
	}
}
function drain() {
	if (draining || echo !== null || pop) return;
	draining = true;
	try {
		for (let item; queue.length && echo === null && !pop;) {
			item = queue.shift();
			if (item.op) commit(item.op);
			else popped(item);
		}
	} finally {
		draining = false;
	}
}
const settled = () => {
	if (echo === null && !queue.length && !pop) for (const finish of [...waiters]) finish();
};
function applied(op) {
	if (pop && !pop.overtaken && op.delivery === pop.record.delivery) {
		pop.op = op;
		const accepted = accepts(pop, op);
		const first = accepted && !!pop.entry?.unshown;
		op.traversal = accepted && !first;
		if (first) op.firstShow = true;
		if (first || pop.owned && now(pop.entry.id) === op.top && firstDisplay(pop.entry, op.url)) navigation.places?.fresh(op.top, pop.j);
		for (const id of op.removed) gone.add(id);
		return;
	}
	if (pop && !pop.op) pop.overtaken = true;
	queue.push({ op });
	drain();
	if (queue.some((item) => item.op === op)) {
		const j = backIndex(op);
		if (j !== null && firstDisplay(written[j], op.url)) {
			if (written[j].unshown) op.firstShow = true;
			navigation.places?.fresh(op.top, j);
		}
	}
}
function popstate(event) {
	if (syncingTarget) return;
	popping = true;
	setTimeout(() => {
		popping = false;
		navigation.places?.settle();
	});
	const j = entryIndex(event.state);
	if (echo !== null && j === echo.index) {
		const { finish, verify } = echo;
		echo = null;
		if (!verify) navigation.places?.echoed();
		finish({
			key: globalThis.navigation?.currentEntry?.key ?? null,
			state: event.state,
			url: launchLocation()
		});
		drain();
		settled();
		return;
	}
	queue.push({
		j,
		key: globalThis.navigation?.currentEntry?.key ?? null,
		state: event.state,
		url: launchLocation(),
		ua: event.hasUAVisualTransition,
		sample: navigation.places?.sample() ?? null
	});
	if (echo !== null) {
		const pending = echo;
		echo = null;
		go(pending.index, j ?? cursor, pending.finish, pending.verify);
	}
	drain();
	settled();
}
function reset() {
	written = [];
	gone = new Set();
	rebound = new Map();
	cursor = 0;
	first = null;
	memory = false;
	echo = null;
	pop = null;
	popping = false;
	queue.length = 0;
	for (const finish of [...waiters]) finish();
}
const NAV_ROOTS = false;
const SPLITS = false;
const SHEETS = false;
let last = null;
let root;
let navigate;
let log;
let hostGo;
let routeMatches = () => false;
let canonicalOf = (location) => location;
let pressedLink = null;
let heldLink = null;
let reportedLinkPop = false;
let pressing = null;
function captureLink(event) {
	pressedLink = null;
	const link = event.target.closest?.("a[href]");
	if (!link || !root.contains(link) || event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || link.hasAttribute("download") || link.target && link.target !== "_self") return;
	const url = linkDestination(link, navigation.entry?.url);
	if (!url || url.origin !== location.origin || !routeMatches(url.pathname + url.search)) return;
	const press = pressedLink = {
		event,
		from: last?.top,
		url: url.pathname + url.search + url.hash,
		at: canonicalOf(url.pathname + url.search)
	};
	setTimeout(() => {
		if (pressedLink === press) pressedLink = null;
	}, 0);
}
function capturePress(event) {
	if (pressing) event.exactTraversal = pressing;
	pressing = null;
}
function beneathOf(nav) {
	const under = underlayOf(nav);
	return under?.id != null ? delivery(entryBeneath(under.shown, under.id) ?? {
		id: under.id,
		url: under.url ?? "",
		...placeOf$1({
			...last,
			top: under.id
		})
	}) : null;
}
const visitOf = (el) => {
	const v = el?.getAttribute?.("data-exact-visit");
	return v != null && /^\d+$/.test(v) ? Number(v) : null;
};
const selectorOf = (el) => ({
	key: el?.getAttribute("navigationKey") ?? null,
	visit: visitOf(el)
});
function selectIn(stacks, sel) {
	const { key, visit } = sel;
	if (key === null) return null;
	const locate = (pred) => {
		for (let at = 0; at < stacks.length; at++) {
			const index = stacks[at].findIndex(pred);
			if (index >= 0) return {
				at,
				routes: stacks[at],
				index,
				route: stacks[at][index]
			};
		}
		return null;
	};
	if (visit !== null) return locate((r) => r.getAttribute("navigationKey") === key && visitOf(r) === visit) ?? locate((r) => r.getAttribute("navigationKey") === key && visitOf(r) === null);
	return locate((r) => r.getAttribute("navigationKey") === key && visitOf(r) === null) ?? locate((r) => r.getAttribute("navigationKey") === key);
}
function underlayOf(nav) {
	const hit = nav ? selectIn(stacksOf(nav), selectorOf(nav)) : null;
	const route = hit?.route, below = hit && hit.routes[hit.index - 1];
	if (!below) return null;
	const shown = visitOf(route);
	if (shown == null) return {
		shown: null,
		id: null,
		url: void 0
	};
	const beneath = last && placeOf$1({
		...last,
		top: shown
	}).beneath?.split(",");
	const id = visitOf(below) ?? (beneath?.length ? Number(beneath.at(-1)) : null);
	return {
		shown,
		id,
		url: id == null ? void 0 : visits.get(String(id))
	};
}
const routesIn = (node) => viewChildren(node).filter((r) => r.hasAttribute("navigationKey") && !leaving(r));
const navigationRoots = (root) => [];
const liveById = (id, root = document) => {
	const el = document.getElementById(id);
	if (el && live(el) && root.contains(el)) return el;
	if (el && root.querySelectorAll) {
		const hit = [...root.querySelectorAll("[id]")].find((n) => n.id === id && live(n));
		if (hit) return hit;
	}
	if (typeof id !== "string" || !id || !root.querySelectorAll) return null;
	if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
		for (const n of root.querySelectorAll(`[data-exact-id="${CSS.escape(id)}"]`)) if (live(n)) return n;
		return null;
	}
	return [...root.querySelectorAll("[data-exact-id]")].find((n) => n.getAttribute("data-exact-id") === id && live(n)) ?? null;
};
const inactive = new WeakSet();
function routeInactive(source) {
	for (let el = source; el; el = viewParent(el)) if (inactive.has(el)) return true;
	return false;
}
const shownRoutes = new WeakMap();
const heldRoutes = new Map();
const arrivingRoutes = new Map();
const bump = (m, k, d) => {
	const n = (m.get(k) ?? 0) + d;
	n > 0 ? m.set(k, n) : m.delete(k);
};
const shownStacks = (root) => new Map(navigationRoots(root).map((nav) => [nav, shownRoutes.get(nav) ?? []]));
function holdRoutes(beneath, arriving) {
	bump(heldRoutes, beneath, 1);
	bump(arrivingRoutes, arriving, 1);
	try {
		navigation.project(root, log);
	} catch (e) {
		bump(heldRoutes, beneath, -1);
		bump(arrivingRoutes, arriving, -1);
		throw e;
	}
	let done = false;
	return () => {
		if (done) return;
		done = true;
		bump(heldRoutes, beneath, -1);
		bump(arrivingRoutes, arriving, -1);
		navigation.project(root, log);
	};
}
const sheetLeaves = (el) => SHEETS;
const tabsOf = (nav) => {
	return [null, []];
};
const panelsOf = (nav) => tabsOf(nav)[1];
const stacksOf = (nav) => {
	const panels = panelsOf(nav);
	return panels.length ? panels.map(routesIn) : [nav ? routesIn(nav) : []];
};
let visits = new Map();
const afterProject = new Set();
const activationRequired = new WeakSet();
const activated = new WeakSet();
const shownAs = (route) => route?.getAttribute("navigationPresentation") === "popover" ? "modal" : route?.getAttribute("navigationPresentation");
const sheet = (route) => ["modal", "fullscreen"].includes(shownAs(route));
const overPage = (route) => {
	return false;
};
const NO_SPLIT = {
	width: 0,
	middle: 0,
	detail: 0,
	columns: 1,
	leadingStart: -1,
	leadingEnd: -1,
	list: null,
	middleList: null,
	triple: false,
	hasMiddle: false
};
const isListRow = (list, el) => SPLITS;
const pushingList = (route, retained) => null;
const splitOf = (routes, selected = routes.length - 1) => NO_SPLIT;
function unselectedWithin(nav, keepList) {
	const panels = panelsOf(nav);
	const hit = selectIn(panels.length ? panels.map(routesIn) : [routesIn(nav)], selectorOf(nav));
	if (!hit) return [];
	const { at, routes, index, route: top } = hit;
	const detail = top;
	return [...panels.filter((_, i) => i !== at), ...routes.filter((r) => r !== top && r !== detail && true)];
}
function unselected(nav) {
	return unselectedWithin(nav, true);
}
function unselectedForHead(nav) {
	return unselectedWithin(nav, false);
}
function routeFlags(root) {
	const off = new Set(navigationRoots(root).flatMap((nav) => unselected(nav))), seen = new Map();
	const at = (el) => {
		if (!el || el === root) return 0;
		let v = seen.get(el);
		if (v === void 0) seen.set(el, v = Math.max(off.has(el) ? el.style.visibility === "hidden" ? 2 : 1 : 0, at(el.parentElement)));
		return v;
	};
	return at;
}
function focusStack(nav) {
	const sel = selectorOf(nav), projected = shownRoutes.get(nav), top = projected?.at(-1);
	if (top && top.getAttribute("navigationKey") === sel.key && visitOf(top) === sel.visit && projected.every((route) => route.isConnected && nav.contains(route) && !leaving(route))) return projected;
	const hit = nav ? selectIn(stacksOf(nav), sel) : null;
	return hit ? hit.routes.slice(0, hit.index + 1) : [];
}
const selectedRoute = (nav) => (nav && selectIn(stacksOf(nav), selectorOf(nav))?.route) ?? void 0;
function historyURL(path) {
	const url = new URL(location.href), route = new URL(path.startsWith("/") ? "/." + path : path, url);
	url.pathname = route.pathname;
	url.search = route.search;
	url.hash = route.hash;
	return url.href;
}
const byPerson = (e, el = e.target) => e.type === "keydown" ? /^(Arrow(Up|Down|Left|Right)|Page(Up|Down)|Home|End| )$/.test(e.key) && !el.closest?.("input, textarea, select, [contenteditable]") : e.type !== "pointerdown" || el instanceof Element && ((b) => e.clientX - b.left >= el.clientLeft + el.clientWidth || e.clientY - b.top >= el.clientTop + el.clientHeight)(el.getBoundingClientRect());
const backControl = (nav, route = selectedRoute(nav), name = nav?.getAttribute("navigationBack") ?? null) => {
	if (!route || !name) return;
	const doc = nav.ownerDocument, named = withId(doc, name);
	return descendantsWithId(route, name, doc, named)[0] ?? named.find((control) => [null, nav].includes(control.closest("[navigationKey]"))) ?? null;
};
const headerOf = (route) => liveChildren(route).find((child) => child.localName === "header");
const authored = "[data-exact-said~=\"appearance\"]";
const siteHeader = (header, links = 0) => {
	const holds = (el, menu) => [...el.children].some((child) => {
		if (leaving(child)) return false;
		const inMenu = menu || child.matches("[popover], dialog");
		return child.localName === "nav" || !inMenu && child.matches("a[href], [role=link]") && ++links > 1 || holds(child, inMenu);
	});
	return holds(header, false);
};
const markSites = (route) => {
	for (const child of liveChildren(route)) if (child.localName === "header") child.toggleAttribute("data-exact-site", siteHeader(child));
};
const asWritten = (header) => header.matches(`${authored}, [data-exact-site]`);
const NON_BOX = /^(a|button|input|select|textarea|option|progress|img|svg|canvas|iframe|video|audio|h[1-6]|template)$|-/;
function barItems(route, header) {
	if (route.getAttribute("data-navigationbar") === "none" || liveChildren(route)[0] !== header || asWritten(header)) return null;
	const heading = "[data-exact-text][role=heading]", press = "[data-exact-on~=\"press\"]", slot = "input[type=\"search\"],[role=tablist]", hidden = (el) => el.hidden || hasAttr(el, "data-exact-hidden") || el.style?.getPropertyValue?.("display") === "none" || !hasAttr(el, "data-exact-bar-back") && (!el.$exactTree || hasAttr(el, "data-exact-media")) && globalThis.getComputedStyle?.(el)?.display === "none", unshown = (el) => leaving(el) || el.matches("[popover],dialog") || hidden(el), button = (el) => el.localName === "button" || el.localName === "a" && !hasAttr(el.parentElement, "data-exact-text"), disabled = (el) => el.matches("button[disabled]") && !hasAttr(el, "role") && root?.getAttribute("aria-busy") !== "true", box = (el) => !NON_BOX.test(el.localName) && !el.matches("[data-exact-text],[data-exact-list],[data-exact-progress],[data-scroll=true]") && (el.localName !== "span" || !hasAttr(el.parentElement, "data-exact-text")), part = (el) => el.matches(`${heading},${slot},${press},[role=status]`) || opens(el) || button(el), holds = (el, pred) => [...el.children].some((c) => !unshown(c) && (pred(c) || !c.matches(slot) && holds(c, pred))), holdsHeading = (el) => holds(el, (c) => c.matches(heading)), empty = (el) => box(el) && [...el.children].every((c) => unshown(c) || empty(c));
	let headings = 0, tap = null, placed = 0, unplaced = false, searches = 0, tablists = 0;
	const items = [], walk = (node, title, kept) => {
		for (const child of node.children) {
			if (unshown(child)) continue;
			const nextKept = kept || child.matches(authored);
			if (child.matches(heading)) headings++;
			else if (child.matches(slot)) {
				placed++;
				if (!nextKept && (child.localName === "input" ? searches++ : tablists++)) unplaced = true;
			} else if (child.matches(press) || opens(child) || (button(child) && getAttr(child, "href") || disabled(child)) && !holdsHeading(child)) {
				if (!tap && child.matches(press) && holdsHeading(child)) {
					walk(tap = child, true, nextKept);
					continue;
				}
				items.push(child);
			} else if (child.matches("[role=status]") && !holdsHeading(child)) placed++;
			else if (holds(child, part)) {
				if (!box(child)) unplaced = true;
				walk(child, title || holdsHeading(child), nextKept);
			} else if (!box(child) || !title && !empty(child)) unplaced = true;
		}
	};
	walk(header, false, false);
	return headings === 1 || headings === 0 && !unplaced && (items.length > 0 || placed > 0) ? items : null;
}
function syncDialogFrame(route) {}
function markBars(node) {
	for (const child of node.children) {
		if (child.hasAttribute("navigationKey")) markSites(child);
		const header = child.hasAttribute("navigationKey") && !child.hasAttribute("navigationBack") && headerOf(child);
		if (header) header.toggleAttribute("data-exact-bar", !!barItems(child, header));
		markBars(child);
	}
}
function opens(el) {
	if (el.localName !== "button") return false;
	const commanded = document.getElementById(el.getAttribute("commandfor") || "");
	if (commanded) {
		const command = el.getAttribute("command") ?? "";
		return commanded.hasAttribute("popover") && /^(show|toggle)-popover$/i.test(command) || commanded.localName === "dialog" && /^(show-modal|close)$/i.test(command);
	}
	return !!document.getElementById(el.getAttribute("popovertarget") || "")?.hasAttribute("popover") && !/^hide$/i.test(el.getAttribute("popovertargetaction") ?? "");
}
let saidTitle = null;
let appName = null;
let title = null;
function routeTitle(root) {
	return null;
}
function pageTitle(said = saidTitle) {
	saidTitle = said;
	appName ??= document.querySelector("meta[property=\"og:site_name\"]")?.content ?? document.title;
	title = said ?? routeTitle(root) ?? appName;
	if (document.title !== title) document.title = title;
}
const pageSaid = () => (title ?? pageTitle(), [
	title,
	appName,
	(last?.url ?? location.pathname + location.search).split("#")[0]
]);
const closedNone = (route) => sheet(route) && route.getAttribute("closedby") === "none";
function shownSheet() {
	return null;
}
const sheetBack = (nav, route, record) => backControl(nav) || closedNone(route) ? pressBack(nav, record ?? beneathOf(nav)) : void 0;
function pressBack(nav, record, route = selectedRoute(nav)) {
	const control = backControl(nav, route);
	if (!route) return "no route is selected";
	if (closedNone(route)) {
		route.dispatchEvent(new Event("cancel"));
		return `route ${route.getAttribute("navigationKey")} is closedby="none"`;
	}
	if (!control) return `route ${route.getAttribute("navigationKey")} has no id="${nav.getAttribute("navigationBack")}" control`;
	const refused = refusal$1(control);
	if (refused) {
		if (sheet(route)) route.dispatchEvent(new Event("cancel"));
		return refused;
	}
	pressing = record;
	try {
		control.click();
	} finally {
		pressing = null;
	}
}
const refusal$1 = (control) => control.matches(":disabled") || inertAncestor(control) ? `its id="${control.id}" control is disabled or inert` : void 0;
const navigation = {
	get entry() {
		return entryShown();
	},
	syncTarget() {
		syncTarget();
	},
	get syncingTarget() {
		return isSyncingTarget();
	},
	samePage(url) {
		return canonicalOf(url) === navigation.entry?.url.split("#")[0];
	},
	canonical: (location) => canonicalOf(location),
	personScrolls: 0,
	places: null,
	get settling() {
		return settling();
	},
	get traversing() {
		return pop;
	},
	get returning() {
		return returning();
	},
	ran(id) {
		ran(id);
	},
	holdLink() {
		return heldLink ?? (pressedLink?.event.eventPhase ? pressedLink : null);
	},
	withLink(link, update) {
		const was = heldLink;
		heldLink = link;
		try {
			return update();
		} finally {
			heldLink = was;
		}
	},
	setSplitOracle(next) {},
	connect(hostRoot, dispatch, journal, back = null, goTo = null, matchesRoute = () => false, waitForActivation = false, canonical = (location) => location) {
		root = hostRoot;
		navigate = dispatch;
		log = journal;
		hostGo = goTo;
		routeMatches = matchesRoute;
		canonicalOf = canonical;
		for (const type of [
			"wheel",
			"touchmove",
			"keydown",
			"pointerdown"
		]) addEventListener(type, (e) => {
			if (byPerson(e)) navigation.personScrolls++;
		}, {
			capture: true,
			passive: true
		});
		if (waitForActivation) {
			activationRequired.add(hostRoot);
			activated.delete(hostRoot);
		} else {
			activationRequired.delete(hostRoot);
			activated.add(hostRoot);
		}
		document.addEventListener("click", captureLink, true);
		document.addEventListener("click", capturePress, true);
		document.addEventListener("dragstart", (event) => {
			let source = event.target.closest?.("[draggable=\"true\" i]"), press = event.target.closest?.("button, a[href], [data-exact-on~=\"press\"]");
			while (source?.namespaceURI === "http://www.w3.org/2000/svg") source = source.parentElement?.closest("[draggable=\"true\" i]");
			const spared = source && (!press || press === source || press.contains(source));
			if (event.isTrusted !== false && root.contains(event.target) && event.target.matches?.("img[data-symbol-source], :is(button, a[href], [data-exact-on~=\"press\"]) img") && !spared) event.preventDefault();
		});
		addEventListener("popstate", (event) => {
			if (last) popstate(event);
		});
	},
	activate(hostRoot = root, journal = log) {
		activated.add(hostRoot);
		navigation.project(hostRoot, journal);
	},
	reset(op = null) {
		pressedLink = heldLink = null;
		reportedLinkPop = false;
		visits = new Map((op?.visits ?? []).map(([id, url]) => [String(id), url]));
		if (op && carries(op)) return;
		last = null;
		reset();
	},
	apply(op) {
		const link = navigation.holdLink();
		pressedLink = null;
		if (!reportedLinkPop && !pop && link && link.from === last?.top && link.at === visits.get(String(op.top)) && op.removed.includes(link.from)) {
			reportedLinkPop = true;
			log(`navigation: link ${JSON.stringify(link.url)} popped the stack to a retained visit`);
		}
		[op.held, visits] = [visits, new Map((op.visits ?? []).map(([id, url]) => [String(id), url]))];
		last = op;
		applied(op);
	},
	project(root, log) {
		if (activationRequired.has(root) && !activated.has(root)) return;
		globalThis.exact?.onProject?.(root);
		globalThis.exact?.wakeLockGlue?.projected(root);
		globalThis.exact?.orientationLockGlue?.projected(root);
		projected();
		for (const fn of afterProject) fn(root);
		pageTitle();
	},
	afterProject(fn) {
		afterProject.add(fn);
		return () => afterProject.delete(fn);
	}
};
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/motion.js
function afterPaint(fn, agent = false) {
	let ran = false;
	const once = () => {
		if (!ran) {
			ran = true;
			fn();
		}
	};
	requestAnimationFrame(() => requestAnimationFrame(once));
	if (!agent) setTimeout(once, 1e3);
}
function afterPaintPieces(load, o) {
	let live = null, loading = null;
	const queue = [];
	const start = () => loading ??= Promise.all([
		load("./collection-glue.js", "collectionGlue"),
		load("./motion-glue.js", "motionGlue"),
		load("./group-glue.js", "groupGlue")
	]).then(([c, m, g]) => {
		const common = {
			views: o.views,
			now: o.now,
			generation: o.generation,
			inert: o.inert,
			applyBatch: o.applyBatch,
			ready: o.ready,
			log: o.log
		};
		const request = (facts) => o.wasm("exact_motion", m.motionBytes(facts)) ?? { accepted: false };
		const collections = c.collectionController({
			root: o.root,
			views: o.views,
			agent: !!o.agent?.(),
			settled: () => arrange.commit(),
			report(bytes) {
				const batch = o.wasm("exact_collection_feedback", bytes);
				return batch ? c.applyCollectionFeedback(batch, o.applyBatch) : false;
			}
		});
		const motion = m.motionController({
			...common,
			releaseInteraction: (pointer) => collections.releaseInteraction(pointer),
			request,
			carry
		});
		const arrange = m.arrangeController({
			...common,
			collections,
			motion,
			request,
			grouped: g.groupController,
			root: o.root
		});
		live = {
			collections,
			motion,
			arrange
		};
		for (const [piece, name, args] of queue.splice(0)) try {
			live[piece][name](...args);
		} catch (error) {
			console.error(`exact: ${piece}.${name} failed`, error);
		}
		o.replayed?.();
	}).catch((error) => {
		loading = null;
		queue.length = 0;
		console.error("exact: after-paint pieces:", error);
	});
	const keyframes = (name, body) => {
		if (/\bclip-path\s*:/i.test(body)) clipOwner().enable();
		const sheet = (document.getElementById("exact-keyframes") ?? document.head.appendChild(Object.assign(document.createElement("style"), { id: "exact-keyframes" }))).sheet;
		const prelude = /^(none|initial|inherit|unset|revert|revert-layer|default)$/i.test(name) ? `"${name}"` : CSS.escape(name);
		sheet.insertRule(`@keyframes ${prelude}{${body}}`, sheet.cssRules.length);
	};
	const call = (piece, name, use = true) => (...args) => {
		if (live) return live[piece][name](...args);
		if (!use && !loading) return;
		queue.push([
			piece,
			name,
			args
		]);
		start();
	};
	const motion = {
		style(id, text) {
			if (live) return live.motion.style(id, text);
			const el = o.views.get(id);
			if (el) el.style.cssText = carry(el, text);
		},
		keyframes
	};
	for (const name of [
		"animate",
		"retire",
		"heightBinding",
		"transformBinding",
		"attachSwipe",
		"attachHeightDrag",
		"attachTransformDrag"
	]) motion[name] = call("motion", name);
	motion.pan = {
		sample: (...a) => live?.motion.panSample(...a),
		velocity: (...a) => live?.motion.panVelocity(...a)
	};
	const arrange = {
		cancel: (id) => live?.arrange.cancel(id),
		binding: call("arrange", "binding"),
		state: call("arrange", "state"),
		group: call("arrange", "group")
	};
	for (const piece of [motion, arrange]) for (const name of [
		"commit",
		"reset",
		"destroy"
	]) piece[name] = call(piece === motion ? "motion" : "arrange", name, false);
	motion.followTimelines = call("motion", "followTimelines", false);
	const commit = call("collections", "commit"), reconcile = call("collections", "commit", false);
	const collections = {
		commit: (items) => (items.length ? commit : reconcile)(items),
		scrollPending: () => live?.collections.scrollPending() ?? false
	};
	for (const name of [
		"reset",
		"dataReady",
		"releaseInteraction",
		"settle"
	]) collections[name] = call("collections", name, false);
	collections.jump = call("collections", "jump");
	collections.restyled = () => live?.collections.restyled();
	collections.reportRelativeScroll = (...args) => live?.collections.reportRelativeScroll(...args);
	collections.fireOwedScrolls = async () => await live?.collections.fireOwedScrolls() ?? {
		fired: false,
		owed: 0
	};
	collections.owedScrolls = () => live?.collections.owedScrolls() ?? 0;
	let c2d = null, c2dLoading = null;
	const c2dQueue = [];
	const canvas2d = (op) => {
		if (c2d) return c2d.op(op);
		if (op.forget && !c2dLoading) return;
		c2dQueue.push(op);
		c2dLoading ??= new Promise((r) => afterPaint(r, o.agent())).then(() => load("./canvas2d-glue.js", "canvas2dGlue")).then((make) => {
			c2d = make({
				views: o.views,
				now: o.now,
				appURL: o.appURL,
				track: o.track
			});
			for (const q of c2dQueue.splice(0)) c2d.op(q);
		}).catch((error) => {
			c2dLoading = null;
			for (const q of c2dQueue.splice(0)) q.reject?.(error);
			console.error("exact: canvas2d:", error);
		});
	};
	const c2dPending = () => c2d ? c2d.settled() : c2dLoading?.then(() => c2d?.settled());
	return {
		collections,
		motion,
		arrange,
		canvas2d,
		preload: start,
		pending: () => {
			const p = live || !loading ? null : loading, c = c2dPending();
			return p && c ? Promise.all([p, c]) : p ?? c ?? null;
		}
	};
}
function presenceLoader(load, root, apply, log) {
	let live = null, loading = null, unavailable = false, scheduled = null;
	const held = [], row = (op) => op.op === "exit" || /(^|;)\s*--exact-(layout-transition|exit-animation)\s*:/.test((op.css ?? "").replace(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'/g, "\"\""));
	const release = () => {
		for (const batch of held.splice(0)) apply(batch);
	};
	const start = () => loading ??= load("./presence-glue.js", "presence").then((create) => {
		live = create(root);
		release();
	}).catch((error) => {
		unavailable = true;
		loading = null;
		log(`presence module: unavailable; motion skipped: ${error}`);
		release();
	});
	return {
		get live() {
			return live;
		},
		preload() {
			if (!live && !unavailable && !loading) scheduled ??= new Promise((resolve) => afterPaint(() => {
				scheduled = null;
				resolve(unavailable ? null : start());
			}));
		},
		pending: () => live || unavailable ? null : loading ?? scheduled,
		landed(ms) {
			const p = this.pending();
			let t;
			return !p ? Promise.resolve(true) : Promise.race([p.then(() => true), new Promise((r) => {
				t = setTimeout(r, ms, false);
			})]).finally(() => clearTimeout(t));
		},
		resize(batch) {
			return {
				...batch,
				presenceSnap: true
			};
		},
		hold(batch) {
			if (live || unavailable) return false;
			const ops = batch.ops ?? [];
			if (ops.some(row)) start();
			if (!held.length && !(loading && ops.some((op) => op.op === "exit"))) return false;
			held.push(batch);
			return true;
		}
	};
}
function animationClock(now, settled, synced, early = () => void 0) {
	const starts = new WeakMap(), held = new WeakSet(), clocks = animationClocks(document);
	const startOf = (a) => starts.get(a) ?? now();
	const isTimed = (a) => a.timeline instanceof DocumentTimeline && !clipOwner().isShadow(a);
	const timed = () => document.getAnimations().filter(isTimed);
	return {
		register(t) {
			clocks.commit();
			const list = timed();
			for (const a of list) if (!starts.has(a)) {
				const at = early(a);
				starts.set(a, clocks.start(a, at ?? t) ?? at ?? t);
				if (a.playState === "paused" && at === void 0) held.add(a);
			} else if (held.has(a) && a.playState !== "paused") {
				held.delete(a);
				starts.set(a, clocks.start(a, t) ?? t - (a.currentTime ?? 0));
			}
			const clip = clipOwner();
			clip.sync(list.some(clip.isClipTransition));
		},
		runs: (a) => isTimed(a) && (starts.has(a) ? !held.has(a) : a.playState !== "paused" || early(a) !== void 0),
		seek(to, sync = true) {
			const list = timed();
			for (const a of list) {
				const timing = a.effect?.getComputedTiming();
				if (!timing || held.has(a)) continue;
				const start = startOf(a);
				if (to >= start + timing.endTime && timing.endTime !== Infinity) a.finish();
				else {
					a.pause();
					a.currentTime = to - start;
				}
			}
			const clip = clipOwner();
			clip.sync(clip.hasShadows() || list.some(clip.isClipTransition));
			if (sync) synced();
		},
		hold() {
			let n = 0;
			for (const a of timed()) {
				const t = a.effect?.getComputedTiming();
				if (!t || held.has(a) || !(t.activeDuration > 0) || t.activeDuration === Infinity) continue;
				const at = a.currentTime ?? 0, end = t.delay + t.activeDuration;
				if (at >= t.delay && at < end - .5) {
					a.currentTime = end - .5;
					n++;
				}
			}
			clipOwner().sync();
			return n;
		},
		settle() {
			let to = now();
			const s = settled();
			if (s != null) to = Math.max(to, s);
			for (const a of timed()) {
				const timing = a.effect?.getComputedTiming();
				if (timing && timing.endTime !== Infinity && !held.has(a)) to = Math.max(to, startOf(a) + timing.endTime);
			}
			return to;
		}
	};
}
function animationClocks(root) {
	const origins = new Map(), members = new Map(), paused = new WeakMap(), clocked = new WeakMap();
	const waiting = new Map();
	const clockOf = (a) => a.animationName === void 0 ? "" : a.effect?.target?.style?.getPropertyValue("--exact-animation-clock").trim() ?? "";
	const live = (a) => a.effect?.target?.isConnected && a.playState !== "idle" && a.playState !== "finished";
	const commit = () => {
		for (const [c, m] of members) {
			for (const b of m) if (!live(b) || clockOf(b) !== c) m.delete(b);
			if (!m.size) members.delete(c);
		}
		for (const [c, w] of waiting) {
			for (const b of w) if (!live(b) || clockOf(b) !== c) w.delete(b);
			if (!w.size) waiting.delete(c);
		}
	};
	const ready = (c, a) => {
		const w = waiting.get(c);
		if (!w?.has(a) || !live(a)) return;
		const origin = a.startTime ?? document.timeline.currentTime;
		waiting.delete(c);
		origins.set(c, origin);
		for (const b of w) if (b !== a && live(b) && b.playState !== "paused") b.startTime = origin;
	};
	function wait(a, c) {
		const idle = !members.get(c)?.size || !origins.has(c);
		if (!(waiting.has(c) || idle && a.pending && a.playState !== "paused")) return false;
		let m = members.get(c);
		if (!m) members.set(c, m = new Set());
		m.add(a);
		if (a.playState === "paused") return true;
		let w = waiting.get(c);
		if (!w) {
			waiting.set(c, w = new Set());
			origins.delete(c);
		}
		w.add(a);
		if (a.pending) a.ready.then(() => ready(c, a), () => {});
		return true;
	}
	function start(a, now) {
		const c = clockOf(a);
		if (!c) return null;
		let m = members.get(c);
		if (!m) members.set(c, m = new Set());
		if (!m.size || !origins.has(c)) origins.set(c, now);
		m.add(a);
		const { duration, direction } = a.effect.getComputedTiming(), period = duration * (/alternate/.test(direction) ? 2 : 1);
		if (!(period > 0 && Number.isFinite(period))) return now;
		const into = ((now - origins.get(c)) % period + period) % period;
		return now - (period - into < 1e-6 ? 0 : into);
	}
	return {
		start,
		commit,
		before: () => clipOwner().before(),
		sync(now = document.timeline.currentTime) {
			commit();
			clipOwner().sync();
			if (!root.querySelector("[style*=\"--exact-animation-clock\"]")) return;
			for (const a of document.getAnimations()) {
				if (!(a.timeline instanceof DocumentTimeline) || clipOwner().isShadow(a)) continue;
				const is = a.playState === "paused", was = paused.get(a), c = clockOf(a), had = clocked.get(a) ?? "";
				const member = !c || members.get(c)?.has(a);
				if (was === is && c === had && member) continue;
				paused.set(a, is);
				clocked.set(a, c);
				if (a.playState === "finished" || a.playState === "idle") continue;
				if (is && was !== void 0 && c === had && member) continue;
				if (c && wait(a, c)) continue;
				const s = start(a, now);
				if (s !== null && !is) a.startTime = s;
			}
		}
	};
}
function createClipPrecedence(doc) {
	const shadows = new Map();
	const shadowSet = new WeakSet();
	const animTouches = new WeakMap();
	const watched = new WeakSet();
	let enabled = false, listening = false;
	const isClipTransition = (a) => typeof CSSTransition !== "undefined" && a instanceof CSSTransition && a.transitionProperty === "clip-path";
	const animTouchesClip = (a) => {
		let touches = animTouches.get(a);
		if (touches === void 0) {
			touches = !!a.effect?.getKeyframes?.().some((k) => k.clipPath !== void 0);
			animTouches.set(a, touches);
		}
		return touches;
	};
	const drop = (el) => {
		const entry = shadows.get(el);
		if (!entry) return;
		shadows.delete(el);
		entry.shadow.cancel();
	};
	const syncShadow = (tr, shadow) => {
		if (tr.playState === "paused") {
			if (shadow.playState !== "paused") shadow.pause();
			if (tr.currentTime != null) shadow.currentTime = tr.currentTime;
		} else if (tr.playState === "running") {
			if (shadow.playState === "paused") shadow.play();
			if (tr.startTime != null) shadow.startTime = tr.startTime;
			else {
				if (tr.currentTime != null) shadow.currentTime = tr.currentTime;
				tr.ready?.then(() => {
					if (shadows.get(tr.effect?.target)?.shadow === shadow && tr.playState === "running" && tr.startTime != null) shadow.startTime = tr.startTime;
				}, () => {});
			}
		}
	};
	const before = () => {
		if (!shadows.size) return;
		for (const entry of shadows.values()) entry.shadow.cancel();
		shadows.clear();
	};
	const sync = (force = false) => {
		if (typeof document === "undefined" || typeof document.getAnimations !== "function") return;
		if (!force && !enabled && !shadows.size) return;
		const transitions = new Map(), animations = new Map();
		for (const a of document.getAnimations()) {
			if (shadowSet.has(a)) continue;
			const el = a.effect?.target;
			if (!el?.isConnected) continue;
			if (isClipTransition(a)) {
				if (a.playState !== "idle" && a.playState !== "finished") transitions.set(el, a);
			} else if (typeof CSSAnimation !== "undefined" && a instanceof CSSAnimation) {
				if (a.playState !== "idle" && (a.playState !== "finished" || a.effect?.getComputedTiming?.().progress !== null) && animTouchesClip(a)) {
					let list = animations.get(el);
					if (!list) animations.set(el, list = []);
					list.push(a);
				}
			}
		}
		if (transitions.size) listen();
		for (const el of [...shadows.keys()]) if (!transitions.has(el) || !animations.has(el)) drop(el);
		for (const [el, tr] of transitions) {
			const anims = animations.get(el);
			if (!anims?.length) continue;
			let entry = shadows.get(el);
			if (!entry || entry.tr !== tr) {
				drop(el);
				const kf = tr.effect.getKeyframes().map((k) => ({
					clipPath: k.clipPath,
					offset: k.offset,
					easing: k.easing
				}));
				const t = tr.effect.getTiming();
				if (kf.length < 2 || kf.some((k) => k.clipPath == null) || typeof t.duration !== "number") continue;
				const shadow = el.animate(kf, {
					duration: t.duration,
					delay: t.delay,
					endDelay: t.endDelay,
					easing: t.easing,
					fill: t.fill,
					iterations: t.iterations,
					iterationStart: t.iterationStart,
					direction: t.direction
				});
				shadow.id = "__exact_clip_shadow";
				shadowSet.add(shadow);
				entry = {
					tr,
					shadow
				};
				shadows.set(el, entry);
				if (!watched.has(tr)) {
					watched.add(tr);
					const onEnd = () => {
						if (shadows.get(el)?.tr === tr) drop(el);
					};
					for (const ev of [
						"finish",
						"cancel",
						"remove"
					]) tr.addEventListener(ev, onEnd, { once: true });
				}
			}
			for (const anim of anims) if (!watched.has(anim)) {
				watched.add(anim);
				for (const ev of [
					"finish",
					"cancel",
					"remove"
				]) anim.addEventListener(ev, () => sync(), { once: true });
			}
			syncShadow(tr, entry.shadow);
		}
	};
	const onMedia = () => {
		if (!enabled && !shadows.size) return;
		before();
		sync(true);
	};
	const onEvent = () => sync();
	const listen = () => {
		if (listening || typeof document === "undefined") return;
		listening = true;
		if (typeof addEventListener === "function") addEventListener("resize", onMedia, { passive: true });
		if (typeof document.addEventListener === "function") for (const ev of [
			"animationstart",
			"animationend",
			"animationcancel",
			"transitionrun",
			"transitionend",
			"transitioncancel"
		]) document.addEventListener(ev, onEvent, true);
	};
	return {
		doc,
		enable: () => {
			enabled = true;
			listen();
		},
		before,
		sync,
		after: () => sync(),
		isShadow: (a) => shadowSet.has(a),
		isClipTransition,
		hasShadows: () => shadows.size > 0
	};
}
function clipOwner() {
	const doc = typeof document === "undefined" ? null : document;
	if (!globalThis.__exactClipPrecedence || globalThis.__exactClipPrecedence.doc !== doc) globalThis.__exactClipPrecedence = createClipPrecedence(doc);
	return globalThis.__exactClipPrecedence;
}
function installClipPrecedence(before, after) {
	if (globalThis.__exactRender || typeof document === "undefined") return;
	const owner = clipOwner();
	owner.enable();
	if (!before.includes(owner.before)) before.push(owner.before);
	if (!after.includes(owner.after)) after.push(owner.after);
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/markup.js
function linkTarget(link, href) {
	const external = leavesApp(href);
	if (external === link.hasAttribute("target")) return;
	if (external) {
		link.target = "_blank";
		link.rel = "external noopener";
	} else {
		link.removeAttribute("target");
		link.removeAttribute("rel");
	}
}
function renderMarkup(el, json, adopting = false) {
	let pieces;
	try {
		pieces = json == null ? [] : JSON.parse(json);
	} catch {
		pieces = [];
	}
	if (adopting && !pieces.some((piece) => piece[6])) {
		for (const link of el.querySelectorAll("a[href]")) {
			writeLinkHref(link, authoredHref(link));
			linkTarget(link, link.hasAttribute("href") ? authoredHref(link) : null);
		}
		return false;
	}
	const content = document.createDocumentFragment();
	let box = content, start = true, markerIndent = null;
	const paragraph = (indent) => {
		if (start) {
			start = false;
			box = content;
			if (indent > 0) {
				box = document.createElement("span");
				box.style.display = "block";
				box.style.paddingLeft = `${indent}px`;
				content.appendChild(box);
			}
		}
		return box;
	};
	for (const [text, scale, weight, flags, href, indent = 0, atom] of pieces) {
		if (flags & 128) {
			content.appendChild(document.createTextNode(text));
			continue;
		}
		if (atom && globalThis.exact?.atoms?.readerAtom) {
			paragraph(indent).appendChild(globalThis.exact.atoms.readerAtom(el, text, atom, scale, weight, flags));
			continue;
		}
		const destination = flags & 8 && href ? navigableURL(href) : null;
		const make = () => {
			const span = document.createElement(destination ? "a" : "span");
			if (scale !== 1) span.style.fontSize = `${scale}em`;
			if (weight) span.style.fontWeight = weight;
			if (flags & 1) span.style.fontStyle = "italic";
			if (flags & 2) span.style.fontFamily = "ui-monospace, monospace";
			if (flags & 4) span.style.textDecoration = "line-through";
			if (flags & 16) span.style.opacity = "0.62";
			if (destination) {
				const written = linkHref(href);
				writeLinkHref(span, href, written);
				linkTarget(span, written);
			}
			return paragraph(indent).appendChild(span);
		};
		if (flags & 32) {
			const marker = make();
			marker.style.cssText += "display:inline-flex;justify-content:flex-end;width:40px;white-space:pre;text-indent:0";
			marker.textContent = text;
			if (box === content) markerIndent = "-40px";
			else box.style.textIndent = "-40px";
			continue;
		}
		let span = null;
		text.split("\n").forEach((line, i) => {
			if (i) {
				(span ??= make()).appendChild(document.createElement("br"));
				start = true;
				span = null;
			}
			if (line) (span ??= make()).appendChild(document.createTextNode(line));
		});
	}
	if (markerIndent) el.style.textIndent = markerIndent;
	el.replaceChildren(content);
	return true;
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/assets.js
function releaseAssets(assets) {
	for (const card of assets?.values() ?? []) if (card.objectURL) URL.revokeObjectURL(card.objectURL);
}
function devFirst() {
	if (!document.querySelector("meta[name=\"exact-dev-generation\"]")) return null;
	const slot = globalThis.exactDevFirst ??= {};
	return new Promise((resolve) => {
		const timer = setTimeout(() => resolve(null), 5e3);
		const ask = () => {
			clearTimeout(timer);
			slot.provide().then(resolve, () => resolve(null));
		};
		if (slot.provide) ask();
		else slot.ready = ask;
	});
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/requests.js
function deferredFulfill(fulfill, inflight) {
	return (...args) => {
		const p = Promise.resolve().then(() => fulfill(...args));
		inflight.add(p);
		p.finally(() => inflight.delete(p));
	};
}
const refusal = (op, incarnation) => [
	incarnation,
	op.ticket,
	2,
	0,
	"",
	new TextEncoder().encode(op.message)
];
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/selection.js
const selectedTexts = new Map();
const plainAtoms = (e) => e.hasAttribute("data-atoms") && e.getAttribute("markup") !== "markdown";
const atomSource = (e) => e?.dataset?.atomSource;
function textSource(e, literal = plainAtoms(e)) {
	if (literal && atomSource(e) !== void 0) return atomSource(e);
	return e.nodeType === Node.TEXT_NODE ? e.data : e.nodeName === "BR" ? "\n" : [...e.childNodes].map((n) => textSource(n, literal)).join("");
}
function textPosition(e, offset, end = false) {
	const literal = plainAtoms(e);
	const walker = document.createTreeWalker(e, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, literal ? { acceptNode: (n) => atomSource(n.parentElement) === void 0 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT } : null);
	for (let n = walker.nextNode(); n; n = walker.nextNode()) if (n.nodeType === Node.TEXT_NODE) {
		if (offset <= n.length) return [n, offset];
		offset -= n.length;
	} else if (literal && atomSource(n) !== void 0) {
		const length = Number(n.dataset.atomEnd) - Number(n.dataset.atomStart);
		if (offset <= length) {
			const i = [...n.parentNode.childNodes].indexOf(n);
			return [n.parentNode, i + Number(offset === length || end && offset > 0)];
		}
		offset -= length;
	} else if (n.nodeName === "BR") {
		const i = [...n.parentNode.childNodes].indexOf(n);
		if (offset <= 1) return [n.parentNode, i + offset];
		offset--;
	}
	return [e, e.childNodes.length];
}
function selectionRects(e, a, b) {
	if (a === b) return [];
	const range = document.createRange();
	range.setStart(...textPosition(e, a));
	range.setEnd(...textPosition(e, b, true));
	return [...range.getClientRects()].map((r) => [
		r.x,
		r.y,
		r.width,
		r.height,
		false,
		false
	]);
}
function selectionChanged() {
	const s = getSelection(), r = s.rangeCount && !s.isCollapsed ? s.getRangeAt(0) : null;
	for (const [e, h] of selectedTexts) {
		if (!e.isConnected) {
			selectedTexts.delete(e);
			continue;
		}
		const literal = plainAtoms(e);
		const at = (n, o, end) => {
			const pill = literal && (n.nodeType === Node.ELEMENT_NODE ? n : n.parentElement)?.closest("[data-exact-atom]");
			if (pill && e.contains(pill)) {
				const after = n === pill ? o === pill.childNodes.length || o > 0 && end : end;
				return Number(after ? pill.dataset.atomEnd : pill.dataset.atomStart);
			}
			const p = document.createRange();
			p.selectNodeContents(e);
			const c = p.comparePoint(n, o);
			if (!c) p.setEnd(n, o);
			return c < 0 ? 0 : textSource(p.cloneContents(), literal).length;
		};
		let a = 0, b = 0;
		if (r?.intersectsNode(e)) {
			a = at(r.startContainer, r.startOffset, false);
			b = at(r.endContainer, r.endOffset, true);
		}
		if (a === b) a = b = 0;
		if (h.a !== a || h.b !== b) {
			h.a = a;
			h.b = b;
			h.report(textSource(e).slice(a, b), a, b, selectionRects(e, a, b));
		}
	}
	if (!selectedTexts.size) document.removeEventListener("selectionchange", selectionChanged);
}
function onSelection(e, report) {
	const held = {
		report,
		a: 0,
		b: 0
	};
	selectedTexts.set(e, held);
	document.addEventListener("selectionchange", selectionChanged);
	return () => {
		if (selectedTexts.get(e) === held) selectedTexts.delete(e);
		if (!selectedTexts.size) document.removeEventListener("selectionchange", selectionChanged);
	};
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/controls.js
const VALUED = new Set([
	"range",
	"date",
	"time",
	"datetime-local"
]);
const isSelect = (el) => typeof HTMLSelectElement !== "undefined" && el instanceof HTMLSelectElement;
const isInput = (el) => typeof HTMLInputElement !== "undefined" && el instanceof HTMLInputElement;
const isOption = (el) => typeof HTMLOptionElement !== "undefined" && el instanceof HTMLOptionElement;
const isTextArea = (el) => typeof HTMLTextAreaElement !== "undefined" && el instanceof HTMLTextAreaElement;
const valuedControl = (el) => isSelect(el) || isInput(el) && VALUED.has(el.type);
function settleValue(el, acted = false) {
	const c = isOption(el) ? el.parentElement : el;
	if (acted) return;
	if (c && valuedControl(c) && c.exactValue !== void 0 && c.value !== c.exactValue) c.value = c.exactValue;
}
const typedControl = (el) => valuedControl(el) || isInput(el) && (el.type === "checkbox" || el.type === "radio");
const textField = (el) => isTextArea(el) ? el.getAttribute("markup") !== "markdown" && el.getAttribute("data-atoms") === null : isInput(el) && !typedControl(el) && el.type !== "file";
const sourceField = (el) => !!el?.exactMarkup || isTextArea(el) || textField(el);
const editMenu = (target) => {
	const f = target.closest("input,textarea,[contenteditable]");
	return !!f && (!isInput(f) || textField(f));
};
const fieldSelection = (el) => {
	const end = el.value.length;
	return `${el.selectionStart ?? end},${el.selectionEnd ?? end},${el.selectionDirection ?? "none"},`;
};
function settleRadios(el, bound) {
	const group = el.name ? [...document.querySelectorAll("input[type=\"radio\"]")].filter((r) => r.name === el.name) : [el];
	for (const r of group) if (bound(r) === false && r.checked) r.checked = false;
	for (const r of group) if (bound(r) === true && !r.checked) r.checked = true;
}
function fieldText(el, text) {
	if (el.localName === "textarea" || el.exactMarkup) return text.replace(/\r\n?/g, "\n");
	if (el.localName === "input" && /^(text|search|password|url|tel|email)$/.test(el.type)) {
		text = text.replace(/[\r\n]/g, "");
		if (el.type === "url" || el.type === "email") return text.replace(/^[\t\f ]+|[\t\f ]+$/g, "");
	}
	return text;
}
function replaceFieldText(el, value, filtered = true) {
	const markup = el.exactMarkup ?? el.$markup;
	if (markup) return markup.setValue(value, filtered);
	const old = el.value;
	if (el.ownerDocument?.activeElement !== el || !filtered && old === "" || el.localName !== "textarea" && !(el.localName === "input" && /^(text|search|password|tel|url)$/.test(el.type))) {
		el.value = value;
		return;
	}
	const start = el.selectionStart, end = el.selectionEnd;
	let prefix = 0, suffix = 0;
	const limit = Math.min(old.length, value.length);
	while (prefix < limit && old[prefix] === value[prefix]) prefix++;
	while (suffix < limit - prefix && old[old.length - suffix - 1] === value[value.length - suffix - 1]) suffix++;
	const oldEnd = old.length - suffix, newEnd = value.length - suffix;
	const carry = (p) => p <= prefix ? p : p < oldEnd ? filtered ? Math.min(p, newEnd) : newEnd : newEnd + p - oldEnd;
	const direction = el.selectionDirection;
	el.setRangeText(value.slice(prefix, newEnd), prefix, oldEnd, "preserve");
	el.setSelectionRange(carry(start), carry(end), direction);
}
function setFieldSelection(el, args, log) {
	const [id, start, end, direction] = args ?? [];
	if (!el) return log(`setSelectionRange "${id}" refused: no live node with that id`);
	if (el.matches("[data-exact-text], [data-exact-text] *")) {
		const size = textSource(el).length, clamp = (n) => Math.min(size, Number(n) >>> 0), b = clamp(end), a = Math.min(clamp(start), b);
		const [an, ao] = textPosition(el, a), [bn, bo] = a === b ? [an, ao] : textPosition(el, b, true);
		getSelection().setBaseAndExtent(...direction === "backward" ? [
			bn,
			bo,
			an,
			ao
		] : [
			an,
			ao,
			bn,
			bo
		]);
		return;
	}
	if (typeof el.setSelectionRange !== "function") return log(`setSelectionRange "${id}" refused: not a text field or text`);
	try {
		el.setSelectionRange(start, end, direction);
	} catch (error) {
		log(`setSelectionRange "${id}" refused: ${el.exactMarkup ? error.message : `an input type=${el.type} has no text selection`}`);
	}
}
function setFieldRangeText(el, args, log) {
	const [id, text, ...range] = args;
	if (!el) return log(`setRangeText "${id}" refused: no live node with that id`);
	if (typeof el.setRangeText !== "function") return log(`setRangeText "${id}" refused: not a text field`);
	try {
		el.setRangeText(text, ...range);
	} catch (error) {
		return log(`setRangeText "${id}" refused: ${el.exactMarkup ? error.message : error.name}`);
	}
	if (!el.exactMarkup) el.dispatchEvent(new InputEvent("input", {
		inputType: "insertReplacementText",
		data: text,
		bubbles: true
	}));
}
function inputPayload(el, e) {
	return `${e.inputType ?? ""},${+e.cancelable},${+!!e.isComposing},${e.data == null ? -1 : new TextEncoder().encode(e.data).length},${e.data ?? ""}${fieldSelection(el)}${el.value}`;
}
function controlEvent(el, kind, on, dispatch) {
	if (kind === "select" || kind === "selectionchange") {
		(kind === "select" ? textField : sourceField)(el) && on(kind, () => dispatch(kind === "select" ? 42 : 52, fieldSelection(el) + el.value));
		return;
	}
	if (kind === "beforeinput") return on(kind, (e) => dispatch(53, inputPayload(el, e), e));
	if (el.type === "checkbox") return on(kind, () => {
		dispatch(kind === "change" ? 24 : 25, String(el.checked));
		if (el.exactChecked !== void 0 && el.checked !== el.exactChecked) el.checked = el.exactChecked;
	});
	if (el.type === "radio") return on(kind, () => {
		dispatch(kind === "change" ? 1 : 23, el.value);
		settleRadios(el, (r) => r.exactChecked);
	});
	if (kind === "change") return on("change", () => {
		const field = textField(el) || el.exactMarkup?.plainAtoms || isTextArea(el) && el.hasAttribute("data-atoms") && el.getAttribute("markup") !== "markdown";
		dispatch(field ? 41 : 1, (field ? fieldSelection(el) : "") + el.value);
		settleValue(el, true);
	});
	on("input", (e) => {
		const value = el.value;
		if (el.getAttribute("emojiPicker") === "true") {
			if (e.isComposing) return;
			el.value = "";
			if ([...new Intl.Segmenter(void 0, { granularity: "grapheme" }).segment(value)].length !== 1 || !(/\p{Emoji_Presentation}/u.test(value) || /[\uFE0F\u20E3]/u.test(value) && /\p{Emoji}/u.test(value))) return;
			dispatch(23, value);
			return;
		}
		dispatch(sourceField(el) ? 54 : 23, sourceField(el) ? inputPayload(el, e) : value);
		settleValue(el, true);
	});
}
function compositionSession(e, { has, live, deliver, release }) {
	const compInput = (ev) => /composition/i.test(ev.inputType ?? "");
	const target = () => e._exactEditor ?? e;
	const active = () => e.ownerDocument?.activeElement === target();
	const isLocked = (x) => !!(x.disabled || x.readOnly || x.hasAttribute?.("disabled") || x.hasAttribute?.("readonly"));
	const locked = () => isLocked(e) || target() !== e && isLocked(target());
	const afterInput = (ev) => {
		if (s.pending && compInput(ev)) {
			s.text = e.value;
			if (!/^delete/i.test(ev.inputType)) flush();
		}
	};
	const clear = () => {
		s.pending = false;
		clearTimeout(s.timer);
		e.removeEventListener("input", afterInput);
	};
	const flush = () => {
		if (s.pending) {
			clear();
			deliver("compositionend", s.text);
		}
	};
	const close = () => {
		if (s.pending) flush();
		else if (s.open) {
			const value = s.heard ?? e.value;
			s.open = s.pre = false;
			s.shut = true;
			s.heard = void 0;
			deliver("compositionend", value);
		}
	};
	const s = {
		open: false,
		pre: active(),
		shut: false,
		pending: false,
		text: "",
		timer: 0,
		blurs: 0,
		heard: void 0,
		clear,
		close
	};
	e.addEventListener("compositionstart", () => {
		const b = s.blurs, focused = active();
		close();
		s.pre = s.shut = false;
		if (!live() || s.blurs !== b || focused && !active() || locked() || !has("compositionstart") && !has("compositionend")) return;
		s.open = true;
		deliver("compositionstart", e.value);
		if (locked()) close();
		if (!s.open) {
			s.shut = true;
			release();
		}
	});
	e.addEventListener("compositionend", () => {
		s.shut = false;
		if (!s.open && !s.pre) return;
		s.open = s.pre = false;
		if (!has("compositionend") || !live()) return;
		s.pending = true;
		s.text = e.value;
		s.timer = setTimeout(flush, 0);
		e.addEventListener("input", afterInput);
	}, true);
	e.addEventListener("beforeinput", (ev) => {
		if (!compInput(ev)) {
			if (s.pending) flush();
			else if (!ev.isComposing) {
				s.pre = false;
				close();
				s.shut = false;
			}
		}
	}, true);
	e.addEventListener("input", (ev) => {
		if (s.pending) compInput(ev) ? s.text = e.value : flush();
		else if (!ev.isComposing) s.shut = false;
		else if (!s.shut && (has("compositionstart") || has("compositionend"))) s.open = true;
	}, true);
	e.addEventListener("focus", () => {
		s.shut = false;
	}, true);
	e.addEventListener("keydown", flush, true);
	e.addEventListener("change", (ev) => {
		if (s.pending) flush();
		else if (s.open && ev.isTrusted && !active()) close();
	}, true);
	e.addEventListener("blur", () => {
		s.blurs++;
		s.pre = false;
		close();
	}, true);
	return s;
}
let cancelledClick = null;
function suppressPointerClick(id) {
	if (cancelledClick === null) {
		const clear = () => {
			cancelledClick = null;
			window.removeEventListener("click", click, true);
			window.removeEventListener("pointerdown", down, true);
		};
		const down = (e) => {
			if (e.pointerId === cancelledClick) clear();
		};
		const click = (e) => {
			if (!e.isTrusted || !(e.pointerId === cancelledClick || e.pointerId == null && e.detail > 0)) return;
			clear();
			e.preventDefault();
			e.stopImmediatePropagation();
		};
		window.addEventListener("pointerdown", down, true);
		window.addEventListener("click", click, true);
	}
	cancelledClick = id;
}
const NON_CAPTURE = "input,textarea,select,[contenteditable]";
const INTERACTIVE = "button,a[href],input,select,textarea,summary,label,[data-exact-on~=\"press\"]";
function capturePointer(ev) {
	if (ev.pointerType === "touch" || ev.pointerId === void 0 || ev.exactPointerCap !== void 0) return;
	const cap = ev.target instanceof Element ? ev.target : ev.target?.parentElement;
	if (!cap?.setPointerCapture || cap.closest?.(NON_CAPTURE)) return;
	try {
		cap.setPointerCapture(ev.pointerId);
		ev.exactPointerCap = cap;
	} catch {}
}
function recapturePointer(ev, start, holder) {
	const cap = start.exactPointerCap;
	if (!cap || cap.isConnected || !holder?.isConnected || !holder.setPointerCapture) return;
	try {
		holder.setPointerCapture(ev.pointerId);
		start.exactPointerCap = holder;
	} catch {}
}
function holdsPointerCapture(start, id) {
	return !start.exactPan && Boolean(start.exactPointerCap?.hasPointerCapture?.(id));
}
function releaseCapturedPointer(start, id) {
	const cap = !start.exactPan && start.exactPointerCap;
	if (cap?.hasPointerCapture?.(id)) try {
		cap.releasePointerCapture(id);
	} catch {}
}
function reconcileCapturedClick(ev, start) {
	if (ev.exactPointerClickChecked || ev.button !== 0 || start.exactPan) return;
	ev.exactPointerClickChecked = true;
	const cap = start.exactPointerCap;
	if (!cap?.hasPointerCapture?.(ev.pointerId)) return;
	const root = cap.getRootNode?.();
	const hit = (root?.elementFromPoint ? root : document).elementFromPoint?.(ev.clientX, ev.clientY);
	if (!hit || hit.localName === "iframe") return suppressPointerClick(ev.pointerId);
	const down = start.target instanceof Element ? start.target : cap;
	if (!down.isConnected) return suppressPointerClick(ev.pointerId);
	if (cap === down && down.contains(hit)) return;
	let common = down.parentElement;
	while (common && !common.contains(hit)) common = common.parentElement;
	if (!common || common === document.documentElement || common === document.body || common.id === "exact-root") return suppressPointerClick(ev.pointerId);
	for (let n = down; n && n !== common; n = n.parentElement) if (n.matches?.(INTERACTIVE) || n.exactHandlers?.includes?.("press")) return suppressPointerClick(ev.pointerId);
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/focus.js
const inputClicks = new WeakSet();
const isInputClick = (event) => inputClicks.has(event);
const pressPointerType = (event) => [
	"mouse",
	"pen",
	"touch"
].includes(event.pointerType) ? event.pointerType : "";
const replayedPresses = new WeakMap();
const pressSample = (event) => replayedPresses.get(event) ?? event;
function dispatchPressCopy(target, copy, sample) {
	replayedPresses.set(copy, sample);
	try {
		target.dispatchEvent(copy);
	} finally {
		replayedPresses.delete(copy);
	}
}
let focusStateKey;
let dom;
const focusKey = () => focusStateKey ??= Symbol.for("exact.focusPreventScroll");
const MAX_FOCUS_DEPTH = 64;
const MAX_ANCESTOR_DEPTH = 1024;
const propGetter = (proto, name) => proto ? Object.getOwnPropertyDescriptor(proto, name)?.get ?? null : null;
const focusDom = () => dom ??= {
	matches: typeof Element === "function" ? Element.prototype.matches : null,
	clientRects: typeof Element === "function" ? Element.prototype.getClientRects : null,
	focus: typeof HTMLElement === "function" ? HTMLElement.prototype.focus : null,
	blur: typeof HTMLElement === "function" ? HTMLElement.prototype.blur : null,
	ownerDoc: typeof Node === "function" ? propGetter(Node.prototype, "ownerDocument") : null,
	connected: typeof Node === "function" ? propGetter(Node.prototype, "isConnected") : null,
	parent: typeof Node === "function" ? propGetter(Node.prototype, "parentNode") : null,
	nodeType: typeof Node === "function" ? propGetter(Node.prototype, "nodeType") : null,
	localName: typeof Element === "function" ? propGetter(Element.prototype, "localName") : null,
	shadowRoot: typeof Element === "function" ? propGetter(Element.prototype, "shadowRoot") : null,
	id: typeof Element === "function" ? propGetter(Element.prototype, "id") : null,
	getAttribute: typeof Element === "function" ? Element.prototype.getAttribute : null
};
function readNode(getter, obj, prop) {
	if (!obj) return void 0;
	if (getter) try {
		return getter.call(obj);
	} catch {}
	return obj[prop];
}
const ownerDocOf = (node) => readNode(focusDom().ownerDoc, node, "ownerDocument") ?? null;
const isConnectedOf = (node) => Boolean(readNode(focusDom().connected, node, "isConnected"));
const parentNodeOf = (node) => readNode(focusDom().parent, node, "parentNode") ?? null;
const nodeTypeOf = (node) => readNode(focusDom().nodeType, node, "nodeType");
const localNameOf = (el) => {
	const name = readNode(focusDom().localName, el, "localName");
	return typeof name === "string" ? name : "";
};
const shadowRootOf = (el) => readNode(focusDom().shadowRoot, el, "shadowRoot") ?? null;
const idOf = (el) => {
	let exact = null;
	if (el) {
		const getAttr = focusDom().getAttribute;
		if (getAttr) try {
			exact = getAttr.call(el, "data-exact-id");
		} catch {}
		else if (typeof el.getAttribute === "function") exact = el.getAttribute("data-exact-id");
	}
	if (typeof exact === "string" && exact) return exact;
	const id = readNode(focusDom().id, el, "id");
	return typeof id === "string" ? id : "";
};
function matchesSelector(el, selector) {
	if (!el) return false;
	const fn = focusDom().matches;
	if (fn) try {
		return fn.call(el, selector);
	} catch {}
	return typeof el.matches === "function" && el.matches(selector);
}
function clientRectsLength(el) {
	if (!el) return 0;
	const fn = focusDom().clientRects;
	if (fn) try {
		return fn.call(el).length;
	} catch {}
	return typeof el.getClientRects === "function" ? el.getClientRects().length : 0;
}
function invokeFocus(el, options) {
	if (typeof el.focus === "function") el.focus(options);
	else focusDom().focus?.call(el, options);
}
function invokeBlur(el) {
	if (typeof el.blur === "function") el.blur();
	else focusDom().blur?.call(el);
}
function scheduleTask(doc, fn) {
	const Channel = doc.defaultView?.MessageChannel ?? globalThis.MessageChannel;
	if (typeof Channel === "function") {
		const { port1, port2 } = new Channel();
		port1.onmessage = () => {
			port1.close();
			port2.close();
			fn();
		};
		port1.unref?.();
		port2.unref?.();
		port2.postMessage(null);
	} else setTimeout(fn, 0);
}
function pushOutgoingEvent(entry, event) {
	if (!event) return;
	entry.outgoingEvents = entry.outgoingEvents.filter((item) => item.eventPhase);
	if (entry.outgoingEvents.length < MAX_FOCUS_DEPTH) entry.outgoingEvents.push(event);
}
function addComposedOrigins(entry, target, event) {
	entry.origins ??= new Set();
	entry.origins.add(target);
	const path = event?.composedPath?.();
	if (!path) return;
	for (let i = 0; i < path.length && i < MAX_ANCESTOR_DEPTH; i++) {
		const node = path[i];
		if (node === target) break;
		if (nodeTypeOf(node) === 1) entry.origins.add(node);
	}
}
function collectOrigins(active) {
	const origins = new Set();
	const originTypes = new Map();
	for (let node = active, depth = 0; node && depth < MAX_ANCESTOR_DEPTH; depth++) {
		origins.add(node);
		if (localNameOf(node) === "input" && typeof node.type === "string") originTypes.set(node, node.type);
		node = shadowRootOf(node)?.activeElement ?? null;
	}
	return {
		origins,
		originTypes
	};
}
function collectFrames(start) {
	const frames = [];
	let frameTarget = null, frameWin = null, frameDoc = null;
	let cur = start;
	for (let depth = 0; cur && depth < MAX_FOCUS_DEPTH; depth++) if (localNameOf(cur) === "iframe") {
		frameTarget = null;
		frameWin = null;
		frameDoc = null;
		let childDoc = null, childWin = null;
		try {
			childDoc = cur.contentDocument;
			childWin = cur.contentWindow;
		} catch {
			break;
		}
		if (!childDoc || !childWin || typeof childWin.addEventListener !== "function") break;
		frames.push(childWin);
		const hasFocus = childDoc.hasFocus?.() === true;
		if (hasFocus) {
			frameWin = childWin;
			frameDoc = childDoc;
		}
		const inner = childDoc.activeElement;
		if (!inner || inner === childDoc.body || inner === childDoc.documentElement) break;
		if (hasFocus && localNameOf(inner) !== "iframe") frameTarget = inner;
		cur = inner;
	} else cur = shadowRootOf(cur)?.activeElement ?? null;
	return {
		frames,
		frameTarget,
		frameWin,
		frameDoc
	};
}
const isDispatchingOutgoing = (entry) => entry.outgoingEvents.some((event) => event.eventPhase) || entry.frameTarget !== null && !entry.frameLeft || entry.frameWin !== null && !entry.frameWinLeft;
const inOutgoingPhase = (entry) => isDispatchingOutgoing(entry) || entry.origins !== null && !entry.blurred;
function originLostInternalTarget(entry) {
	if (!entry.blurred || !entry.origins) return false;
	for (const node of entry.origins) {
		if (!isConnectedOf(node)) return true;
		const prevType = entry.originTypes?.get(node);
		if (prevType !== void 0 && node.type !== prevType) return true;
	}
	return false;
}
function matchesOrigin(state, entry, relatedTarget) {
	if (!entry.origins) return relatedTarget === null || entry.active === state.doc.documentElement && relatedTarget === entry.active;
	if (relatedTarget !== null) {
		if (entry.origins.has(relatedTarget)) return true;
		return entry.blurred !== null && ownerDocOf(relatedTarget) === state.doc && (!isConnectedOf(relatedTarget) || entry.blurTarget === entry.el);
	}
	return originLostInternalTarget(entry);
}
function reconcileFramesOnWindowFocus(state) {
	for (const other of state.pending) {
		if (other.frameWin !== null) other.frameWinLeft = true;
		if (other.frameTarget !== null && other.frameDoc && !other.frameDoc.hasFocus?.() && other.frameDoc.activeElement !== other.frameTarget) other.frameLeft = true;
	}
}
function pendingForEvent(state, el, relatedTarget) {
	for (let i = state.pending.length - 1; i >= 0; i--) {
		const entry = state.pending[i];
		if (entry.el !== el) continue;
		if (isDispatchingOutgoing(entry)) continue;
		if (matchesOrigin(state, entry, relatedTarget)) return entry;
	}
	return null;
}
function flushAfterFocus(state, el) {
	if (!state.afterFocus.length) return;
	const run = [];
	state.afterFocus = state.afterFocus.filter((item) => {
		if (el && item.el !== el) return true;
		run.push(item.fn);
		return false;
	});
	for (const fn of run) fn();
}
const focused = (state) => state.focused?.el.deref() ?? null;
function stopWatching(state) {
	state.observer?.disconnect();
	state.chain = null;
}
function recordsDetached(state, records) {
	const chain = state.chain;
	if (!chain) return false;
	for (const record of records) for (const node of record.removedNodes) if (chain.has(node)) return true;
	return false;
}
function watchAncestors(state, el) {
	stopWatching(state);
	if (!el || !isConnectedOf(el) || !state.Observer) return;
	state.observer ??= new state.Observer((records) => handleDetached(state, records));
	const chain = new Set();
	for (let node = el, depth = 0; node && depth < MAX_ANCESTOR_DEPTH; depth++) {
		const parent = parentNodeOf(node);
		if (parent) {
			chain.add(node);
			state.observer.observe(parent, { childList: true });
			node = parent;
		} else if (node.host) node = node.host;
		else break;
	}
	state.chain = chain.size ? chain : null;
}
function handleDetached(state, records, refocusing = false) {
	if (!records.length || !recordsDetached(state, records)) return;
	const el = focused(state);
	if (!refocusing && el && isConnectedOf(el) && state.doc.activeElement === el) {
		watchAncestors(state, el);
		return;
	}
	setFocused(state, null);
}
function flushDetached(state, refocusing = false) {
	if (!state.observer || !state.chain) return;
	handleDetached(state, state.observer.takeRecords(), refocusing);
}
function setFocused(state, el, prevent = false) {
	stopWatching(state);
	state.focused = el ? {
		el: new WeakRef(el),
		prevent,
		windowBlurred: false,
		blurSeq: 0
	} : null;
	if (el && prevent) watchAncestors(state, el);
}
function markUnseenBlur(state, target, timeStamp) {
	const prev = state.unseen.get(target);
	if (prev === void 0 && state.unseen.size >= MAX_FOCUS_DEPTH) return;
	const at = typeof timeStamp === "number" ? timeStamp : 0;
	state.unseen.set(target, prev === void 0 ? at : Math.max(prev, at));
	if (!state.unseenScheduled) {
		state.unseenScheduled = true;
		scheduleTask(state.doc, () => {
			state.unseenScheduled = false;
			state.unseen.clear();
		});
	}
}
function focusState(doc) {
	let state = doc[focusKey()];
	if (state) return state;
	const Observer = doc.defaultView?.MutationObserver ?? globalThis.MutationObserver ?? null;
	const init = doc.activeElement;
	state = {
		doc,
		focused: null,
		initialActive: init && (init !== doc.body && init !== doc.documentElement || matchesSelector(init, ":focus")) ? new WeakRef(init) : null,
		chain: null,
		observer: null,
		Observer,
		pending: [],
		calls: [],
		afterFocus: [],
		unseen: new Map(),
		unseenScheduled: false,
		focusSeq: 0
	};
	const blurRoot = typeof doc.defaultView?.addEventListener === "function" ? doc.defaultView : doc;
	const noteOutgoing = (target, event) => {
		const isBlur = event.type === "blur";
		const related = event.relatedTarget ?? null;
		for (const other of state.pending) if (other.blurred === target) {
			pushOutgoingEvent(other, event);
			addComposedOrigins(other, target, event);
		} else if (!other.blurred && (other.origins?.has(target) || !other.origins && other.active === target)) {
			other.blurred = target;
			if (isBlur) other.blurTarget = related;
			pushOutgoingEvent(other, event);
			addComposedOrigins(other, target, event);
		} else if (!isBlur && other.blurred !== null && related === other.el && other.blurTarget === other.el) {
			pushOutgoingEvent(other, event);
			addComposedOrigins(other, target, event);
		} else if (isBlur && other.blurred !== null && target !== other.el) other.blurTarget = null;
	};
	blurRoot.addEventListener("focus", (event) => {
		if (!event.isTrusted) return;
		const target = event.target;
		if (doc.defaultView && target === doc.defaultView) {
			reconcileFramesOnWindowFocus(state);
			const cur = focused(state);
			if (cur && doc.activeElement !== cur) setFocused(state, null);
			else if (state.focused?.windowBlurred) {
				const snap = state.focused;
				const seq = snap.blurSeq;
				scheduleTask(doc, () => {
					if (state.focused === snap && snap.blurSeq === seq) snap.windowBlurred = false;
				});
			}
			return;
		}
		flushDetached(state, doc.activeElement === target && focused(state) === target);
		if (doc.activeElement !== target) return;
		state.initialActive = null;
		state.pending = state.pending.filter((other) => other.blurred !== target && !other.origins?.has(target));
		for (const other of state.pending) if (other.el !== target) other.blurTarget = null;
		const entry = pendingForEvent(state, target, event.relatedTarget ?? null);
		if (!entry && focused(state) === target) {
			if (state.focused.windowBlurred && event.relatedTarget === null && doc.hasFocus?.() !== false) {
				state.focused.windowBlurred = false;
				return;
			}
			const superseded = state.calls.some((call) => call.el === target && state.focusSeq > call.seq && !isDispatchingOutgoing(call.entry));
			const unseenAt = state.unseen.get(target);
			const unseenStale = unseenAt !== void 0 && (typeof event.timeStamp === "number" ? event.timeStamp : 0) <= unseenAt;
			if (superseded || unseenStale) {
				if (unseenStale) state.unseen.delete(target);
				return;
			}
		}
		state.focusSeq++;
		if (entry) entry.matchedSeq = state.focusSeq;
		setFocused(state, target, entry?.prevent === true);
		state.pending = state.pending.filter((other) => other !== entry && (other.el !== target || inOutgoingPhase(other)));
		flushAfterFocus(state, target);
	}, true);
	blurRoot.addEventListener("blur", (event) => {
		if (!event.isTrusted) return;
		const prev = focused(state);
		flushDetached(state);
		const target = event.target;
		if (doc.defaultView && target === doc.defaultView) {
			if (focused(state) !== null && doc.activeElement === focused(state)) {
				state.focused.windowBlurred = true;
				state.focused.blurSeq++;
			}
			return;
		}
		if (target === doc || doc.activeElement === target) return;
		if (prev === target && (focused(state) === target || !isConnectedOf(target))) {
			if (focused(state) === target) setFocused(state, null);
		} else if (state.initialActive?.deref() === target) state.initialActive = null;
		else if (nodeTypeOf(target) === 1) markUnseenBlur(state, target, event.timeStamp);
		state.pending = state.pending.filter((other) => other.el !== target || inOutgoingPhase(other));
		noteOutgoing(target, event);
	}, true);
	blurRoot.addEventListener("focusout", (event) => {
		if (!event.isTrusted) return;
		const target = event.target;
		if (target === doc.defaultView || target === doc) return;
		if (focused(state) === target && doc.activeElement !== target) setFocused(state, null);
		noteOutgoing(target, event);
	}, true);
	return doc[focusKey()] = state;
}
function focusNode(el, options) {
	if (!el) return;
	const doc = ownerDocOf(el), prevent = options?.preventScroll === true;
	if (!doc || doc.activeElement === el) {
		invokeFocus(el, options);
		return;
	}
	const state = doc[focusKey()] ?? (prevent ? focusState(doc) : null);
	if (!state || state.pending.length >= MAX_FOCUS_DEPTH || state.calls.length >= MAX_FOCUS_DEPTH) {
		invokeFocus(el, options);
		return;
	}
	flushDetached(state);
	if (focused(state) && doc.activeElement !== focused(state)) setFocused(state, null);
	const active = doc.activeElement;
	const candidate = active && active !== doc.body ? active : null;
	const { frames, frameTarget, frameWin, frameDoc } = candidate && candidate !== doc.documentElement ? collectFrames(candidate) : {
		frames: [],
		frameTarget: null,
		frameWin: null,
		frameDoc: null
	};
	const { origins, originTypes } = active && (matchesSelector(active, ":focus") && frameTarget === null || localNameOf(active) === "iframe" && frameTarget === null && !state.pending.length && matchesSelector(active, ":focus-within")) ? collectOrigins(active) : {
		origins: null,
		originTypes: null
	};
	const entry = {
		el,
		prevent,
		active: candidate,
		origins,
		originTypes,
		blurred: null,
		blurTarget: null,
		outgoingEvents: [],
		frameTarget,
		frameLeft: false,
		frameWin,
		frameDoc,
		frameWinLeft: false,
		matchedSeq: null
	};
	const cleanups = [];
	for (const win of frames) {
		const onFrameBlur = (event) => {
			if (!event.isTrusted) return;
			pushOutgoingEvent(entry, event);
			if (event.target === entry.frameTarget) entry.frameLeft = true;
			if (event.target === entry.frameWin) entry.frameWinLeft = true;
			if (entry.matchedSeq !== null && entry.matchedSeq === state.focusSeq && doc.activeElement === entry.el && focused(state) === entry.el) setFocused(state, entry.el, false);
		};
		win.addEventListener("blur", onFrameBlur, true);
		win.addEventListener("focusout", onFrameBlur, true);
		cleanups.push(() => {
			win.removeEventListener("blur", onFrameBlur, true);
			win.removeEventListener("focusout", onFrameBlur, true);
		});
	}
	const focusSeqBefore = state.focusSeq;
	const call = {
		el,
		entry,
		seq: focusSeqBefore
	};
	state.calls.push(call);
	state.pending.push(entry);
	try {
		invokeFocus(el, options);
	} finally {
		for (const off of cleanups) off();
		const callAt = state.calls.lastIndexOf(call);
		if (callAt >= 0) state.calls.splice(callAt, 1);
		const at = state.pending.lastIndexOf(entry);
		if (at >= 0) state.pending.splice(at, 1);
		if (state.focusSeq === focusSeqBefore && doc.activeElement === el) {
			state.focusSeq++;
			setFocused(state, el, prevent);
		}
		flushAfterFocus(state, state.pending.length ? el : null);
	}
}
function deferFocusReplace(el, fn) {
	const doc = ownerDocOf(el), state = doc?.[focusKey()];
	if (!state || !state.pending.length) return false;
	flushDetached(state);
	if (doc.activeElement !== el || focused(state) === el) return false;
	if (!state.pending.some((entry) => entry.el === el)) return false;
	if (!state.afterFocus.some((item) => item.el === el && item.fn === fn) && state.afterFocus.length < MAX_FOCUS_DEPTH) state.afterFocus.push({
		el,
		fn
	});
	return true;
}
function blurNode(id) {
	const active = document.activeElement;
	if (active && active !== document.body && (id == null || idOf(active) === id)) invokeBlur(active);
}
function focusPreventedScroll(el) {
	if (!el) return false;
	const doc = ownerDocOf(el), state = doc?.[focusKey()];
	if (!state) return false;
	flushDetached(state);
	return doc.activeElement === el && focused(state) === el && state.focused.prevent;
}
function invokeClick(target) {
	if (typeof target.click === "function") return target.click();
	target.dispatchEvent(new MouseEvent("click", {
		bubbles: true,
		cancelable: true,
		composed: true
	}));
}
function clickFromInput(target, trusted, sample) {
	if (!trusted) {
		if (!sample) return invokeClick(target);
		let copy;
		const remember = (event) => {
			copy = event;
			replayedPresses.set(copy, sample);
		};
		target.addEventListener("click", remember, {
			capture: true,
			once: true
		});
		try {
			return invokeClick(target);
		} finally {
			target.removeEventListener("click", remember, true);
			if (copy) replayedPresses.delete(copy);
		}
	}
	if (target.matches(":disabled")) return invokeClick(target);
	const click = new PointerEvent("click", {
		bubbles: true,
		cancelable: true,
		composed: true,
		pointerId: -1
	});
	inputClicks.add(click);
	try {
		if (sample) dispatchPressCopy(target, click, sample);
		else target.dispatchEvent(click);
	} finally {
		inputClicks.delete(click);
	}
}
function focusController({ ready, elements, inert, removed = (el) => !el.isConnected }) {
	const processed = new WeakSet(), outgoing = new WeakMap();
	let pointerTarget = null, restarting = false;
	const autofocus = () => {
		if (restarting || !ready()) return;
		for (const el of elements()) {
			if (processed.has(el) || !el.exactAutofocus || !el.getClientRects().length || inert(el) || el.matches(":disabled") || getComputedStyle(el).visibility !== "visible") continue;
			processed.add(el);
			const active = document.activeElement;
			if (active && active !== document.body && active !== pointerTarget && !(active.matches("[data-gpu-input]") && active.contains(el))) return;
			el.setAttribute("autofocus", "");
			el.focus();
			return;
		}
	};
	const keep = (tree, id) => {
		const nodes = new Map(tree.nodes?.map((n) => [n.id, n])), path = [];
		for (let n = nodes.get(id); n; n = nodes.get(n.parent)) path.unshift((n.parent == null ? tree.roots : nodes.get(n.parent)?.children ?? []).indexOf(n.id));
		return nodes.has(id) && !path.includes(-1) ? {
			path,
			type: nodes.get(id).type
		} : null;
	};
	const restart = (kept, apply, tree, view) => {
		if (kept === void 0) return apply();
		try {
			restarting = true;
			apply();
		} finally {
			restarting = false;
			for (const el of elements()) if (el.exactAutofocus) processed.add(el);
		}
		const t = kept && tree(), nodes = new Map(t?.nodes?.map((n) => [n.id, n]));
		const [, id] = kept?.path.reduce(([ids], i) => [nodes.get(ids?.[i])?.children, ids?.[i]], [t.roots]) ?? [];
		const el = id != null && nodes.get(id)?.type === kept.type ? view(id) : null;
		if (el?.isConnected && el.getClientRects().length && !inert(el) && !el.matches(":disabled")) el.focus({ preventScroll: true });
	};
	return {
		autofocus,
		keep,
		restart,
		detached(el, event) {
			const pending = outgoing.get(event.target);
			if (!pending || pending.event && pending.event !== event) return false;
			pending.event = event;
			const held = pending.path.delete(el);
			if (!pending.path.size) outgoing.delete(event.target);
			return held;
		},
		blur(el, dispatch) {
			const path = [];
			for (let at = el; at; at = at.parentElement) path.push(at);
			dispatch();
			const pending = new Set();
			for (const at of path) {
				if (!removed(at)) break;
				if (at.exactHandlers?.includes("focusout")) pending.add(at);
			}
			if (pending.size) outgoing.set(el, {
				path: pending,
				event: null
			});
		},
		press(event, el, dispatch) {
			event.stopPropagation();
			const canvas = el.closest("[data-gpu-input]");
			const previous = pointerTarget;
			pointerTarget = event.detail > 0 ? el : null;
			try {
				dispatch();
				const removed = !el.isConnected && document.activeElement === document.body;
				if (el instanceof HTMLButtonElement && (pointerTarget && document.activeElement === el || removed) && el.getAttribute("role") !== "slider" && !el.hasAttribute("data-action")) {
					if (canvas?.isConnected) {
						event.preventDefault();
						canvas.focus({ preventScroll: true });
						pointerTarget = canvas;
					}
				}
				autofocus();
			} finally {
				pointerTarget = previous;
			}
		}
	};
}
function runFocusCommands(commands, { root, ready, inertAncestor, log, aim }) {
	for (const { name, args } of commands) {
		if (name === "scrollIntoView") {
			const el = liveById(args?.[0], root);
			if (el) el.scrollIntoView({
				block: args[1] ?? "start",
				inline: args[2] ?? "nearest",
				behavior: args[3] ?? "auto"
			});
			else log(`scrollIntoView "${args?.[0]}" refused: no live node with that id`);
			continue;
		}
		if (name === "blur") {
			if (ready) aim?.(null, args?.length ? args[0] : void 0);
			if (ready) blurNode(args?.length ? args[0] : null);
			continue;
		}
		if (name === "removeAllRanges") {
			getSelection()?.removeAllRanges();
			continue;
		}
		if (name === "setSelectionRange") {
			setFieldSelection(liveById(args?.[0], root), args, log);
			continue;
		}
		if (name === "setRangeText") {
			setFieldRangeText(liveById(args?.[0], root), args, log);
			continue;
		}
		const selectText = name === "selectText";
		const preventScroll = !selectText && args?.length === 2 && args[1] === true;
		if (!ready || typeof args?.[0] !== "string" || args.length !== 1 && (selectText || args.length !== 2 || typeof args[1] !== "boolean")) continue;
		const el = liveById(args[0], root);
		const reason = !el ? "no live node with that id" : !isConnectedOf(el) ? "not mounted" : matchesSelector(el, ":disabled,[disabled]") ? "disabled" : inertAncestor(el) ? "inert ancestor" : !clientRectsLength(el) ? "zero size" : getComputedStyle(el).visibility !== "visible" ? "hidden ancestor" : null;
		if (reason) {
			log(`focus "${args[0]}" refused: ${reason}`);
			continue;
		}
		if (selectText && typeof el.select !== "function") {
			log(`selectText "${args[0]}" refused: not a text editor`);
			continue;
		}
		const focusOptions = preventScroll ? { preventScroll: true } : void 0;
		if (aim) {
			let took = document.activeElement === el;
			const taken = () => {
				took = true;
			};
			el.addEventListener?.("focus", taken);
			try {
				focusNode(el, focusOptions);
			} finally {
				el.removeEventListener?.("focus", taken);
			}
			if (took || document.activeElement === el) aim(el);
		} else focusNode(el, focusOptions);
		if (selectText && document.activeElement === el) el.select();
	}
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/symbol.js
const PULSE = [
	{
		filter: "opacity(1)",
		easing: "ease-in-out"
	},
	{
		filter: "opacity(.3)",
		easing: "ease-in-out"
	},
	{ filter: "opacity(1)" }
];
const BOUNCE = [
	{
		scale: "1",
		easing: "ease-out"
	},
	{
		scale: "1.2",
		offset: .35,
		easing: "ease-in-out"
	},
	{
		scale: "0.9",
		offset: .65,
		easing: "ease-in-out"
	},
	{ scale: "1" }
];
const ONCE = {
	bounce: {
		frames: BOUNCE,
		duration: 600
	},
	pulse: {
		frames: PULSE,
		duration: 2e3
	}
};
let Running = null;
const running = (key) => (Running ??= {
	bounce: {
		frames: [...BOUNCE.map((k, i) => ({
			...k,
			offset: [
				0,
				.35,
				.65,
				1
			][i] * .4
		})), { scale: "1" }],
		duration: 1500,
		iterations: Infinity
	},
	pulse: {
		frames: PULSE,
		duration: 1800,
		iterations: Infinity
	},
	scale: {
		frames: [{ scale: "1" }, { scale: "1.2" }],
		duration: 250,
		fill: "forwards"
	}
})[key];
const MOVES = new Set(["bounce", "scale"]);
let seen = false;
let installed = false;
const shown = new Map();
let motion = null;
const animate = (el, { frames, duration, iterations = 1, fill = "none" }) => el.animate(frames, {
	duration,
	iterations,
	fill,
	composite: "add"
});
const see = () => {
	seen = true;
	motion ??= globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");
	motion?.addEventListener?.("change", playSymbolEffects);
};
const noteSymbolEffect = (css) => {
	if (!seen && css?.includes("--exact-symbol-effect")) see();
};
function playSymbolEffects() {
	if (!seen || typeof document === "undefined" || globalThis.__exactRender) return;
	const now = new Set(document.querySelectorAll("[data-symbol-source][style*=\"--exact-symbol-effect\"]"));
	for (const [el, s] of shown) if (!now.has(el)) {
		s.playing?.cancel();
		shown.delete(el);
	}
	for (const el of now) {
		const effect = el.style.getPropertyValue("--exact-symbol-effect").trim(), value = el.getAttribute("data-symboleffectvalue");
		const key = value != null && ONCE[effect] ? "" : effect, still = MOVES.has(effect) && !!motion?.matches;
		let s = shown.get(el);
		if (!s || s.effect !== effect || s.key !== key || s.still !== still) {
			const same = s && s.effect === effect && s.key === key;
			s?.playing?.cancel();
			s = {
				effect,
				key,
				still,
				value: same ? s.value : value,
				playing: running(key) && !still ? animate(el, running(key)) : null
			};
			shown.set(el, s);
		}
		if (!key && value !== s.value && !still) {
			s.playing?.cancel();
			s.playing = animate(el, ONCE[effect]);
		}
		s.value = value;
	}
}
function installSymbolEffects(after) {
	if (!installed) {
		installed = true;
		see();
		after.unshift(playSymbolEffects);
	}
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/store.js
const WINDOW_STATE = "exact.state.#window.";
function storeInPage(storage, name, value, warn = console.warn, prefix = "exact.state.") {
	const key = name.startsWith("exact.state.") ? prefix + name.slice(12) : "exact.secret." + name, write = () => value == null || String(value).startsWith("exact.key:mem:") ? storage.removeItem(key) : storage.setItem(key, value);
	try {
		try {
			write();
		} catch (e) {
			if (name.startsWith("exact.kept.") || name.startsWith(WINDOW_STATE) || !/quota/i.test(e?.name ?? "")) throw e;
			const aside = Array.from({ length: storage.length }, (_, i) => storage.key(i)).filter((k) => k?.startsWith("exact.secret.exact.kept.")).map((k) => [k, storage.getItem(k)]);
			for (const [k] of aside) storage.removeItem(k);
			try {
				write();
			} catch (again) {
				for (const [k, v] of aside) try {
					storage.setItem(k, v);
				} catch {}
				throw again;
			}
		}
	} catch (e) {
		warn("exact: store", name, String(e));
		return false;
	}
	return true;
}
function pageStore(load, storage = (name) => name.startsWith(WINDOW_STATE) ? sessionStorage : localStorage, warn = console.warn, locks = globalThis.navigator?.locks, prefix = "exact.state.") {
	const pending = new Map(), ephemeral = new Map();
	const storageKey = (name) => name.startsWith("exact.state.") ? prefix + name.slice(12) : "exact.secret." + name;
	const track = (name, value) => {
		if (!name.startsWith(WINDOW_STATE) && typeof value === "string" && value.startsWith("exact.key:mem:")) ephemeral.set(name, value);
		else ephemeral.delete(name);
	};
	return {
		discard(name, value) {
			pending.delete(name);
			if (arguments.length > 1) track(name, value);
		},
		heard(name, windowScoped) {
			if (!windowScoped) {
				if (name == null) ephemeral.clear();
				else ephemeral.delete(name);
			}
			for (const [pendingName, entry] of pending) if ((name == null ? pendingName.startsWith(WINDOW_STATE) === windowScoped : pendingName === name) && Object.hasOwn(entry, "before")) pending.delete(pendingName);
		},
		owed(windowScoped) {
			const owed = [];
			if (!windowScoped) for (const [name, value] of ephemeral) owed.push([name, value]);
			for (const [name, entry] of pending) {
				if (name.startsWith(WINDOW_STATE) !== windowScoped || !Object.hasOwn(entry, "before")) continue;
				const key = storageKey(name);
				if (storage(name).getItem(key) === entry.before) owed.push([name, entry.value]);
				else pending.delete(name);
			}
			return owed;
		},
		set(name, value) {
			track(name, value);
			pending.set(name, {
				value,
				warned: false
			});
		},
		flush() {
			const jobs = [];
			for (const [name, entry] of pending) {
				const key = storageKey(name), live = () => pending.get(name) === entry;
				const report = (...line) => {
					if (!entry.warned) {
						entry.warned = true;
						warn(...line);
					}
				}, failed = (e) => {
					if (live()) {
						if (!Object.hasOwn(entry, "before")) pending.delete(name);
						report("exact: store", name, String(e));
					}
				};
				const write = () => {
					try {
						const disk = storage(name), before = disk.getItem(key);
						if (Object.hasOwn(entry, "before") && entry.before !== before) {
							pending.delete(name);
							return;
						}
						entry.before = before;
						if (storeInPage(disk, name, entry.value, report, prefix)) pending.delete(name);
					} catch (e) {
						failed(e);
					}
				};
				if (Object.hasOwn(entry, "before")) {
					entry.retry ??= load("./storage-environment.js", "retrySecretWrite").then((retry) => retry(key, live, write, locks)).catch(failed).finally(() => {
						delete entry.retry;
					});
					jobs.push(entry.retry);
				} else write();
			}
			return Promise.all(jobs);
		}
	};
}
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/network.js
let documentOrigin;
function browserOrigin() {
	if (!globalThis.document) return void 0;
	if (documentOrigin === void 0) {
		const url = URL.createObjectURL(new Blob());
		try {
			documentOrigin = new URL(url).origin;
		} finally {
			URL.revokeObjectURL(url);
		}
	}
	return documentOrigin;
}
const renderAdmitsPage = import.meta.exactPageAdmits;
const matchesPage = (url) => (url.protocol === "http:" || url.protocol === "https:") && (renderAdmitsPage ? renderAdmitsPage(url.origin) : url.origin === browserOrigin());
//#endregion
//#region ../../../norn-tools/exact-bd65cc14719c/checkout/host/web/navigation/grant-origins.js
function grantOrigins(memory) {
	return {
		page_admits(ptr, len) {
			const bytes = new Uint8Array(memory().buffer, ptr >>> 0, len >>> 0);
			try {
				return Number(matchesPage(new URL(new TextDecoder().decode(bytes))));
			} catch {
				return 0;
			}
		},
		origin(ptr, len, wildcard, out, capacity) {
			try {
				const target = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(memory().buffer, ptr >>> 0, len >>> 0));
				const u = new URL(target), port = u.port || {
					"http:": 80,
					"https:": 443,
					"ws:": 80,
					"wss:": 443,
					"ftp:": 21
				}[u.protocol];
				if (!u.hostname || port == null) return -1;
				const address = u.hostname.startsWith("[") || /^(?:https?|wss?|ftp):$/.test(u.protocol) && /^[\d.]+$/.test(u.hostname);
				if (wildcard && (address || !["", "/"].includes(u.pathname) || target.includes("?") || target.includes("#") || u.hostname.endsWith(".") || u.hostname.split(".").filter(Boolean).length < 2)) return -1;
				const bytes = new TextEncoder().encode([
					u.protocol.slice(0, -1),
					u.hostname.toLowerCase(),
					port
				].join("\0"));
				if (capacity) {
					if (capacity < bytes.length) return -1;
					new Uint8Array(memory().buffer, out >>> 0, bytes.length).set(bytes);
				}
				return bytes.length;
			} catch {
				return -1;
			}
		}
	};
}
//#endregion
export { ANY_POINTERS, FOLD_EVENT, NAV_ROOTS, PAGE, UPDATES, admitsFetchHop, admitsNetwork, admitsSecret, admittingGrant, adoptVirtualRowPosition, afterPaint, afterPaintPieces, animationClock, animationClocks, anyInputCode, appRootFontSize, appendExit, authorRole, authoredHref, blurNode, bundledAsset, canonical, capturePointer, carry, checkAnyInput, checkDisplayMode, checkFold, checkPage, childrenOf, cleanURL, clickFromInput, commitGuestOrigin, compositionSession, containsFixed, contextAt, controlEvent, coversPath, createGrantSet, dataURL, dec, declaredScheme, deferFocusReplace, deferredFulfill, devFirst, dismissalLeaves, dispatchPressCopy, displayMode, drawnBox, editMenu, enc, environment, evenSegments, faultOperationError, fetchConnectSrc, fieldSelection, fieldText, fitText, fitVisualViewport, flushFits, focusController, focusNode, focusPreventedScroll, focusStack, fold, foldBits, foldEnv, formatShortcut, fragmentOf, frameURL, grantError, grantOrigins, grantWords, guestMessageAuthorized, handheld, hasAttr, hasGrant, historyURL, holdPage, holdRoutes, holdsPointerCapture, htmlAnchor, inertAncestor, installClipPrecedence, installFits, installSymbolEffects, isCloudMetadata, isDocumentScroll, isDocumentScrollLocked, isInputClick, isListRow, isLocalNetwork, isLoopback, isSelfGrant, keepPlace, keepaliveRefusal, keyboardInset, knownFolderPath, knowsPopoverOpen, launchLocation, launchPlatform, launchVisits, leavesApp, linkDestination, linkHref, listItem, listOwner, listRow, live, liveById, locationOf, markBars, markLeaving, markMenuItems, menuItemSelector, menuRowFocusable, mergeAnyInput, modalCommand, modalLayers, mountedHref, moveDialogExitLast, navigableURL, navigates, navigation, navigationRoots, noteFit, noteSymbolEffect, onFold, onKeyboard, onPageOffer, onPreferences, onSelection, onVisualViewport, opaqueSandbox, openBlank, openLayers, openPopover, orientationCode, overPage, pageGivenFiles, pageOffer, pageReporter, pageSaid, pageScroller, pageStore, pageTitle, panelsOf, placeOf, placePopovers, placeReporter, playSymbolEffects, popoverCommand, popoverSource, preferAnyInput, preferDisplayMode, preferFold, preferKeyboardHeight, preferSteps, preferences, preparePrefer, presenceLoader, pressPointerType, pressSample, projectedRole, pushingList, rawGrantText, readRootFontSize, recapturePointer, reconcileCapturedClick, refitTexts, refreshLinkHref, refreshLinkHrefs, refreshPreparedLinkHrefs, refusal, refuseURL, releaseAssets, releaseCapturedPointer, renderMarkup, replaceFieldText, reportPlace, reportTime, resolveShortcuts, rootFullscreen, routeFlags, routeInactive, routeScroller, routeTitle, runFocusCommands, sameGrantDeclaration, sameOriginRequest, scopedGrantSet, screenOrientation, scrollDrag, scrollFollowers, scrollPadding, scrollPort, scrollValues, selfWithoutPage, setFieldRangeText, setFieldSelection, settleRadios, settleValue, sheetLeaves, shortcutKeyboard, shownStacks, socketProtocols, sourceField, splitOf, stampOpenings, storeInPage, suppressPointerClick, syncDialogFrame, syncDocumentScrollLock, syncListItemRoles, syncMenuItem, syncVirtualRow, syncVirtualRowsFor, textField, textPosition, textSource, timeReporter, timeoutRefusal, topLayer, treeWatch, trimGrant, typedControl, unionGrantSets, unselected, unselectedForHead, unwrapListItem, updateCode, valuedControl, viewChildren, viewParent, virtualRowFor, virtualRowRoleAttr, visitOf, watchRootFontSize, watchVirtualLists, withBase, withId, withOpenPopovers, writeLinkHref };
