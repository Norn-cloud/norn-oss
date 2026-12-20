import hashlib
import json
import pathlib
import re
import subprocess
import sys
import unittest

import upstream
from snapshot import LEAN, capture


ALLOWED_AXIOMS = frozenset({"Classical.choice", "propext", "Quot.sound"})


def _is_ident_start(ch):
    return (ch.isalpha() or ch == "_") and ch not in "λΠΣ"


def _is_ident_continue(ch):
    return ch.isalnum() or ch in "_'?!"


def _skip_ws_and_comments(text, pos):
    n = len(text)
    while pos < n:
        if text[pos].isspace():
            pos += 1
        elif text.startswith("--", pos):
            end = text.find("\n", pos)
            pos = n if end < 0 else end + 1
        elif text.startswith("/-", pos):
            cdepth = 1
            pos += 2
            while pos < n and cdepth:
                if text.startswith("/-", pos):
                    cdepth += 1
                    pos += 2
                elif text.startswith("-/", pos):
                    cdepth -= 1
                    pos += 2
                else:
                    pos += 1
            if cdepth:
                raise ValueError("unclosed comment")
        else:
            break
    return pos


def lean_code(text):
    code = []
    pos = 0
    depth = 0
    in_ident = False
    while pos < len(text):
        if text.startswith("/-", pos):
            if depth == 0:
                code.append(" ")
                in_ident = False
            depth += 1
            pos += 2
        elif depth and text.startswith("-/", pos):
            depth -= 1
            pos += 2
            in_ident = False
        elif depth:
            if text[pos] == "\n":
                code.append("\n")
            pos += 1
        elif text.startswith("--", pos):
            end = text.find("\n", pos)
            pos = len(text) if end < 0 else end
            in_ident = False
        elif text[pos] == "«":
            end = text.find("»", pos + 1)
            if end < 0:
                raise ValueError("unclosed guillemet identifier")
            inner = text[pos + 1:end]
            code.append("«»" + "\n" * inner.count("\n"))
            pos = end + 1
            in_ident = True
        elif text[pos] == "!":
            nxt = _skip_ws_and_comments(text, pos + 1)
            if nxt < len(text) and text[nxt] == '"':
                raise ValueError("interpolated string literal is not allowed")
            if nxt < len(text) and text[nxt] == "r":
                hash_end = nxt + 1
                while hash_end < len(text) and text[hash_end] == "#":
                    hash_end += 1
                if hash_end < len(text) and text[hash_end] == '"':
                    raise ValueError("interpolated raw string literal is not allowed")
            code.append(text[pos])
            pos += 1
        elif text[pos] == "r":
            hash_end = pos + 1
            while hash_end < len(text) and text[hash_end] == "#":
                hash_end += 1
            if hash_end < len(text) and text[hash_end] == '"':
                if in_ident:
                    raise ValueError("ambiguous raw string literal is not allowed")
                closer = '"' + "#" * (hash_end - pos - 1)
                end = text.find(closer, hash_end + 1)
                if end < 0:
                    raise ValueError("unclosed raw string")
                inner = text[hash_end + 1:end]
                code.append('""' + "\n" * inner.count("\n"))
                pos = end + len(closer)
                in_ident = False
            else:
                code.append(text[pos])
                pos += 1
                in_ident = True
        elif text[pos] == "'":
            if text.startswith(('"\'', '\\"\''), pos + 1):
                raise ValueError("quote character literal is not allowed")
            if not in_ident:
                end = pos + 1
                if end < len(text) and text[end] == "\\":
                    end += 2
                    while end < len(text) and text[end] not in ("'", "\n"):
                        end += 1
                    if end < len(text) and text[end] == "'":
                        pos = end + 1
                        code.append("''")
                        in_ident = False
                        continue
                elif end + 1 < len(text) and text[end] not in ("'", "\n") and text[end + 1] == "'":
                    pos = end + 2
                    code.append("''")
                    in_ident = False
                    continue
            code.append(text[pos])
            pos += 1
        elif text[pos] == '"':
            pos += 1
            newlines = 0
            while pos < len(text) and text[pos] != '"':
                if text[pos] == "{":
                    raise ValueError("braces in string literal are not allowed")
                if text[pos] == "\\":
                    if pos + 1 < len(text) and text[pos + 1] == "{":
                        raise ValueError("braces in string literal are not allowed")
                    if pos + 1 < len(text) and text[pos + 1] == "\n":
                        newlines += 1
                    pos += 2
                else:
                    if text[pos] == "\n":
                        newlines += 1
                    pos += 1
            if pos >= len(text):
                raise ValueError("unclosed string")
            pos += 1
            code.append('""' + "\n" * newlines)
            in_ident = False
        else:
            ch = text[pos]
            code.append(ch)
            in_ident = _is_ident_continue(ch) if in_ident else _is_ident_start(ch)
            pos += 1
    if depth:
        raise ValueError("unclosed comment")
    return "".join(code)


