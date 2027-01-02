const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

#[derive(Debug)]
struct Tokens<'a> {
    sql: &'a str,
    at: usize,
}

const fn tokens(sql: &str) -> Tokens<'_> {
    Tokens { sql, at: 0 }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let bytes = self.sql.as_bytes();
        loop {
            let start = self.at;
            let byte = *bytes.get(start)?;
            let next = bytes.get(start.saturating_add(1)).copied();
            let end = match byte {
                b'\'' | b'"' | b'`' => past_quoted(bytes, start.saturating_add(1), byte),
                b'[' => past(bytes, start.saturating_add(1), b']'),
                b'-' if next == Some(b'-') => {
                    self.at = past(bytes, start, b'\n');
                    continue;
                }
                b'/' if next == Some(b'*') => {
                    self.at = past_comment(self.sql, start.saturating_add(2));
                    continue;
                }
                0xef if bytes.get(start..start.saturating_add(3)) == Some(BYTE_ORDER_MARK) => {
                    self.at = start.saturating_add(3);
                    continue;
                }
                _ if byte.is_ascii_whitespace() => {
                    self.at = start.saturating_add(1);
                    continue;
                }
                _ if in_word(byte) => bytes
                    .iter()
                    .skip(start)
                    .position(|byte| !in_word(*byte))
                    .map_or(bytes.len(), |length| start.saturating_add(length)),
                _ => start.saturating_add(1),
            };
            self.at = end;
            return self.sql.get(start..end);
        }
    }
}

const fn in_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}

fn past_quoted(bytes: &[u8], mut at: usize, quote: u8) -> usize {
    while let Some(&byte) = bytes.get(at) {
        at = at.saturating_add(1);
        if byte == quote {
            if bytes.get(at) == Some(&quote) {
                at = at.saturating_add(1);
                continue;
            }
            return at;
        }
    }
    bytes.len()
}

fn past(bytes: &[u8], from: usize, end: u8) -> usize {
    bytes
        .iter()
        .skip(from)
        .position(|byte| *byte == end)
        .map_or(bytes.len(), |length| {
            from.saturating_add(length).saturating_add(1)
        })
}

fn past_comment(sql: &str, from: usize) -> usize {
    sql.get(from..)
        .and_then(|rest| rest.find("*/"))
        .map_or(sql.len(), |length| {
            from.saturating_add(length).saturating_add(2)
        })
}

const READ_ONLY_PRAGMA_TVFS: &[&str] = &[
    "pragma_collation_list",
    "pragma_compile_options",
    "pragma_data_version",
    "pragma_database_list",
    "pragma_foreign_key_list",
    "pragma_freelist_count",
    "pragma_function_list",
    "pragma_index_info",
    "pragma_index_list",
    "pragma_index_xinfo",
    "pragma_module_list",
    "pragma_page_count",
    "pragma_pragma_list",
    "pragma_table_info",
    "pragma_table_list",
    "pragma_table_xinfo",
];

fn is(token: &str, words: &[&str]) -> bool {
    words.iter().any(|word| token.eq_ignore_ascii_case(word))
}

fn unquote(token: &str) -> &str {
    if let Some(inner) = token
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return inner;
    }
    if let Some(inner) = token
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
    {
        return inner;
    }
    if let Some(inner) = token
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return inner;
    }
    if let Some(inner) = token
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return inner;
    }
    token
}

pub(super) fn is_read_only_pragma_tvf(name: &str) -> bool {
    is(name, READ_ONLY_PRAGMA_TVFS)
}

fn is_mutating_pragma_name(name: &str) -> bool {
    name.get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("pragma_"))
        && !is_read_only_pragma_tvf(name)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Other,
    WithStart,
    WithExpectName,
    WithAfterName,
    WithAfterAs,
    WithAfterBody,
    FromExpectTable,
    FromAfterSchema,
    FromExpectQualifiedTable,
    FromAfterTable,
    FromExpectAlias,
    FromCondition,
}

#[derive(Clone, Copy)]
struct Frame {
    clause: Clause,
    at_start: bool,
    cte_base: usize,
}

fn is_from_terminator(token: &str) -> bool {
    is(
        token,
        &[
            "WHERE",
            "GROUP",
            "HAVING",
            "ORDER",
            "LIMIT",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "SELECT",
            "VALUES",
            "SET",
            "RETURNING",
        ],
    )
}

