// @generated from Contract source signatures; do not edit.
// Static types do not replace runtime shape, identity, or grant checks.
//
// What app.ts writes, in brief (the declarations follow): `sources: TypeScriptSources` has one
// function per source, given its arguments as an array (then store, storage, native) and
// answering its shape, or a Promise of it.
//   orderBook: (args: []) => Book
//   orderTable: (args: [string, string, string, boolean, number, boolean]) => GridData
//   trySample: (args: [string]) => SessionResult
// The shapes. None is exported: name one by its source, `type Book = Result<'orderBook'>`.
//   Choice = { owner: string; short: string; tone: string; id: string; label: string; icon: string }
//   AppletMark = { id: string; height: number }
//   Applet = { pageIds: string[]; pages: Choice[]; caption: string; marks: AppletMark[]; id: string; label: string; icon: string; tone: string; home: string; badge: string }
//   SessionResult = { confirmed: boolean }
//   MetricRef = { id: string; tone: string }
//   PreviewBlock = { id: string; kind: string; text: string; tiles: MetricRef[] }
//   PreviewBand = { id: string; blocks: PreviewBlock[] }
//   PreviewScreen = { ticket: string; page: Choice; drawer: boolean; id: string; title: string; revision: number; bands: PreviewBand[] }
//   MetricBinding = { share: number; id: string; label: string; value: string; tone: string }
//   Options = { items: Choice[]; pills: boolean }
//   GridOption = { value: string; label: string }
//   GridCell = { id: string; label: string; kind: string; text: string; full: string; note: string; tone: string; icon: string; ref: string; width: number; numeric: boolean; value: string; editor: string; options: GridOption[]; mark: string; disabled: boolean; reason: string }
//   Order = { cells: GridCell[]; ranks: number[]; reported: string; reference: string; canReview: boolean; version: number; flagged: boolean; initials: string; id: string; customer: string; day: string; receivedShare: number; amount: string; received: string; due: string; open: boolean; status: string; tone: string }
//   GridColumn = { id: string; label: string; note: string; kind: string; width: number; numeric: boolean; sortable: boolean; sort: string; press: boolean }
//   ChartSeries = { id: string; label: string; tone: string; hollow: boolean; under: string; steep: string; over: string; area: string }
//   ChartValue = { id: string; series: string; tone: string; value: number; base: number; shown: string; present: boolean; lone: boolean; top: boolean; hollow: boolean; x: number; w: number; y: number; h: number; cap: number; foot: number; edge: string }
//   ChartPoint = { id: string; label: string; total: string; values: ChartValue[] }
//   ChartTick = { value: number; label: string; y: number; zero: boolean }
//   ChartData = { kind: string; state: string; unit: string; summary: string; low: number; high: number; gutter: number; everyWide: number; everyMid: number; everyNarrow: number; lined: boolean; group: string; series: ChartSeries[]; points: ChartPoint[]; ticks: ChartTick[] }
//   Book = { columns: GridColumn[]; currency: string; pin: string; details: boolean; local: boolean; range: string; connected: boolean; overview: PreviewScreen[]; metrics: MetricBinding[]; pins: Applet[]; title: string; previewRows: number; scopes: Options; chart: ChartData; id: string; spaces: Choice[]; share: number; pages: Choice[]; layouts: Options; open: string; rows: Order[] }
//   GridRow = { key: string; kind: string; label: string; note: string; tag: string; cells: GridCell[]; level: number; fold: string; lit: boolean; movable: boolean }
//   GridData = { state: string; text: string; retry: boolean; columns: GridColumn[]; rows: GridRow[]; foot: GridRow[]; total: number; shown: number; start: number; extent: number; hasMore: boolean; sortBy: string; sortDir: string; width: number; fit: string; pin: boolean; tree: boolean; movable: boolean; row: string; column: string }

/** Storage capabilities supplied by the host. Import these types; there are
 * no ambient fs/sqlite globals and importing a type conveys no authority. */
export interface Storage {
  readonly fs: FileSystem;
  readonly sqlite: SQLite;
}