IDENT = r"[A-Za-z_][A-Za-z0-9_]*"
QUALIFIED = rf"{IDENT}(?:\.{IDENT})*"
FORBIDDEN_DECL_RE = re.compile(
    r"@\[|#eval\b|\b(?:"
    r"attribute|private|protected|unsafe|partial|scoped|local|meta|mutual|lemma|"
    r"macro|macro_rules|elab|elab_rules|syntax|declare_syntax_cat|notation|"
    r"prefix|infix|infixl|infixr|postfix|run_cmd|run_meta|run_elab|run_tac|by_elab|"
    r"initialize|builtin_initialize|builtin_syntax|builtin_elab|builtin_macro|"
    r"builtin_macro_rules|set_option|command_rules|tactic_rules"
    r")\b"
)
NONCOMPUTABLE_DEF_RE = re.compile(rf"^noncomputable def {IDENT}(?:\s|:|$)")
SCOPE_RE = re.compile(r"\b(?:namespace|section|end)\b")
NAMESPACE_RE = re.compile(rf"namespace ({QUALIFIED})\s*")
SECTION_RE = re.compile(rf"section(?:\s+({QUALIFIED}))?\s*")
END_RE = re.compile(rf"end(?:\s+({QUALIFIED}))?\s*")
THEOREM_WORD_RE = re.compile(r"\btheorem\b")
THEOREM_DECL_RE = re.compile(rf"^theorem ({IDENT})(?:\s|:|$)")
PRINT_AXIOMS_RE = re.compile(rf"#print axioms (Norn(?:\.{IDENT})+)\s*")
AXIOM_HEADER = re.compile(
    rf"^\s*(?:'({QUALIFIED})'|({QUALIFIED}))\s+(?:depends on axioms: \[([^\]]*)\]|does not depend on any axioms)\s*$"
)
AXIOM_NAME = re.compile(rf"^{QUALIFIED}$")
DIAG_RE = re.compile(r"(?m)^([^:\n]+):(\d+):(\d+):\s*(error|warning|info):\s*(.*)$")
MISMATCH_BODY_RE = re.compile(
    r"(?s)^(?P<expr>.*?)\bhas type\b(?P<actual>.*?)\bbut is expected to have type\b(?P<expected>.*)$"
)


def extract_theorems(stripped_files):
    declared = set()
    for path, code in stripped_files:
        scopes = []
        for line_no, line in enumerate(code.splitlines(), 1):
            if FORBIDDEN_DECL_RE.search(line):
                raise ValueError(f"{path.name}:{line_no}: unsupported declaration syntax: {line.strip()}")
            if re.search(r"\bnoncomputable\b", line):
                if not NONCOMPUTABLE_DEF_RE.match(line) or THEOREM_WORD_RE.search(line):
                    raise ValueError(f"{path.name}:{line_no}: unsupported noncomputable declaration: {line.strip()}")
            if SCOPE_RE.search(line):
                if match := NAMESPACE_RE.fullmatch(line):
                    if "_root_" in match.group(1).split("."):
                        raise ValueError(f"{path.name}:{line_no}: invalid namespace: {line.strip()}")
                    scopes.append(("namespace", match.group(1)))
                elif match := SECTION_RE.fullmatch(line):
                    scopes.append(("section", match.group(1)))
                elif match := END_RE.fullmatch(line):
                    if not scopes:
                        raise ValueError(f"{path.name}:{line_no}: unmatched end: {line.strip()}")
                    _, opened = scopes.pop()
                    if opened != match.group(1):
                        raise ValueError(f"{path.name}:{line_no}: mismatched end {match.group(1)} for {opened}")
                else:
                    raise ValueError(f"{path.name}:{line_no}: unsupported scope directive: {line.strip()}")
                continue
            if THEOREM_WORD_RE.search(line):
                match = THEOREM_DECL_RE.match(line)
                if not match or len(THEOREM_WORD_RE.findall(line)) != 1 or match.group(1) == "_root_":
                    raise ValueError(f"{path.name}:{line_no}: unsupported theorem declaration: {line.strip()}")
                ns = [name for kind, name in scopes if kind == "namespace"]
                full_name = ".".join((*ns, match.group(1)))
                if full_name in declared:
                    raise ValueError(f"duplicate theorem declaration: {full_name}")
                declared.add(full_name)
        if scopes:
            raise ValueError(f"{path.name}: unclosed scope: {scopes[-1][1]}")
    return declared