struct TableTracker<'a> {
    frames: Vec<Frame>,
    ctes: Vec<&'a str>,
}

impl<'a> TableTracker<'a> {
    fn new() -> Self {
        Self {
            frames: vec![Frame {
                clause: Clause::Other,
                at_start: true,
                cte_base: 0,
            }],
            ctes: Vec::new(),
        }
    }

    fn push_frame(&mut self, clause: Clause, at_start: bool) {
        self.frames.push(Frame {
            clause,
            at_start,
            cte_base: self.ctes.len(),
        });
    }

    fn set_clause(&mut self, clause: Clause) {
        if let Some(frame) = self.frames.last_mut() {
            frame.clause = clause;
        }
    }

    fn record_cte_name(&mut self, token: &'a str) {
        if !token.starts_with('\'') {
            self.ctes.push(unquote(token));
        }
        self.set_clause(Clause::WithAfterName);
    }

    fn step_other(&mut self, token: &'a str, at_start: bool) {
        if at_start && is(token, &["WITH"]) {
            self.set_clause(Clause::WithStart);
        } else if is(token, &["FROM"]) {
            self.set_clause(Clause::FromExpectTable);
        }
    }

    fn step_from_table(&mut self, token: &'a str, peek: Option<&'a str>, qualified: bool) -> bool {
        if !qualified && peek == Some(".") {
            self.set_clause(Clause::FromAfterSchema);
            return false;
        }
        self.set_clause(Clause::FromAfterTable);
        let table = unquote(token);
        let has_args = peek == Some("(");
        let shadowed =
            !qualified && !has_args && self.ctes.iter().any(|cte| cte.eq_ignore_ascii_case(table));
        !shadowed && is_mutating_pragma_name(table)
    }

    fn step_from_after_table(&mut self, token: &'a str) {
        if token == "," || is(token, &["JOIN"]) {
            self.set_clause(Clause::FromExpectTable);
        } else if is(token, &["AS"]) {
            self.set_clause(Clause::FromExpectAlias);
        } else if is(token, &["ON", "USING"]) {
            self.set_clause(Clause::FromCondition);
        } else if is_from_terminator(token) {
            self.set_clause(Clause::Other);
        }
    }

    fn push_paren(&mut self, peek: Option<&'a str>) {
        let clause = self.frames.last().map_or(Clause::Other, |f| f.clause);
        match clause {
            Clause::Other => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.at_start = false;
                }
                self.push_frame(Clause::Other, true);
            }
            Clause::WithStart | Clause::WithExpectName | Clause::WithAfterBody => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.clause = Clause::Other;
                    frame.at_start = false;
                }
                self.push_frame(Clause::Other, true);
            }
            Clause::WithAfterName => {
                self.push_frame(Clause::Other, false);
            }
            Clause::WithAfterAs => {
                self.set_clause(Clause::WithAfterBody);
                self.push_frame(Clause::Other, true);
            }
            Clause::FromExpectTable => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.clause = Clause::FromAfterTable;
                    frame.at_start = false;
                }
                let inner = if peek.is_some_and(|next| is(next, &["SELECT", "WITH", "VALUES"])) {
                    Clause::Other
                } else {
                    Clause::FromExpectTable
                };
                self.push_frame(inner, true);
            }
            Clause::FromAfterSchema
            | Clause::FromExpectQualifiedTable
            | Clause::FromExpectAlias => {
                self.set_clause(Clause::FromAfterTable);
                self.push_frame(Clause::Other, true);
            }
            Clause::FromAfterTable | Clause::FromCondition => {
                self.push_frame(Clause::Other, true);
            }
        }
    }

    fn observe(&mut self, token: &'a str, peek: Option<&'a str>) -> bool {
        if token == ")" {
            if self.frames.len() > 1
                && let Some(popped) = self.frames.pop()
            {
                self.ctes.truncate(popped.cte_base);
            }
            return false;
        }
        if token == "(" {
            self.push_paren(peek);
            return false;
        }
        let (clause, at_start) = self
            .frames
            .last_mut()
            .map_or((Clause::Other, false), |frame| {
                let was_start = frame.at_start;
                frame.at_start = false;
                (frame.clause, was_start)
            });
        match clause {
            Clause::Other => {
                self.step_other(token, at_start);
                false
            }
            Clause::WithStart => {
                if is(token, &["RECURSIVE"]) {
                    self.set_clause(Clause::WithExpectName);
                } else {
                    self.record_cte_name(token);
                }
                false
            }
            Clause::WithExpectName => {
                self.record_cte_name(token);
                false
            }
            Clause::WithAfterName => {
                if is(token, &["AS"]) {
                    self.set_clause(Clause::WithAfterAs);
                } else {
                    self.set_clause(Clause::Other);
                    self.step_other(token, false);
                }
                false
            }
            Clause::WithAfterAs => {
                if !is(token, &["NOT", "MATERIALIZED"]) {
                    self.set_clause(Clause::Other);
                    self.step_other(token, false);
                }
                false
            }
            Clause::WithAfterBody => {
                if token == "," {
                    self.set_clause(Clause::WithExpectName);
                } else {
                    self.set_clause(Clause::Other);
                    self.step_other(token, false);
                }
                false
            }
            Clause::FromExpectTable => self.step_from_table(token, peek, false),
            Clause::FromAfterSchema => {
                if token == "." {
                    self.set_clause(Clause::FromExpectQualifiedTable);
                } else {
                    self.set_clause(Clause::FromAfterTable);
                    self.step_from_after_table(token);
                }
                false
            }
            Clause::FromExpectQualifiedTable => self.step_from_table(token, peek, true),
            Clause::FromAfterTable => {
                self.step_from_after_table(token);
                false
            }
            Clause::FromExpectAlias => {
                self.set_clause(Clause::FromAfterTable);
                false
            }
            Clause::FromCondition => {
                if token == "," || is(token, &["JOIN"]) {
                    self.set_clause(Clause::FromExpectTable);
                } else if is_from_terminator(token) {
                    self.set_clause(Clause::Other);
                }
                false
            }
        }
    }
}

