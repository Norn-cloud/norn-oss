// A backup publish switches the visible manifest only after a complete copy.
// Restore admits a proven cut into an absent target. Older readers fail closed
// when the storage stamp exceeds the format they can read.
module backup_restore_watermark {
  type Image = { rows: List[int], watermark: int, format: int }
  type State = { source: Image, staged: Image, manifest: Image, target: Image,
    copying: bool, published: bool, restoring: bool, installed: bool,
    served: bool, reader: int }
  var state: State
  var before: State
  pure val empty: Image = { rows: [], watermark: 0, format: 1 }
  pure val initial: State = { source: empty, staged: empty, manifest: empty, target: empty,
    copying: false, published: false, restoring: false, installed: false,
    served: false, reader: 1 }

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, release: int, payload: int): bool = {
    val s = { ...state, served: false, reader: release }
    val updated = if (kind == "commit" and release >= s.source.format) {
      ...s, source: { rows: s.source.rows.append(payload), format: release,
        watermark: s.source.watermark + 1 }
    } else if (kind == "snapshot") { ...s, staged: s.source, copying: true }
    else if (kind == "publish" and s.copying) {
      ...s, manifest: s.staged, published: true, copying: false }
    else if (kind == "restore" and s.published and not(s.installed)
      and release >= s.manifest.format) {
      ...s, target: { ...s.manifest, format: release }, restoring: true }
    else if (kind == "install" and s.restoring) { ...s, restoring: false, installed: true }
    else if (kind == "read" and s.installed) { ...s, served: release >= s.target.format }
    else if (kind == "crash") { ...s, copying: false, restoring: false,
      target: if (s.installed) s.target else empty }
    else s
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("commit", "snapshot", "publish", "restore", "install", "read", "crash").oneOf()
    nondet release = 1.to(2).oneOf()
    nondet payload = 1.to(2).oneOf()
    submit(kind, release, payload)
  }

  pure def prefix(img: Image, source: Image): bool =
    img.watermark == img.rows.length() and img.rows == source.rows.slice(0, img.watermark)
  def crashConsistent = state.source.watermark == state.source.rows.length()
    and (state.published implies prefix(state.manifest, state.source))
    and (state.installed implies prefix(state.target, state.source))
  def monotone = state.source.watermark >= before.source.watermark
    and state.source.format >= before.source.format
    and state.manifest.watermark >= before.manifest.watermark
    and state.manifest.format >= before.manifest.format
    and (before.installed implies state.target == before.target and state.installed)
  def releaseFence = (state.served implies state.installed and state.reader >= state.target.format)
    and (not(before.installed) and state.installed implies
      before.restoring and state.target == before.target)
  def invariant = crashConsistent and monotone and releaseFence
  temporal safety = always(invariant)
}