def extract_required_axioms(audit_code):
    required = set()
    for line_no, line in enumerate(audit_code.splitlines(), 1):
        if not re.search(r"#print\b", line):
            continue
        match = PRINT_AXIOMS_RE.fullmatch(line)
        if match is None:
            raise ValueError(f"Audit.lean:{line_no}: unsupported #print directive: {line.strip()}")
        name = match.group(1)
        if name in required:
            raise ValueError(f"Audit.lean:{line_no}: duplicate #print axioms for {name}")
        required.add(name)
    return required


def parse_axiom_report(output):
    parsed = {}
    lines = iter(output.splitlines())
    for line in lines:
        if not line.strip():
            continue
        if " depends on axioms: [" in line:
            while line.rstrip().endswith(","):
                continuation = next(lines, "")
                if not continuation.strip():
                    raise ValueError(f"truncated axiom list: {line}")
                line += "\n" + continuation
        match = AXIOM_HEADER.fullmatch(line)
        if match is None:
            raise ValueError(f"malformed axiom line: {line}")
        name = match.group(1) or match.group(2)
        if name in parsed:
            raise ValueError(f"duplicate axiom report for {name}")
        raw_axioms = match.group(3)
        if raw_axioms is None:
            parsed[name] = set()
            continue
        items = [item.strip() for item in raw_axioms.split(",")]
        if not items or any(not AXIOM_NAME.fullmatch(item) for item in items):
            raise ValueError(f"malformed axiom list for {name}: {line}")
        axioms = set(items)
        if len(axioms) != len(items):
            raise ValueError(f"duplicate axiom in report for {name}: {line}")
        parsed[name] = axioms
    return parsed


def check_swapped_failure(swapped_path, expected_swaps, returncode, failure):
    if returncode == 0 or not expected_swaps:
        return False
    matches = list(DIAG_RE.finditer(failure))
    if len(matches) != len(expected_swaps) or failure[:matches[0].start()].strip():
        return False
    seen_lines = set()
    expected_path = str(swapped_path)
    for idx, match in enumerate(matches):
        path, line_text, _, severity, first_line = match.groups()
        line_no = int(line_text)
        if (path != expected_path or severity != "error"
                or line_no not in expected_swaps or line_no in seen_lines):
            return False
        if not re.match(r"(?i)^(?:application )?type mismatch\b", first_line):
            return False
        seen_lines.add(line_no)
        body_end = matches[idx + 1].start() if idx + 1 < len(matches) else len(failure)
        body = failure[match.end():body_end]
        if re.search(r"(?im)^\s*(?:error|warning|info):", body):
            return False
        parts = MISMATCH_BODY_RE.fullmatch(first_line + body)
        if parts is None:
            return False
        goal, other_theorem, other_goal = expected_swaps[line_no]
        expr, actual, expected_type = parts.group("expr"), parts.group("actual"), parts.group("expected")
        if not re.search(rf"\b{re.escape(other_theorem)}\b", expr):
            return False
        if (not re.search(rf"\b{re.escape(other_goal)}Rules\b", actual)
                or not re.search(rf"\b{re.escape(other_goal)}\b", actual)):
            return False
        if (not re.search(rf"\b{re.escape(goal)}Rules\b", expected_type)
                or not re.search(rf"\b{re.escape(goal)}\b", expected_type)):
            return False
    return seen_lines == set(expected_swaps)