#[cfg(all(feature = "native", feature = "fault-injection"))]
pub(super) fn uses_mutating_pragma_tvf(sql: &str) -> bool {
    let mut tracker = TableTracker::new();
    let mut rest = tokens(sql).peekable();
    while let Some(token) = rest.next() {
        if token == ";" {
            break;
        }
        if tracker.observe(token, rest.peek().copied()) {
            return true;
        }
    }
    false
}

fn is_named_parameter(token: &str) -> bool {
    token.starts_with(['$', '@', '#', ':'])
}

fn is_load_extension_call(token: &str, peek: Option<&str>) -> bool {
    !token.starts_with('\'') && is(unquote(token), &["load_extension"]) && peek == Some("(")
}

pub(super) fn may_read(sql: &str) -> bool {
    tokens(sql)
        .next()
        .is_some_and(|first| is(first, &["SELECT", "WITH", "VALUES"]))
}

pub(super) fn only_reads(sql: &str) -> bool {
    if !may_read(sql) {
        return false;
    }
    let mut tracker = TableTracker::new();
    let mut rest = tokens(sql).peekable();
    while let Some(token) = rest.next() {
        if token == ";" {
            return rest.next().is_none();
        }
        let peek = rest.peek().copied();
        if is_named_parameter(token)
            || is(token, &["INSERT", "UPDATE", "DELETE"])
            || is(token, &["REPLACE"]) && peek != Some("(")
            || is_load_extension_call(token, peek)
            || tracker.observe(token, peek)
        {
            return false;
        }
    }
    true
}

