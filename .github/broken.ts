const [crate, part = "1/1"] = process.argv.slice(2)
const [shard, shards] = part.split("/").map(Number)
const cell = "crates/norn-cell/src/search/follow.rs"
const actor = "crates/norn-cell-rivet/src/search_follow.rs"
const search = "crates/norn-cell-rivet/src/search_actor.rs"
const access = "crates/norn-cell-rivet/src/access.rs"
const manifest = "crates/norn-cell/src/search/manifest.rs"
const versions: Record<string, [string, string, string, string][]> = {
  cell: [
    ["a position is checked against the older commit", cell, "receipt_hash(&reader, known.head)? == known.receipt", "known.through <= head"],
    ["new definitions are not noticed", cell, "known.definitions == definitions && known.head <= head", "known.head <= head"],
    ["answers have no size limit", cell, "self.bytes.saturating_add(bytes) <= self.limits.bytes", "self.bytes <= usize::MAX"],
    ["a removal is not counted", cell, "(None, Some(removed)) => written(&removed.object_type)", "(None, Some(removed)) if removed.version < u64::MAX => 0, (None, Some(removed)) => written(&removed.object_type)"],
    ["quotes are counted once", cell, "b'\"' | b'\\\\' |", "b'\\\\' |"],
    ["marked fields are taken", cell, "|| !unmarked(&field)", ""],
    ["a cut commit starts at its next row", cell, ".skip(skipped)", ".skip(skipped.saturating_add(usize::from(skipped > 0)))"],
    ["an answer reads any number of receipts", cell, "if read >= self.limits.receipts.max(1) {", "if read == usize::MAX {"],
    ["one record has no size limit", cell, "with > BYTES_PER_RECORD", "value.len() > BYTES_PER_RECORD"],
    ["a first list follows new records", cell, ".filter(|id| *id <= until)", ""],
    ["a record under a new type leaves its old entry", cell, "row.version == 0 || record.object_type == row.object_type", "row.version == 0 || !record.object_type.is_empty()"],
  ],
  runner: [
    ["a rebuild keeps old removals", actor, "            next.tombstones.clear();\n", ""],
    ["a rebuild keeps old segments", actor, "next.segments.drain(..).map", "next.segments.clone().into_iter().map"],
    ["a merge drops a segment", actor, "part.segments.clone_from(&small);", "part.segments = small.iter().skip(1).cloned().collect();"],
    ["a merge keeps removed records", actor, "        let documents = SearchSnapshot::open(self, &part)\n", "        part.tombstones.clear();\n        let documents = SearchSnapshot::open(self, &part)\n"],
    ["a new segment is not announced before it is stored", actor, "            replaced.push(entry.object_path.clone());\n", ""],
    ["leftovers stay after a stop", actor, "            self.recover_segments(current.as_ref()).await?;\n            let readable = current", "            let readable = current"],
    ["a search answers although catching up failed", actor, "Ok(Ok(Err(_)) | Err(_)) => Err(Behind::Failed)", "Ok(Ok(Err(_)) | Err(_)) => Ok(())"],
    ["a search answers after the time limit", actor, "Ok(Ok(Ok(()))) => Ok(()),\n            Err(_) |", "Ok(Ok(Ok(()))) | Err(_) => Ok(()),\n           "],
    ["a search reads an unfinished list", search, "        whole(manifest)?;\n", ""],
    ["the manifest names removed records", search, "    manifest.tombstones.clear();\n    manifest\n", "    manifest\n"],
    ["a search reads what one of several answers left", cell, "self.listed_to.is_none() && self.through >= self.head", "self.listed_to.is_none()"],
    ["an older manifest is built on", actor, "if read(&self.load_manifest().await?) != read(&current) {", "if read(&self.load_manifest().await?).is_some_and(|it| it.is_empty()) {"],
    ["a merge replaces other segments", actor, ".position(|segments| segments == small)", ".position(|segments| segments.len() == small.len())"],
    ["a segment name can be taken", actor, 'format!("{kind}-g{generation:08}-{parent}")', '{ let _parent = parent; format!("{kind}-g{generation:08}") }'],
    ["damage is found and forgotten", actor, "self.damaged.load(Ordering::Acquire)", "self.damaged.load(Ordering::Acquire) && false"],
    ["damage is forgotten when the cell does not answer", actor, "self.damaged.load(Ordering::Acquire)", "self.damaged.swap(false, Ordering::AcqRel)"],
    ["damage is never cleared", actor, "self.damaged.store(false, Ordering::Release);", ""],
    ["a lost file is no damage", search, "matches!(held, Err(BlobError::NotFound(_)))", "matches!(held, Err(BlobError::Internal(_)))"],
    ["a cut file is no damage", search, "held.is_ok_and(|held| held < range.end)", "held.is_ok_and(|held| held > range.end && held < range.end)"],
    ["a search reads an unfinished list of its own", cell, "self.listed_to.is_none() && self.through >= self.head", "self.through >= self.head"],
    ["a catch-up run has no end", actor, "(now.listed_to.is_none() && now.through >= reached)", "now.is_finished()"],
    ["rebuilds keep a catch-up run going", actor, "rebuilt_again || (now", "(!rebuilt_again || now.through > 0) && (now"],
    ["a replaced file counts as damage", search, "if lost && self.is_named(object_path).await {", "if lost {"],
    ["a rebuild must keep every deletion", manifest, "if !rebuilt && !retains_deletion", "if !retains_deletion"],
    ["a deletion misses a record under another spelling", actor, "held.contains_key(&composed_key(&gone.object_type, &gone.object_id))", "held.contains_key(&(gone.object_type.clone(), gone.object_id.clone()))"],
    ["a refused block is no damage", search, "        self.damaged.store(true, Ordering::Release);\n        let mut stats", "        let mut stats"],
    ["a hidden stored field counts in a word search", access, "if !hidden.is_empty() {\n                restricted.insert(", "if hidden.len() > 1 {\n                restricted.insert("],
    ["a hidden field that is not stored hides the record", access, ".filter(|field| self.restricted.contains(*field))\n            .cloned()\n            .collect()", ".chain(&self.restricted)\n            .filter(|field| self.restricted.contains(*field))\n            .cloned()\n            .collect()"],
    ["compaction keeps older word rules", search, "        next.analyzer = AnalyzerPin::default();\n", ""],
    ["a search reads older word rules", search, "        manifest.check_analyzer()?;\n", ""],
    ["following goes on with older word rules", actor, "manifest.check_analyzer().is_ok() && !crowded", "!crowded"],
    ["a merge takes the whole index", actor, " || with > MOST_MERGED_BYTES", ""],
  ],
}
const runs = {
  cell: { cwd: ".", args: ["test", "--locked", "-p", "norn-cell", "--lib", "search_follow"] },
  runner: { cwd: "crates/norn-cell-rivet", args: ["test", "--locked", "--lib", "--", "search_follow", "access::tests"] },
}[crate]!
const test = () => {
  const ran = Bun.spawnSync(["cargo", ...runs.args], { cwd: runs.cwd, stdout: "pipe", stderr: "pipe" })
  const text = ran.stdout.toString() + ran.stderr.toString()
  return { text, built: /running [1-9]\d* tests?/.test(text), passed: ran.exitCode === 0 }
}
const real = test()
console.log(real.text.split("\n").slice(-25).join("\n"))
if (!real.built || !real.passed) process.exit(1)
let bad = 0
for (const [place, [name, file, from, to]] of versions[crate]!.entries()) {
  if (place % shards !== shard - 1) continue
  const text = await Bun.file(file).text()
  if (text.split(from).length !== 2) { console.log("NOT APPLIED", name); bad++; continue }
  await Bun.write(file, text.replace(from, () => to))
  const seen = test()
  await Bun.write(file, text)
  const verdict = !seen.built ? "NOT BUILT" : seen.passed ? "PASSED" : "fails as it should"
  if (verdict !== "fails as it should") { bad++; console.log(seen.text.split("\n").slice(-30).join("\n")) }
  console.log(`${verdict}: ${name}`)
}
process.exit(bad ? 1 : 0)