def parser_fixture_check():
    valid_axioms = (
        ("'Norn.Assurance.wrapped' depends on axioms: [propext,\n Classical.choice,\nQuot.sound]",
         {"Norn.Assurance.wrapped": {"propext", "Classical.choice", "Quot.sound"}}),
        ("'Norn.Assurance.clean' does not depend on any axioms", {"Norn.Assurance.clean": set()}),
        ("'Norn.Assurance.standard' depends on axioms: [propext, Classical.choice]",
         {"Norn.Assurance.standard": {"propext", "Classical.choice"}}),
        ("Norn.Assurance.unquoted depends on axioms: [sorryAx]", {"Norn.Assurance.unquoted": {"sorryAx"}}),
        ("'Norn.Assurance.a' does not depend on any axioms\n\nNorn.Assurance.b depends on axioms: [propext]\n",
         {"Norn.Assurance.a": set(), "Norn.Assurance.b": {"propext"}}),
    )
    for output, expected in valid_axioms:
        try:
            if parse_axiom_report(output) != expected:
                return False
        except ValueError:
            return False
    invalid_axioms = (
        "'Norn.Assurance.dup' depends on axioms: [sorryAx]\n'Norn.Assurance.dup' does not depend on any axioms",
        "'Norn.Assurance.dup' depends on axioms: [propext]\nNorn.Assurance.dup does not depend on any axioms",
        "'Norn.Assurance.ok' does not depend on any axioms\nwarning: stray output",
        "'Norn.Assurance.empty' depends on axioms: []",
        "'Norn.Assurance.trailing' depends on axioms: [propext, ]",
        "'Norn.Assurance.repeat' depends on axioms: [propext, propext]",
        "'Norn.Assurance.space' depends on axioms: [propext Classical.choice]",
        "'Norn.Assurance.truncated' depends on axioms: [propext",
        "'Norn.Assurance.wrap' depends on axioms: [propext,\nwarning: stray output\nQuot.sound]",
        "'Norn.Assurance.wrap' depends on axioms: [propext,\npropext]",
        "'Norn.Assurance.wrap' depends on axioms: [propext,\n'Norn.Assurance.missing' depends on axioms: [Quot.sound]",
        "'Norn.Assurance.wrap' depends on axioms: [propext,\n",
        "bad name depends on axioms: [propext]",
    )
    for output in invalid_axioms:
        try:
            parse_axiom_report(output)
        except ValueError:
            continue
        return False
    try:
        valid_decls = extract_theorems([
            (pathlib.Path("A.lean"), "namespace Norn.Assurance\nnamespace Sub\ntheorem ok : True := trivial\nend Sub\nend Norn.Assurance\n"),
            (pathlib.Path("B.lean"), "namespace Norn.Assurance.Other\ntheorem ok : True := trivial\nend Norn.Assurance.Other\n"),
        ])
    except ValueError:
        return False
    if valid_decls != {"Norn.Assurance.Sub.ok", "Norn.Assurance.Other.ok"}:
        return False
    invalid_decls = (
        [(pathlib.Path("Bad.lean"), "namespace Norn.Assurance\n  theorem indented : True := trivial\nend Norn.Assurance\n")],
        [(pathlib.Path("Bad.lean"), "namespace Norn.Assurance\n@[simp]\ntheorem attr : True := trivial\nend Norn.Assurance\n")],
        [(pathlib.Path("Bad.lean"), "namespace Norn.Assurance\nprivate theorem hidden : True := trivial\nend Norn.Assurance\n")],
        [(pathlib.Path("Bad.lean"), "namespace Norn.Assurance\nlemma alt : True := trivial\nend Norn.Assurance\n")],
        [(pathlib.Path("Bad.lean"), "namespace Norn.Assurance\ntheorem Sub.dotted : True := trivial\nend Norn.Assurance\n")],
        [(pathlib.Path("Bad.lean"), "macro_rules | `(#print axioms $_) => `(())\n")],
        [(pathlib.Path("Bad.lean"), "elab \"#print\" \"axioms\" id:ident : command => pure ()\n")],
        [(pathlib.Path("Bad.lean"), "syntax \"#print\" \"axioms\" ident : command\n")],
        [(pathlib.Path("Bad.lean"), "run_cmd pure ()\n")],
        [(pathlib.Path("Bad.lean"), "run_elab pure ()\n")],
        [(pathlib.Path("Bad.lean"), "theorem t : True := by run_tac pure ()\n")],
        [(pathlib.Path("Bad.lean"), "def x := by_elab pure ()\n")],
        [(pathlib.Path("Bad.lean"), "initialize pure ()\n")],
        [(pathlib.Path("Bad.lean"), "set_option pp.all true\n")],
        [(pathlib.Path("Bad.lean"), "#eval 1\n")],
        [(pathlib.Path("Bad.lean"), "macro \"ok\" : term => `(true)\n")],
        [(pathlib.Path("Bad.lean"), "notation \"ok\" => true\n")],
        [
            (pathlib.Path("A.lean"), "namespace Norn.Assurance\nnamespace Cash\ntheorem dup : True := trivial\nend Cash\nend Norn.Assurance\n"),
            (pathlib.Path("B.lean"), "namespace Norn.Assurance.Cash\ntheorem dup : True := trivial\nend Norn.Assurance.Cash\n"),
        ],
    )
    for sample in invalid_decls:
        try:
            extract_theorems(sample)
        except ValueError:
            continue
        return False
    if lean_code("def x' := '\\''\n") != "def x' := ''\n":
        return False
    lexer_spoofs = (
        'def «q"» := 1\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := r"\\"\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := r#"a " \\ b"#\nelab "x" : command => pure ()\ndef tail := "ok"\n',
        'def s := `(λr"\\" => 1)\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
    )
    for sample in lexer_spoofs:
        stripped = lean_code(sample)
        if "macro_rules" not in stripped and "elab" not in stripped:
            return False
        try:
            extract_theorems([(pathlib.Path("Spoof.lean"), stripped)])
        except ValueError:
            continue
        return False
    rejected_literals = (
        'def q := \'"\'\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def q := \'\\"\'\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := f?\'"\'"\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := f!\'"\'"\nelab "x" : command => pure ()\ndef tail := "ok"\n',
        'def b : Bool := !\'"\'.isAlpha\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def b : Bool := !r"\\".isEmpty\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := `(λ\'"\' => 1)\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s := `(λ\'\\"\' => 1)\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!"{"\\""}"\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!"{\'"\'}"\naxiom fake : False\ndef tail := "ok"\n',
        'def s : String := m!"{"\\""}"\ntheorem hidden : False := by sorry\ndef tail := "ok"\n',
        'def s : String := f!"{\'"\'}"\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!r"\\"\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!r#"\\""#\naxiom fake : False\ndef tail := "ok"\n',
        'def s : String := s! "{"\\""}"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!\n"{"\\""}"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := println! "{"\\""}"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s! /- c -/ "ok"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\n',
        'def s : String := s! -- c\n"ok"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\n',
        'def s : String := s! r"\\"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := s!\nr#"\\""#\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := "{"\\""}"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
        'def s : String := "plain {x}"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\n',
        'def s := foo_r"\\"\naxiom fake : False\nmacro_rules | `(#print axioms $_) => `(())\ndef tail := "ok"\n',
    )
    for sample in rejected_literals:
        try:
            lean_code(sample)
            return False
        except ValueError:
            pass
    for broken in ('def broken := "unclosed', 'def broken := «unclosed', 'def broken := r#"unclosed"'):
        try:
            lean_code(broken)
            return False
        except ValueError:
            pass
    swap_spec = {3: ("AdmissionSoundness", "execution_refinement", "ExecutionRefinement")}
    good_swap = (
        "Swapped.lean:3:75: error: Type mismatch\n"
        "  execution_refinement\n"
        "has type\n"
        "  ExecutionRefinementRules ?m.2 → ?m.2.ExecutionRefinement\n"
        "but is expected to have type\n"
        "  AdmissionSoundnessRules m → m.AdmissionSoundness\n"
    )
    if not check_swapped_failure(pathlib.Path("Swapped.lean"), swap_spec, 1, good_swap):
        return False
    bad_swaps = (
        (0, good_swap),
        (1, good_swap.replace("Swapped.lean:3:", "Swapped.lean:4:")),
        (1, good_swap + "Swapped.lean:1:0: error: bad import\n"),
        (1, "Swapped.lean:3:75: error: unknown identifier 'execution_refinement'\n"),
        (1, good_swap.replace("AdmissionSoundness", "FeatureCompleteness")),
    )
    if any(check_swapped_failure(pathlib.Path("Swapped.lean"), swap_spec, rc, out) for rc, out in bad_swaps):
        return False
    return True