#[must_use]
pub fn controls_transaction(sql: &str) -> bool {
    let mut begins = true;
    tokens(sql).any(|token| {
        let first = std::mem::replace(&mut begins, token == ";");
        is_named_parameter(token)
            || is(token, &["ROLLBACK"])
            || first && is(token, &["BEGIN", "COMMIT", "END", "SAVEPOINT", "RELEASE"])
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::only_reads;

    #[test]
    fn only_reads_rejects_mutating_pragma_tvfs_and_allows_benign_reads() {
        let blocked = [
            "SELECT * FROM pragma_optimize",
            "SELECT * FROM pragma_optimize(0x10002)",
            "SELECT * FROM PRAGMA_OPTIMIZE(0x10002)",
            "SELECT * FROM main.pragma_optimize(0x10002)",
            "SELECT * FROM \"pragma_optimize\"(0x10002)",
            "SELECT * FROM `pragma_optimize`(0x10002)",
            "SELECT * FROM [pragma_optimize](0x10002)",
            "SELECT * FROM 'pragma_optimize'(0x10002)",
            "SELECT * FROM 'pragma_optimize'",
            "SELECT * FROM /*c*/pragma_optimize(0x10002)",
            "WITH t AS (SELECT * FROM pragma_optimize) SELECT * FROM t",
            "WITH pragma_optimize AS (SELECT 1) SELECT * FROM main.pragma_optimize(0x10002)",
            "WITH pragma_optimize AS (SELECT 1) SELECT * FROM pragma_optimize(0x10002)",
            "SELECT * FROM (WITH pragma_optimize AS (SELECT 1) SELECT * FROM pragma_optimize), pragma_optimize",
            "SELECT * FROM item a JOIN item b ON a.id = b.id, pragma_optimize(0x10002)",
            "SELECT * FROM (item, pragma_optimize(0x10002))",
            "SELECT * FROM ((pragma_optimize(0x10002)))",
            "VALUES ((SELECT count(*) FROM pragma_optimize(0x10002)))",
            "SELECT 1 AS with FROM pragma_optimize(0x10002)",
            "SELECT 1 with FROM pragma_optimize(0x10002)",
            "SELECT with pragma_optimize FROM (SELECT 1 AS with) UNION SELECT 1 FROM pragma_optimize",
            "VALUES ((SELECT 1 AS with FROM pragma_optimize(0x10002)))",
            "SELECT * FROM item window, pragma_optimize(0x10002)",
            "SELECT * FROM item window JOIN pragma_optimize(0x10002)",
            "SELECT * FROM item a JOIN item b ON a.window = b.window JOIN pragma_optimize(0x10002)",
            "SELECT * FROM item INDEXED BY window, pragma_optimize(0x10002)",
            "SELECT * FROM (WITH RECURSIVE recursive(x) AS (SELECT 1) SELECT 1), pragma_optimize(0x10002)",
            "SELECT * FROM (WITH RECURSIVE recursive(x) AS (SELECT 1) SELECT 1) JOIN pragma_optimize(0x10002)",
            "SELECT * FROM pragma_wal_checkpoint",
            "SELECT * FROM pragma_incremental_vacuum",
            "SELECT * FROM pragma_journal_mode",
            "SELECT * FROM pragma_page_size",
            "SELECT load_extension('mod')",
            "SELECT \"load_extension\"('mod')",
        ];
        norn_testkit::finite::check_property(blocked, |sql| {
            assert!(!only_reads(sql), "expected write classification: {sql}");
        });

        let allowed = [
            "SELECT 'pragma_optimize'",
            "SELECT id FROM item WHERE note = 'pragma_optimize'",
            "SELECT 'pragma_wal_checkpoint'",
            "SELECT 'pragma_custom_value'",
            "SELECT \"pragma_mode\" FROM config",
            "SELECT id AS pragma_flag FROM item",
            "SELECT id FROM item AS pragma_alias",
            "SELECT id FROM item pragma_alias",
            "WITH pragma_rows AS (SELECT id FROM item) SELECT * FROM pragma_rows",
            "WITH RECURSIVE pragma_rows(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM pragma_rows WHERE n < 3) SELECT n FROM pragma_rows",
            "SELECT sum(1) OVER w FROM item WINDOW w AS (ORDER BY id)",
            "SELECT 'it''pragma_optimize'",
            "SELECT 'load_extension'",
            "SELECT name FROM pragma_table_info('item', 'main')",
            "SELECT name FROM pragma_table_xinfo('item', 'main')",
            "SELECT name FROM pragma_table_list",
            "SELECT id FROM pragma_foreign_key_list('item', 'main')",
            "SELECT name FROM pragma_index_list('item', 'main')",
            "SELECT name FROM pragma_index_info('idx', 'main')",
            "SELECT name FROM pragma_index_xinfo('idx', 'main')",
            "SELECT name FROM pragma_database_list",
            "SELECT name FROM pragma_collation_list",
            "SELECT * FROM pragma_compile_options",
            "SELECT * FROM pragma_function_list",
            "SELECT * FROM pragma_module_list",
            "SELECT * FROM pragma_pragma_list",
            "SELECT * FROM pragma_data_version",
            "SELECT * FROM pragma_page_count",
            "SELECT * FROM pragma_freelist_count",
            "SELECT id FROM item",
        ];
        norn_testkit::finite::check_property(allowed, |sql| {
            assert!(only_reads(sql), "expected read classification: {sql}");
        });
    }
}