export interface FileSystem {
  readonly directories: {
    readonly data: "app:/data";
    readonly cache: "app:/cache";
    readonly temporary: "app:/tmp";
  };
  readFile(path: string): Promise<ArrayBuffer>;
  /** Exact patch 63 (expo/exact#3640): read up to `length` bytes starting at
   * byte `position` of a regular file (fewer at EOF, none at or past EOF).
   * `position` is a non-negative safe integer (`0..=2^53 - 1`); `length` is
   * an integer in `0..=12_582_900` (refused past the limit, never shortened).
   * Optional `{ expect }` checks the opened file's `modifiedMs` and `size`
   * on any path and rejects with `code` `ECHANGED` on mismatch. Needs
   * `fs.read` on `path`. */
  readRange(path: string, position: number, length: number, options?: ReadRangeOptions): Promise<ArrayBuffer>;
  writeFile(path: string, data: ArrayBuffer | Uint8Array, options?: WriteOptions): Promise<void>;
  /** Atomic replacement visibility; not a power-loss durability guarantee. */
  atomicWriteFile(path: string, data: ArrayBuffer | Uint8Array, options?: WriteOptions): Promise<void>;
  appendFile(path: string, data: ArrayBuffer | Uint8Array, options?: WriteOptions): Promise<void>;
  readdir(path: string): Promise<string[]>;
  mkdir(path: string): Promise<void>;
  rm(path: string): Promise<void>;
  stat(path: string): Promise<FileStat>;
  rename(from: string, to: string): Promise<void>;
  copyFile(from: string, to: string): Promise<void>;
  realpath(path: string): Promise<string>;
  /** Exact patch 24 (exact2 LLP 1133.007 D6a): `stat` of a link itself. */
  lstat(path: string): Promise<FileStat>;
  /** A symbolic link's target. Needs `fs.read`. */
  readlink(path: string): Promise<string>;
  /** Resolves when this user may access the path as `mode` asks (0 exists,
   * 1 execute, 2 write, 4 read), counting ownership, ACLs and mounts. */
  access(path: string, mode: number): Promise<void>;
  /** Its permission bits; on Windows only the read-only bit. Needs `fs.write`. */
  chmod(path: string, mode: number): Promise<void>;
  /** A symbolic link at `path` to `target`, as Node's. Needs `fs.write` on `path`. */
  symlink(target: string, path: string): Promise<void>;
  /** A file's SHA-256, -384 or -512, lowercase hex, read in bounded memory. */
  digest(path: string, algorithm: "SHA-256" | "SHA-384" | "SHA-512"): Promise<string>;
  /** An exclusive advisory lock (POSIX `flock`), made if absent and left on
   * disk, waiting up to `timeout` ms: held until `unlock()`. Needs `fs.write`. */
  flock(path: string, options?: { timeout?: number }): Promise<{ unlock(): Promise<void> }>;
  /** Exact patch 9 (exact2 LLP 1069.002 A1), the app interface: decode the
   * image at `from`, scale it to fit `maxDimension` and encode a JPEG of at
   * most `maxBytes` at `to`, searching quality as Bluesky's composer does,
   * under `quality` when it is given (A1.12); with `quality` alone, one
   * encode at it; or, with `type: "image/png"` (A1.11), a PNG that keeps
   * alpha, shrunk by 0.8 up to four times until it fits. Orientation is
   * applied and no metadata is written. Needs `fs.read` on `from` and
   * `fs.write` on `to`, both `app:/` paths. Rejects with a
   * `TypeError` for a bad option, else with `code` `unsupported` (no codec
   * on this host), `undecodable`, `too-large` (over 64 MiB, 64 Mi pixels,
   * or more decoding memory than the host allows), `unfit` (nothing fits) or
   * `timeout` (20 s), or a filesystem code. With `rotate`, `flip` or `crop`
   * (exact2 LLP 1133.019 D15) the edit is made first, in `transformImage`'s
   * order, and the search runs on the edited picture; a crop that misses it
   * rejects with `code` `outside`. */
  compressImage(from: string, to: string, options: CompressImageOptions): Promise<CompressedImage>;
  /** Exact patch 9a (exact2 LLP 1133.019 D14), the app interface: decode
   * the image at `from` once, turn it upright, then `rotate` it about its
   * centre (degrees clockwise; a free angle takes the bounding box, clear
   * where the type keeps alpha and white otherwise), `flip` it in the
   * turned frame, `crop` it in that frame's pixels, size it as
   * `createImageBitmap` does, and encode it once at `to`. Unlike
   * `compressImage` it keeps what the camera made where the host can: the
   * source's colour space, an HDR gain map (JPEG and HEIC on Apple) and,
   * by `metadata`, its EXIF, TIFF, GPS, IPTC and XMP; the result says what
   * was written. A `to` with no extension gains the type's. Needs `fs.read`
   * on `from` and `fs.write` on `to`, both `app:/` paths. Rejects with a
   * `TypeError` for a bad option, else with `code` `unsupported` (a type
   * this host does not write), `undecodable`, `too-large`, `outside` (the
   * crop misses the picture) or `timeout`, or a filesystem code. */
  transformImage(from: string, to: string, options?: TransformImageOptions): Promise<TransformedImage>;
  /** Exact patch 14 (exact2 LLP 1069.010.000 D1), the app interface: this
   * answer depends on the `doc:/` path, and the host asks it again when the
   * file, a folder's own entries or, with `recursive`, its subtree change on
   * disk, by any process. Call it inside an answer; it carries no value, so
   * the answer reads again. Needs `fs.read` on the path. */
  watch(path: string, options?: WatchOptions): void;
  /** Exact patch 15 (exact2 LLP 1069.010.000 D5), the app interface: the
   * documents the host keeps for this app across launches, most recent
   * first, without reading them. `watch("doc:/")` asks the answer again when
   * the list changes. Needs the `doc.keep` grant; a host that keeps nothing
   * lists nothing. */
  recentDocuments(): Promise<KeptDocument[]>;
  /** Exact patch 15: the app's own removal of a kept document (a "Remove
   * from Recents" item). Rejects with `code` `ENOENT` for a path it does not
   * keep. Needs the `doc.keep` grant. */
  forgetDocument(path: string): Promise<void>;
}

export interface KeptDocument {
  /** Its `doc:/<n>/<name>`, valid in every launch while it is kept. */
  readonly path: string;
  /** Its name when chosen. */
  readonly name: string;
  readonly kind: "file" | "directory";
  /** What the choice granted: `read`, or `readwrite`. */
  readonly mode: "read" | "readwrite";
  /** When it was last chosen or opened, in milliseconds since 1970. */
  readonly opened: number;
}

export interface WatchOptions {
  /** The whole subtree, not only a folder's own entries. */
  readonly recursive?: boolean;
}

export interface ReadRangeOptions {
  /** Exact patch 63 (expo/exact#3640): on any path, the stat last read.
   * The read is refused with `code` `ECHANGED` when the opened file's
   * `modifiedMs` or `size` is no longer this. */
  readonly expect?: Pick<FileStat, "modifiedMs" | "size">;
}

export interface WriteOptions {
  /** Exact patch 14 (exact2 LLP 1069.010.000 D2a): on a `doc:/` path, the
   * stat last read. The write is refused with `code` `ECHANGED`, writing
   * nothing, when the file's `modifiedMs` or `size` is no longer this. */
  readonly expect?: Pick<FileStat, "modifiedMs" | "size">;
}

/** A byte target, a quality or both (exact2 LLP 1069.002 A1.12). */
export type CompressImageOptions = CompressImageLimits &
  ({ readonly maxBytes: number } | { readonly quality: number });