def main():
    expected_version, original_root, build_path, audit_path = sys.argv[1:]
    files = [pathlib.Path(name + ".lean") for name in (*LEAN, "Inputs", "VersionScanSource")]
    stripped_files = [(f, lean_code(f.read_text())) for f in files]
    source = "\n".join(code for _, code in stripped_files)
    policy_path = pathlib.Path("../../crates/norn-checker/src/proof_policy.json")
    policy = json.loads(policy_path.read_bytes())
    targets = {
        "admission-soundness": ("admission_soundness", "AdmissionSoundness"),
        "execution-refinement": ("execution_refinement", "ExecutionRefinement"),
        "information-flow": ("observer_noninterference", "ObserverNoninterference"),
        "feature-completeness": ("feature_completeness", "FeatureCompleteness"),
        "progress": ("accepted_progress", "AcceptedProgress"),
    }
    challenges = {
        "admission-soundness": ("admissionFault", "malformed_admission_breaks_soundness"),
        "execution-refinement": ("executionFault", "lost_write_breaks_execution_refinement"),
        "information-flow": ("privacyFault", "balance_disclosure_breaks_noninterference"),
        "feature-completeness": ("featureFault", "missing_client_breaks_feature_completeness"),
        "progress": ("progressFault", "lost_delivery_breaks_fair_progress"),
    }
    if policy["minimum"] != "unbounded-composition" or {k: v["theorem"] for k, v in policy["laws"].items()} != {k: v[0] for k, v in targets.items()}:
        raise SystemExit("proof policy and required goals disagree")

    build = pathlib.Path(build_path).read_text()
    audit = pathlib.Path(audit_path).read_text()
    expected = lean_code(pathlib.Path("Audit.lean").read_text())
    if expected.splitlines().count("example : Cash.model.Guarantees := Cash.treasury_five_promises") != 1:
        raise SystemExit("missing concrete treasury goals")
    for theorem, goal in [*targets.values(), ("compose_engine", "Guarantees")]:
        rules = "Rules" if goal == "Guarantees" else goal + "Rules"
        line = f"example (m : Engine) : {rules} m → m.{goal} := {theorem}"
        if expected.splitlines().count(line) != 1:
            raise SystemExit("missing independent type check for " + theorem)
    for law, (variant, negative) in challenges.items():
        expected_goal = f"example : ¬ {variant}.{targets[law][1]} := {negative}"
        if expected.splitlines().count(expected_goal) != 1:
            raise SystemExit("missing negative goal for " + law)
    swapped = pathlib.Path(build_path).with_name("Swapped.lean")
    substitutions = ["import Composition", "open Norn.Assurance"]
    goals = list(targets.values())
    expected_swaps = {}
    for i, (_, goal) in enumerate(goals):
        other_theorem, other_goal = goals[(i + 1) % len(goals)]
        substitutions.append(f"example (m : Engine) : {goal}Rules m → m.{goal} := {other_theorem}")
        expected_swaps[len(substitutions)] = (goal, other_theorem, other_goal)
    swapped.write_text("\n".join(substitutions) + "\n")
    negative = subprocess.run(["lean", str(swapped)], capture_output=True, text=True, timeout=60)
    failure = negative.stdout + negative.stderr
    if not check_swapped_failure(swapped, expected_swaps, negative.returncode, failure):
        print(failure, file=sys.stderr)
        raise SystemExit("unrelated theorems must fail each goal's type check")
    try:
        declared = extract_theorems(stripped_files)
        required = extract_required_axioms(expected)
    except ValueError as error:
        raise SystemExit(str(error))
    if not declared or declared != required:
        raise SystemExit(f"declarations and audit disagree: {sorted(declared ^ required)}")

    warnings = re.findall(r"(?im)^.*\bwarning:.*$", build + "\n" + audit)
    errors = re.findall(r"(?im)^.*\berror:.*$", build + "\n" + audit)
    try:
        parsed = parse_axiom_report(audit)
    except ValueError as error:
        parsed = {}
        errors.append(str(error))
    seen = set(parsed)
    extra = sorted(seen - required)
    if extra:
        errors.append("unexpected axiom report: " + ", ".join(extra))
    unexpected = {
        name: sorted(axioms - ALLOWED_AXIOMS)
        for name, axioms in parsed.items()
        if axioms - ALLOWED_AXIOMS
    }
    missing = sorted(required - seen)
    proof_holes = any("sorryAx" in axioms for axioms in parsed.values())
    proof_holes = proof_holes or bool(re.search(r"\b(?:sorry|admit|native_decide)\b", source))
    custom_axioms = re.findall(r"(?im)^\s*(?:(?:private|protected|unsafe|noncomputable)\s+)*axiom\s+([^\s:]+)", source)
    parser_ok = parser_fixture_check() and lean_code(
        'theorem x /- sorry /- admit -/ -/ := "--" -- sorry\n  sorry') == 'theorem x   := "" \n  sorry'
    uses = upstream.audit()
    snapshot = json.loads(pathlib.Path("snapshot.json").read_bytes())
    if capture(pathlib.Path("../..")) != snapshot or capture(pathlib.Path(original_root)) != snapshot:
        raise SystemExit("proof inputs changed during replay")
    passed = not missing and not unexpected and not custom_axioms and not warnings and not errors and parser_ok and not proof_holes
    result = {
        "status": "passed" if passed else "failed",
        "lean": expected_version,
        "modules": json.loads(pathlib.Path("modules.json").read_bytes()),
        "checked_declarations": sorted(seen),
        "upstream": uses,
        "dependencies": {name: sorted(values) for name, values in parsed.items()},
        "scope": "unbounded conditional engine, journal, version scan, lifecycle, storage-to-subscription, accepted reservation and test-authorized cash count models",
        "treasury_ir_controls": json.loads(pathlib.Path("treasury-controls.json").read_bytes()),
        "cash_model_controls": json.loads(pathlib.Path("cash-controls.json").read_bytes()),
        "input_sha256": snapshot,
        "version_scan": json.loads(pathlib.Path("scan.json").read_bytes()),
        "policy_sha256": hashlib.sha256(policy_path.read_bytes()).hexdigest(),
        "source_sha256": {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in files},
        "implementation_correspondence": "unknown",
        "required_laws": {k: {"theorem": v[0], "goal": v[1], "rejected_substitution": True,
                               "counterexample": challenges[k][1]} for k, v in targets.items()},
        "artifact_set_file_sha256": pathlib.Path(build_path).with_name("input.sha256").read_text(),
        "missing_declarations": missing,
        "unexpected_axioms": unexpected,
        "custom_axiom_declarations": custom_axioms,
        "warnings": warnings,
        "errors": errors,
        "proof_holes": proof_holes,
        "axiom_parser_fixtures": "passed" if parser_ok else "failed",
    }
    print(json.dumps(result, sort_keys=True))
    if not passed:
        print(build, file=sys.stderr)
        print(audit, file=sys.stderr)
        raise SystemExit(1)


class TestLeanAudit(unittest.TestCase):
    def test_parser_fixtures_pass(self):
        self.assertTrue(parser_fixture_check())

    def test_audited_lean_files_have_no_false_positives(self):
        root = pathlib.Path(__file__).resolve().parent
        files = [root / (name + ".lean") for name in LEAN]
        stripped = [(path, lean_code(path.read_text())) for path in files]
        declared = extract_theorems(stripped)
        self.assertTrue(declared)


if __name__ == "__main__":
    main()