export interface CompressImageLimits {
  /** An integer from 1 to 8192: the longer side's limit, in pixels. */
  readonly maxDimension: number;
  /** An integer from 1 to 67108864: the encoded file's limit. */
  readonly maxBytes?: number;
  /** From 0 to 1: the JPEG quality tried first at each size and never
   * exceeded; without `maxBytes`, the one encode's. A PNG ignores it. */
  readonly quality?: number;
  /** What to write; `"image/jpeg"` when absent. */
  readonly type?: "image/jpeg" | "image/png";
  /** Exact patch 9a (exact2 LLP 1133.019 D15): `transformImage`'s edit. */
  readonly rotate?: number;
  readonly flip?: "horizontal" | "vertical";
  readonly crop?: ImageCrop;
}

/** A rectangle in the turned picture's pixels, as a `DOMRect` names one.
 * It is clipped to the picture and its edges rounded. */
export interface ImageCrop {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface TransformImageOptions {
  /** Degrees clockwise, as CSS's `rotate` turns. */
  readonly rotate?: number;
  /** In the turned frame: `horizontal` mirrors what the person sees. */
  readonly flip?: "horizontal" | "vertical";
  readonly crop?: ImageCrop;
  /** `createImageBitmap`'s: one keeps the aspect, both set the size,
   * neither keeps the crop's. Integers from 1 to 16384. */
  readonly resizeWidth?: number;
  readonly resizeHeight?: number;
  /** `"high"` when absent. */
  readonly resizeQuality?: "pixelated" | "low" | "medium" | "high";
  /** The source's type when the host writes it, else `"image/jpeg"`. A
   * type the host does not write rejects with `code` `unsupported`. */
  readonly type?: string;
  /** From 0 to 1, for a lossy type; 0.9 when absent. */
  readonly quality?: number;
  /** What of the source's metadata to write: all of it, with the
   * orientation reset and the size rewritten (`"keep"`, when absent); the
   * capture's standard tags and the IPTC rights fields, with no GPS, maker
   * note or XMP (`"no-location"`); or none. */
  readonly metadata?: "keep" | "no-location" | "none";
}

export interface TransformedImage {
  /** `to`, with the type's extension where it had none. */
  readonly path: string;
  readonly type: string;
  readonly size: number;
  readonly width: number;
  readonly height: number;
  /** What was written, which a host that cannot keep something says. */
  readonly colorSpace: "srgb" | "display-p3" | "other";
  readonly hdr: boolean;
  readonly metadata: "keep" | "no-location" | "none";
}

export interface CompressedImage {
  readonly path: string;
  readonly type: "image/jpeg" | "image/png";
  readonly size: number;
  readonly width: number;
  readonly height: number;
}

export interface FileStat {
  readonly size: number;
  readonly isFile: boolean;
  readonly isDirectory: boolean;
  readonly modifiedMs: number;
  /** Exact patch 24: its permission bits, natively (the web's records have none). */
  readonly mode?: number;
  /** Exact patch 24: an `lstat` that met a symbolic link. */
  readonly isSymbolicLink?: boolean;
}

/** SQLite INTEGER results are bigint, including small integers. Number
 * inputs must be finite; integral numbers must be safely representable. */
export type SQLValue = null | bigint | number | string | Uint8Array;
export interface SQLRows {
  columns: string[];
  rows: SQLValue[][];
}
export interface SQLExecution {
  changes: number;
  lastInsertRowid: bigint;
}
export interface SQLCommand {
  sql: string;
  params?: SQLValue[];
}
export interface SQLTransactionOptions {
  foreignKeys?: "check";
}
export interface SQLite {
  open(path: string): Promise<Database>;
}
export interface Database {
  execute(sql: string, params?: SQLValue[]): Promise<SQLExecution>;
  /** Read-only queries; one SQL statement per call. */
  query(sql: string, params?: SQLValue[]): Promise<SQLRows>;
  prepare(sql: string): Promise<Statement>;
  /** One atomic batch, rolled back on failure; no callback transaction.
   * `foreignKeys: "check"` is for a migration that rebuilds a table other
   * rows reference: foreign keys are not enforced while the batch runs and
   * are checked once, before it commits. */
  transaction(commands: SQLCommand[], options?: SQLTransactionOptions): Promise<SQLExecution[]>;
  /** Idempotent; invalidates this database's prepared statements. */
  close(): Promise<void>;
}
export interface Statement {
  execute(params?: SQLValue[]): Promise<SQLExecution>;
  query(params?: SQLValue[]): Promise<SQLRows>;
  close(): Promise<void>;
}

type T0 = string;
type T1 = boolean;
type T2 = { "id": T0; "title": T0; "accent": T0; "space": T0; "group": T0; "initialFilter": T0; };
type T3 = T2[];
type T4 = { "owner": T0; "short": T0; "tone": T0; "id": T0; "label": T0; "icon": T0; };
type T5 = T4[];
type T6 = T0[];
type T7 = number;
type T8 = { "id": T0; "height": T7; };
type T9 = T8[];
type T10 = { "pageIds": T6; "pages": T5; "caption": T0; "marks": T9; "id": T0; "label": T0; "icon": T0; "tone": T0; "home": T0; "badge": T0; };
type T11 = T10[];
type T12 = { "id": T0; "title": T0; "home": T0; "pages": T5; "pins": T11; };
type T13 = T12[];
type T14 = { "workspacePin": T0; "browserTools": T1; "operations": T1; "appPin": T0; "workPin": T0; "sample": T1; "accountUrl": T0; "environment": T0; "practice": T1; "workHome": T0; "workApps": T3; "spaces": T5; "workspaces": T13; "designer": T1; "testing": T0; "signedOut": T1; "name": T0; "email": T0; "org": T0; "orgLogo": T0; "orgInitials": T0; "orgTone": T0; "orgContext": T0; "orgMode": T0; "orgDirect": T1; "pin": T0; "owner": T0; };
type T15 = { "id": T0; "name": T0; "active": T1; };
type T16 = { "confirmed": T1; };
type T17 = { "dir": T0; "lang": T0; };
type T18 = { "id": T0; "tone": T0; };
type T19 = T18[];
type T20 = { "id": T0; "kind": T0; "text": T0; "tiles": T19; };
type T21 = T20[];
type T22 = { "id": T0; "blocks": T21; };
type T23 = T22[];
type T24 = { "ticket": T0; "page": T4; "drawer": T1; "id": T0; "title": T0; "revision": T7; "bands": T23; };
type T25 = { "share": T7; "id": T0; "label": T0; "value": T0; "tone": T0; };
type T26 = { "id": T0; "name": T0; "tone": T0; "share": T7; "pct": T0; };
type T27 = { "id": T0; "from": T0; "zen": T0; "to": T0; "label": T0; "tone": T0; };
type T28 = { "key": T0; "id": T0; "name": T0; "initials": T0; "logo": T0; "tone": T0; "environment": T0; "accessMode": T0; "role": T0; "status": T0; "hasCell": T1; "active": T1; "direct": T1; "contextNote": T0; };
type T29 = T28[];
type T30 = { "direct": T1; "selectedKey": T0; "currentName": T0; "currentInitials": T0; "currentLogo": T0; "currentTone": T0; "currentContext": T0; "currentMode": T0; "currentStatus": T0; "notice": T0; "items": T29; };
type T31 = { "confirmed": T1; "direct": T1; "notice": T0; "selection": T0; };
type T32 = { "lang": T0; "dir": T0; };
type T33 = { "items": T5; "pills": T1; };
type T34 = { "width": T7; "height": T7; };
type T35 = { "id": T0; "label": T0; "note": T0; };
type T36 = { "pages": T5; "pins": T11; };
type T37 = { "width": T7; "height": T7; "prefersReducedMotion": T1; "prefersColorScheme": T0; };
type T38 = { "lang": T0; "dir": T0; };
type T39 = { "value": T0; "label": T0; };
type T40 = T39[];
type T41 = { "id": T0; "label": T0; "kind": T0; "text": T0; "full": T0; "note": T0; "tone": T0; "icon": T0; "ref": T0; "width": T7; "numeric": T1; "value": T0; "editor": T0; "options": T40; "mark": T0; "disabled": T1; "reason": T0; };
type T42 = T41[];
type T43 = T7[];
type T44 = { "cells": T42; "ranks": T43; "reported": T0; "reference": T0; "canReview": T1; "version": T7; "flagged": T1; "initials": T0; "id": T0; "customer": T0; "day": T0; "receivedShare": T7; "amount": T0; "received": T0; "due": T0; "open": T1; "status": T0; "tone": T0; };
type T45 = { "id": T0; "label": T0; };
type T46 = { "id": T0; "label": T0; "value": T0; "status": T0; };
type T47 = T45[];
type T48 = T46[];
type T49 = { "id": T0; "pin": T0; "title": T0; "version": T0; "more": T1; "choices": T47; "tiles": T48; };
type T50 = { "id": T0; "label": T0; "note": T0; "kind": T0; "width": T7; "numeric": T1; "sortable": T1; "sort": T0; "press": T1; };
type T51 = T50[];
type T52 = T24[];
type T53 = T25[];
type T54 = { "id": T0; "label": T0; "tone": T0; "hollow": T1; "under": T0; "steep": T0; "over": T0; "area": T0; };
type T55 = T54[];
type T56 = { "id": T0; "series": T0; "tone": T0; "value": T7; "base": T7; "shown": T0; "present": T1; "lone": T1; "top": T1; "hollow": T1; "x": T7; "w": T7; "y": T7; "h": T7; "cap": T7; "foot": T7; "edge": T0; };
type T57 = T56[];
type T58 = { "id": T0; "label": T0; "total": T0; "values": T57; };
type T59 = T58[];
type T60 = { "value": T7; "label": T0; "y": T7; "zero": T1; };
type T61 = T60[];
type T62 = { "kind": T0; "state": T0; "unit": T0; "summary": T0; "low": T7; "high": T7; "gutter": T7; "everyWide": T7; "everyMid": T7; "everyNarrow": T7; "lined": T1; "group": T0; "series": T55; "points": T59; "ticks": T61; };
type T63 = T44[];
type T64 = { "columns": T51; "currency": T0; "pin": T0; "details": T1; "local": T1; "range": T0; "connected": T1; "overview": T52; "metrics": T53; "pins": T11; "title": T0; "previewRows": T7; "scopes": T33; "chart": T62; "id": T0; "spaces": T5; "share": T7; "pages": T5; "layouts": T33; "open": T0; "rows": T63; };
type T65 = { "id": T0; "title": T0; "kind": T0; };
type T66 = T65[];
type T67 = { "id": T0; "title": T0; "admitted": T1; "tiles": T66; };
type T68 = { "title": T0; "id": T0; "revision": T7; };
type T69 = { "height": T7; };
type T70 = { "id": T0; "label": T0; "dataType": T0; };
type T71 = { "offset": T7; "dataType": T0; "id": T0; "label": T0; "quote": T0; "value": T0; "tone": T0; "linked": T1; };
type T72 = { "tone": T0; "id": T0; "quote": T0; "top": T7; "left": T7; "width": T7; "height": T7; };
type T73 = { "id": T0; "text": T0; "field": T0; "tone": T0; };
type T74 = { "id": T0; "label": T0; "quote": T0; "span": T0; };
type T75 = { "id": T0; "day": T0; "value": T0; "marked": T1; };
type T76 = T74[];
type T77 = T73[];
type T78 = { "id": T0; "chunks": T77; };
type T79 = T78[];
type T80 = { "point": T0; "highlights": T76; "id": T0; "locator": T0; "paragraphs": T79; };
type T81 = T75[];
type T82 = { "week": T81; "id": T0; "title": T0; "detail": T0; "chip": T0; };
type T83 = { "id": T0; "label": T0; "icon": T0; "tone": T0; "record": T0; "value": T0; };
type T84 = T83[];
type T85 = T80[];
type T86 = T72[];
type T87 = T71[];
type T88 = T70[];
type T89 = { "notice": T0; "readings": T84; "title": T0; "kind": T0; "stamp": T0; "mailFrom": T0; "initials": T0; "address": T0; "original": T0; "originalPath": T0; "preview": T0; "lines": T85; "boxes": T86; "fields": T87; "missing": T88; };
type T90 = T82[];
type T91 = { "limit": T7; "cards": T1; "items": T90; };
type T92 = { "x": T7; "y": T7; "width": T7; "height": T7; };
type T93 = T92 | null;
type T94 = { "frame": T93; };
type T95 = { "id": T0; "role": T0; "start": T7; "end": T7; "text": T0; };
type T96 = { "dir": T0; "lang": T0; };
type T97 = { "key": T0; "kind": T0; "label": T0; "note": T0; "tag": T0; "cells": T42; "level": T7; "fold": T0; "lit": T1; "movable": T1; };
type T98 = T97[];
type T99 = { "state": T0; "text": T0; "retry": T1; "columns": T51; "rows": T98; "foot": T98; "total": T7; "shown": T7; "start": T7; "extent": T7; "hasMore": T1; "sortBy": T0; "sortDir": T0; "width": T7; "fit": T0; "pin": T1; "tree": T1; "movable": T1; "row": T0; "column": T0; };
type T100 = { "kind": T0; "row": T0; "column": T0; "value": T0; "at": T7; };
type T101 = { "dir": T0; };
type T102 = { "width": T7; };
type T103 = { "status": T0; };
type T104 = { "page": T0; "id": T0; };
type T105 = { "id": T7; "name": T0; "url": T0; "tab": T0; "params": T104; "fragment": T0; };
type T106 = T105[];
type T107 = { "name": T0; "stack": T106; };
type T108 = T107[];
type T109 = { "tab": T0; "tabs": T108; "next": T7; };
type T110 = T16 | null;
type T111 = T0 | null;
type T112 = { "scrollLeft": T7; "scrollTop": T7; "scrollWidth": T7; "scrollHeight": T7; "clientWidth": T7; "clientHeight": T7; "firstVisibleKey": T111; "firstVisibleOffset": T7; "scrollZoom": T7; };
type T113 = { "target": T0; "relatedTarget": T111; "within": T1; };
type T114 = { "key": T0; "shiftKey": T1; "ctrlKey": T1; "altKey": T1; "metaKey": T1; "code": T0; "repeat": T1; "isComposing": T1; };
type T115 = { "oldState": T0; "newState": T0; };
type T116 = { "offsetX": T7; "offsetY": T7; "button": T7; "buttons": T7; "pressure": T7; "pointerType": T0; "pointerId": T7; "clientX": T7; "clientY": T7; "shiftKey": T1; "ctrlKey": T1; "altKey": T1; "metaKey": T1; };

/** Sources called by compiled mutation sends. */
export type MutationSource = "trySample";

export interface SourceMap {
  "orderBook": { args: []; result: T64 };
  "orderTable": { args: [T0, T0, T0, T1, T7, T1]; result: T99 };
  "trySample": { args: [T0]; result: T16 };
}

export type Source = keyof SourceMap;
export type Args<S extends Source> = SourceMap[S]['args'];
/** A generated backend operation's arguments (distinct from this app's source tuple). */
export type ArgsOf<O> = O extends { readonly __args?: infer A } ? A : never;
/** A source's answer. A shape has no exported name: name one by its source,
* `type Recipe = Result<'recipe'>` (a list's element: `Result<'recipes'>[number]`). */
export type Result<S extends Source> = SourceMap[S]['result'];
export interface Store {
/** The value kept under `name`; throws `InvalidAccessError` for a locked presence secret, read with `unlock` (LLP 1133.010). */
get(name: string): string | null;
/** Throws `NotSupportedError` when the name would be kept locked and this device keeps no locked secret. */
set(name: string, value: string): void;
forget(name: string): void;
/** A value is kept under `name`, locked or not. */
has(name: string): boolean;
/** `name` is kept under its presence policy, or awaits the move to it. */
locked(name: string): boolean;
/** The value: after the person's check when `name` is locked, at once when not; `null` when nothing is kept. Rejects with `code` `USER_CANCEL`, `AUTHENTICATION_FAILED`, `LOCKOUT`, `NOT_AVAILABLE`, `PERMISSION_DENIED` or `NotSupportedError`. */
unlock(name: string, options?: { reason?: string }): Promise<string | null>;
/** Lock an `optional` presence name for good; rejects `NotSupportedError` where no locked secret can be kept. */
protect(name: string): Promise<void>;
/** After the person's check, unlock an `optional` presence name for good. */
unprotect(name: string, options?: { reason?: string }): Promise<void>;
/** Keep a P-256 pair under the `secret.keep <name>` grant (LLP 1069.005 D1b). */
keepKey(name: string, pair: CryptoKeyPair): Promise<void>;
/** The pair kept under `name`, its private key non-extractable. */
key(name: string): Promise<CryptoKeyPair | null>;
}
declare global {
/** The runtime host, read inside an answer; also `web` in a web worker. No grant. Answers that read it are not baked. */
function exactHost(): 'web' | 'native';
/** An opaque identity for the current OS process (natively) or browser document load (on the web), read inside an answer. Constant across in-place runtime replacements, reloads, and OOM retirements; fresh after a relaunch. No grant. Answers that read it are not baked. */
function exactProcess(): { readonly id: string };
/** Sign in through the system browser (LLP 1069.006): the callback URL, or a rejection whose `status` is 499 cancelled, 403, 409, 428, 501 or 502. `message` is the sentence a loopback callback's page shows in place of "You can close this tab." (LLP 1133.005 D9). */
function openAuthSession(url: string, options: { callback: string; state: string; /** An RP-initiated logout return has neither code nor error and may omit state. */ logout?: boolean; ephemeral?: boolean; message?: string }): Promise<string>;
/** This carrier's auth callback, known before PAR (LLP 1069.006 D2). */
function authCallback(): string;
/** Acknowledge a durable inbox share (LLP 1133.024 D3) once its data has been durably saved or dismissed: retires the share on disk and lets the next queued share deliver. Rejects with `TypeError` (400), `NotFoundError` (404), `InvalidStateError` (409), `NotSupportedError` (501), or `OperationError` (502), each carrying `.status`. */
function acknowledgeShare(id: string): Promise<void>;
/** The kept bitmap of the one mounted 2D canvas of `surface`, what its host has drawn, written as an sRGB image at device pixels to the `app:/` file `path` under `fs.write` (LLP 1056 D9). `type` and `quality` are `toBlob`'s: a straight-alpha PNG by default, `image/jpeg` on every host (over opaque black, `quality` 0 to 1, 0.92 by default), another type where the host's system encoder writes it, else a PNG; `type` in the answer is the one written. Rejects with a DOMException: `NotFoundError` (none mounted), `InvalidStateError` (several, or its size refused), `IndexSizeError` (no bitmap), `QuotaExceededError` (over 8192² px), `NotSupportedError` (`display-p3` or `float16`, or a host that cannot), `NotAllowedError` (the path), `EncodingError`. */
function captureCanvas(surface: string, path: string, type?: string, quality?: number): Promise<{ readonly path: string; readonly width: number; readonly height: number; readonly scale: number; readonly type: string }>;
}
export interface NativeModule { readonly available: boolean; call(request: Record<string, unknown>): Record<string, unknown>; later(request: Record<string, unknown>): Promise<Record<string, unknown>>; watch(topic: string): void }
/** A resource-owned WebSocket, for TypeScript on the web JS target and native hosts (LLP 1016.000 D7). Refresh or disposal invalidates it. */
export interface StreamSocket { readonly readyState: number; readonly bufferedAmount: number; send(data: string | ArrayBuffer | ArrayBufferView): void; close(code?: number, reason?: string): void; /** Arm a one-shot `bufferedamountlow` event once buffered bytes are at most `threshold` (0 to 1048576, default 0) and queued frames are below 256 (LLP 1016.000 D7, #3003). */ notifyWhenLow(threshold?: number): void }
/** A local listener's connection (LLP 1133.005 D1): `send` writes a line and a `\n` (a line with a `\n` throws `SyntaxError`); `end()` closes it once what was sent is written. `readyState` is 1 while open, 3 after its `end`. The same rules as `StreamSocket`'s, by connection: its listener's mapper sends on the connection it is handed. */
export interface ListenConnection { readonly readyState: number; send(line: string): void; end(): void }
/** A local listener's event: `listening` (`address`, `port`: 0 for `unix:`), then each `connection`, `message` (one line, without its terminator) and `end` (`reason` `peer`, `app`, `timeout` or `overflow`), by connection `id`; `error` ends it (`kind` `Refused`, `AddressInUse`, `Unsupported` or `Network`). */
export type ListenEvent = { readonly type: "listening"; readonly address: string; readonly port: number } | { readonly type: "connection"; readonly id: number } | { readonly type: "message"; readonly id: number; readonly data: string } | { readonly type: "end"; readonly id: number; readonly reason: "peer" | "app" | "timeout" | "overflow" } | { readonly type: "error"; readonly kind: string; readonly message: string };
declare global {
/** A local listener (LLP 1133.005), a resource's answer as `fetch(url, {exactStream})` is: listening while the resource holds it, on `unix:<absolute path>` under a `net.listen` grant. Defined on desktop hosts only: test `"exactListen" in globalThis`. A mutation that calls it throws `InvalidStateError`. */
function exactListen<T>(address: string, options: { exactStream: (event: ListenEvent, connection?: ListenConnection) => T; /** Newest wins: take the address over from a live listener. */ takeover?: boolean; /** ms, 1 to 600000: a connection whose first line has not arrived ends `timeout`. */ firstLineTimeout?: number; /** 1 to 1048576, 65536 by default. */ maxLineBytes?: number; /** 1 to 64, 16 by default. */ maxConnections?: number }): Promise<T>;
}
export interface StreamEvent { readonly type: string; readonly data: string | ArrayBuffer; readonly lastEventId: string; readonly coalesced: number; readonly protocol?: string; /** Buffered bytes when a `bufferedamountlow` event fires (LLP 1016.000 D7, #3003). */ readonly bufferedAmount?: number; readonly kind?: string; readonly message?: string; readonly status?: number; /** Immutable response headers on an HTTP stream's `open` event (`exactStreamOpen: true`) and on terminal `kind: "Response"` error events (LLP 1016.000 D12). */ readonly headers?: Headers; readonly code?: number; readonly reason?: string; readonly wasClean?: boolean; /** An upload's `progress`: the body's bytes sent so far, of `total`. */ readonly loaded?: number; readonly total?: number; readonly lengthComputable?: boolean }
declare global {
interface RequestInit { /** Checked on every host; the request is made as written. No host holds its reply yet. */ exactPrefetch?: boolean; /** Take this preload when method and URL agree; a name matching ^[a-z][a-z0-9-]*$. Accepted and ignored on the web. */ exactPreload?: string; exactProtocols?: string[]; cache?: "default" | "no-store" | "reload" | "no-cache" | "force-cache" | "only-if-cached"; exactStream?: (event: StreamEvent, socket?: StreamSocket) => unknown; /** With `exactStream` on an HTTP(S) event or byte stream (not a WebSocket, upload or long poll): deliver one standalone `open` event with `status` and immutable `headers` when the 2xx response opens, before any event or byte chunk (LLP 1016.000 D12). Does not reset `exactIdleTimeout`. */ exactStreamOpen?: boolean; exactIndependentHttp?: { maxResponseBytes: number }; /** A deadline for the whole exchange, 1 to 3600000 ms: the request is cancelled and the fetch rejects with a FetchError whose `kind` is "Timeout". Not with `exactStream`, but for an upload (`exactUploadProgress`). */ exactTimeout?: number; /** With `exactStream` on a WebSocket, event or byte stream (not an upload or a long poll): the stream ends when nothing has arrived for this long, 1 to 3600000 ms of real time, a socket's opening and each message counting, or any bytes of an HTTP stream's body; the mapper gets one `error` event whose `kind` is "Timeout". Reopening is the app's: refresh the resource. */ exactIdleTimeout?: number; /** The body is this app file (`app:/…`), streamed from disk by the host when it sends the request, under `fs.read`, with no size bound (on the web a file the app wrote is read whole, at most 64 MiB); its bytes never enter JavaScript. Not with `body`, nor on a GET or HEAD; no Content-Type is added. */ exactBodyFrom?: string; /** A 2xx reply's body is written to this app file (`app:/…`) by the host as it arrives, under `fs.write`, at most `exactIndependentHttp.maxResponseBytes` or 1 GiB; its bytes never enter JavaScript. The file appears whole or not at all, and the response's `exactBodyTo` names the bytes written. A reply that is not 2xx leaves the file untouched and is read as usual. Not with `exactStream`, nor on a HEAD. */ exactBodyTo?: string; /** The server may hold the reply until something changes (a long poll): no clock waits on it (a jump, `clock settle`, `clock data`), and each reply that leaves it out names it. Its answer must be safe to supersede. Not with `exactStream`. */ exactHeld?: boolean; /** Requires `exactStream`: without `exactStream`, only `false` (or omitted) is accepted. */ exactUploadProgress?: false; /** With `exactStream`, a long poll: the host asks again and again, one GET at a time, each JSON reply an event whose `lastEventId` is its cursor (the reply's field `from`, `a` or `a.b`), asked with next in the query parameter `cursor`; a heartbeat (204, 304, an empty body, or by default the same cursor) is asked again with no event; the network, 408, 429, 502, 503 or 504 after `Retry-After` or a backoff of 1 s doubling to 30 s. */ exactLongPoll?: { cursor: string; from: string; sameCursor?: "heartbeat" | "event" } }
/** `{path, bytes}` when `exactBodyTo` wrote the body to its file (its `text()` and `arrayBuffer()` are then empty); absent or `null` otherwise. */
interface Response { readonly exactBodyTo?: { readonly path: string; readonly bytes: number } | null }
/** An answer that keeps coming: `exactStream` maps each event, and the end, to the answer. */
function fetch<T>(input: RequestInfo | URL, init: Omit<RequestInit, "exactUploadProgress"> & { exactStream: (event: StreamEvent, socket?: StreamSocket) => T; /** With `exactStream`, an upload: as its body (`body` or `exactBodyFrom`) goes out the mapper gets `progress` events (`loaded` of `total` bytes sent), then `load` with the reply's `status` and `data`, whatever the status, which ends it. It is in flight until that reply, for `pending` and every clock. Not on a GET or HEAD, a WebSocket or a long poll; it follows its redirects. */ exactUploadProgress?: boolean }): Promise<T>;
}
export type Sources = { [S in Source]: (args: Args<S>, store: Store, storage: Storage, native?: NativeModule | null) => Result<S> | Promise<Result<S>> };
export type Answer = <S extends Source>(source: S, args: Args<S>, store: Store, storage: Storage, native?: NativeModule | null) => Result<S> | Promise<Result<S>>;
/** A send shown over a resource it `refreshes`, in send order: `reply` once its reply has landed. `answered`: it landed and this answer was asked after it, so the answer should include it; call `keep()` to go on showing it when the answer does not include it yet. */
export type Write = { [S in Source]: { readonly id: number; readonly mutation: string; readonly source: S; readonly args: Args<S>; readonly reply?: Result<S>; readonly answered: boolean; keep(): void } }[Source];
/** What a resource shows while writes affect it: its answer with them laid over it. Synchronous, with no effects; `undefined` shows the answer and stops showing every answered write. */
export type Overlay = <S extends Source>(source: S, args: Args<S>, answer: Result<S>, writes: readonly Write[]) => Result<S> | undefined;

/** Sources this build delegates to TypeScript (LLP 1027 D8). */
export type TypeScriptSource = Source;
export type TypeScriptSources = Pick<Sources, TypeScriptSource>;
export type TypeScriptAnswer = <S extends TypeScriptSource>(source: S, args: Args<S>, store: Store, storage: Storage, native?: NativeModule | null) => Result<S> | Promise<Result<S>>;
/** A colour token of the app's design, by its name (LLP 1121 D12). */
export type ColorToken = "space.gold" | "space.credit" | "space.operations" | "space.studio" | "space.operations.selected" | "space.studio.selected" | "space.caption" | "rail.focus" | "rail.wash" | "rail.current" | "rail.rule" | "cover.blue" | "cover.sky" | "cover.mint" | "cover.lime" | "cover.peach" | "cover.pink" | "cover.glow" | "surface.ground" | "surface.subtle" | "surface.island" | "surface.well" | "surface.raised" | "surface.selection" | "line.hairline" | "line.border" | "line.input" | "line.well" | "line.sky" | "line.indigo" | "line.violet" | "line.emerald" | "line.amber" | "line.gold" | "line.rose" | "shade.edge" | "shade.contact" | "shade.ambient" | "shade.rim" | "shade.glint" | "fill.hover" | "action.fill" | "action.text" | "action.inactive" | "ink.primary" | "ink.muted" | "ink.faint" | "ink.emerald" | "ink.indigo" | "ink.sky" | "ink.violet" | "ink.gold" | "ink.amber" | "ink.rose" | "AccentColor" | "viz.gold" | "viz.indigo" | "viz.remainder" | "viz.emerald" | "viz.amber" | "viz.rose" | "viz.sky" | "viz.violet" | "viz.neutral" | "viz.track" | "viz.emerald.soft" | "viz.gold.soft" | "viz.amber.soft" | "viz.indigo.soft" | "viz.rose.soft" | "viz.sky.soft" | "viz.violet.soft" | "viz.neutral.soft" | "dot.quiet" | "bar.redacted" | "segment.active";
/** A length token of the app's design, by its name (LLP 1121 D12). */
export type LengthToken = "radius.island" | "radius.panel" | "radius.well" | "radius.segmentTrack" | "radius.segment" | "segment.inset" | "segment.desktop" | "segment.compact" | "rail.slim" | "rail.wide" | "rail.tileHeight" | "rail.tileIcon" | "rail.row" | "rail.icon" | "rail.radius" | "radius.row" | "radius.search" | "radius.card" | "radius.pill" | "radius.mark" | "radius.chip" | "radius.sheet" | "size.iconMicro" | "size.iconSmall" | "size.iconControl" | "size.iconAction" | "size.iconLarge" | "size.iconHero" | "expression.spacing" | "expression.toolbar" | "expression.menu" | "space.hair" | "space.xs" | "space.sm" | "space.md" | "space.lg" | "space.xl" | "size.line" | "size.head" | "size.row" | "focus.ring" | "size.stroke" | "rule.nest" | "rule.nestDeep" | "rule.message" | "rule.literal";
/** A `box-shadow` token of the app's design, by its name (LLP 1121 D12). */
export type BoxShadowToken = "shadow.island" | "shadow.control" | "shadow.action" | "shadow.focus" | "shadow.frame" | "shadow.panel" | "shadow.overlay";
/** A type token of the app's design, by its name (LLP 1121 D12). */
export type TypeToken = "type.hero" | "type.figure" | "type.stat" | "type.value" | "type.section" | "type.unit" | "type.strong" | "type.row" | "type.meta" | "type.label" | "type.entry" | "type.tag" | "type.mono";
/** A family token of the app's design, by its name (LLP 1121 D12). */
export type FamilyToken = "family.sans" | "family.mono";
/** An image, by the URL or asset an `image` node's `src` takes (LLP 1056 D9). */
export type ImageHandle = string;
/** The 2D context a surface draws with (LLP 1056 §3, stages 1 and 2). */
export type Ctx2D = Pick<OffscreenCanvasRenderingContext2D,
  | 'save' | 'restore' | 'reset'
  | 'translate' | 'rotate' | 'scale' | 'transform' | 'setTransform' | 'resetTransform' | 'getTransform'
  | 'beginPath' | 'moveTo' | 'lineTo' | 'quadraticCurveTo' | 'bezierCurveTo' | 'arc' | 'arcTo' | 'ellipse' | 'rect' | 'roundRect' | 'closePath'
  | 'fill' | 'stroke' | 'clip' | 'fillRect' | 'strokeRect' | 'clearRect'
  | 'lineWidth' | 'lineCap' | 'lineJoin' | 'miterLimit' | 'setLineDash' | 'getLineDash' | 'lineDashOffset'
  | 'fillStyle' | 'strokeStyle' | 'createLinearGradient' | 'createRadialGradient' | 'createConicGradient'
  | 'globalAlpha' | 'globalCompositeOperation'
  | 'shadowColor' | 'shadowBlur' | 'shadowOffsetX' | 'shadowOffsetY'
  | 'imageSmoothingEnabled' | 'imageSmoothingQuality'
  | 'font' | 'textAlign' | 'textBaseline' | 'direction' | 'letterSpacing' | 'wordSpacing'
  | 'fontKerning' | 'fontStretch' | 'fontVariantCaps' | 'textRendering'
  | 'fillText' | 'strokeText' | 'measureText'
  | 'createImageData' | 'putImageData'> & {
  drawImage(image: ImageHandle, dx: number, dy: number): void;
  drawImage(image: ImageHandle, dx: number, dy: number, dw: number, dh: number): void;
  drawImage(image: ImageHandle, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number): void;
  createPattern(image: ImageHandle, repetition: string | null): CanvasPattern | null;
};
/** What one draw is told (LLP 1056 D4–D6). */
export interface Frame {
  readonly time: number;
  readonly mounted: number;
  readonly cause: 'mount' | 'args' | 'size' | 'frame' | 'image' | 'font' | 'style';
  readonly causes: readonly string[];
  readonly width: number;
  readonly height: number;
  readonly pixelWidth: number;
  readonly pixelHeight: number;
  readonly scale: number;
}
export interface SurfaceMap {
}
export type Surface = keyof SurfaceMap;
export type DrawCall = [Surface] extends [never] ? [surface: string, args: unknown, ctx: Ctx2D, frame: Frame]
  : { [S in Surface]: [surface: S, args: SurfaceMap[S], ctx: Ctx2D, frame: Frame] }[Surface];
/** A module's `draw`: `if (surface === "board")` narrows `args` when all four parameters are named; true asks
 * for another frame. */
export type Draw = (...call: DrawCall) => boolean;

export type LanguageModelToolSchemas = [];
type SchemaInput<S, D = S extends { $defs: infer Defs } ? Defs : {}> =
    S extends { $ref: `#/$defs/${infer N}` } ? N extends keyof D ? SchemaInput<D[N], D> : any
  : S extends { enum: readonly (infer E)[] } ? E
  : S extends { type: 'string' } ? string
  : S extends { type: 'number' | 'integer' } ? number
  : S extends { type: 'boolean' } ? boolean
  : S extends { type: 'array'; items: infer I } ? SchemaInput<I, D>[]
  : S extends { type: 'array' } ? unknown[]
  : S extends { type: 'object'; properties: infer P }
    ? { [K in keyof P as K extends SchemaRequired<S> ? K : never]: SchemaInput<P[K], D> }
      & { [K in keyof P as K extends SchemaRequired<S> ? never : K]?: SchemaInput<P[K], D> }
  : S extends { type: 'object' } ? Record<string, unknown>
  : any;
type SchemaRequired<S> = S extends { required: readonly (infer K)[] } ? K : never;
type ToolHandler<T> = T extends { inputSchema: infer S } ? (args: SchemaInput<S>, store: Store, storage: Storage) => unknown : never;
type EveryHandler<H> = (H extends unknown ? (handler: H) => void : never) extends (handler: infer I) => void ? I : never;
/** Handlers receive the model's input object, then the data module's store and storage. */
export type LanguageModelToolHandlers<T extends readonly { name: string; inputSchema: unknown }[]> = {
  [N in T[number]['name']]: EveryHandler<ToolHandler<Extract<T[number], { name: N }>>>;
};
/** The handlers named by literal language-model tools in Contract. */
export type LanguageModelTools = LanguageModelToolHandlers<LanguageModelToolSchemas>;
