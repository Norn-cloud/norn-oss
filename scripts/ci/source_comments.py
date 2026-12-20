import ast
import json
import re
import subprocess
import sys
import tokenize
from pathlib import Path


def python_comments(path):
    tree = ast.parse(path.read_bytes(), filename=str(path))
    docstrings = {node.body[0] for node in ast.walk(tree) if isinstance(
        node, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
    ) and node.body}
    for node in ast.walk(tree):
        if (isinstance(node, ast.Expr) and node not in docstrings
                and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str)):
            yield node.lineno
    with path.open("rb") as stream:
        for token in tokenize.tokenize(stream.readline):
            if token.type != tokenize.COMMENT:
                continue
            if token.string != "# %%" and not re.fullmatch(r"# noqa: [A-Z]+[0-9]+(?:, [A-Z]+[0-9]+)*", token.string):
                yield token.start[0]


def model_comments(path):
    lean = path.suffix == ".lean"
    line, block, end = ("--", "/-", "-/") if lean else ("//", "/*", "*/")
    text = path.read_text(encoding="utf-8")
    token = re.compile(r'"(?:[^"\\]|\\.)*"|' + re.escape(line) + "|" + re.escape(block))
    nested = re.compile(re.escape(block) + "|" + re.escape(end))
    pos = 0
    while match := token.search(text, pos):
        pos = match.end()
        if match[0].startswith('"'):
            continue
        yield text.count("\n", 0, match.start()) + 1
        if match[0] == line:
            pos = text.find("\n", pos)
            if pos < 0:
                return
        else:
            depth = 1
            while depth:
                delimiter = nested.search(text, pos)
                if delimiter is None:
                    raise ValueError(f"{path}: unclosed block comment")
                depth += 1 if delimiter[0] == block else -1
                pos = delimiter.end()


def docker_comments(path):
    for line, text in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if text.lstrip().startswith("#"):
            yield line


def rivet_docs(path):
    lines = path.read_text().splitlines()
    root = path.name in {"lib.rs", "build.rs"} or path.parent.name in {"tests", "bin"}
    output = ['#![doc = module_path!()]'] if root else []
    if root and lines[:1] == output:
        lines = lines[1:]
        if lines[:1] == [""]:
            lines = lines[1:]
    if root and not (lines and lines[0].startswith("#![")):
        output.append("")
    in_enum = in_trait = False
    for i, line in enumerate(lines):
        decl = line.strip()
        if line.startswith("pub enum "):
            in_enum = True
        elif line.startswith("pub trait "):
            in_trait = True
        elif line == "}":
            in_enum = in_trait = False
        if decl.startswith('#[doc = "`') and decl.endswith('`"]'):
            continue
        variant = in_enum and re.fullmatch(r"    [A-Z]\w*(?:(?:\(\w+\))?,| \{)", line)
        field = in_enum and re.fullmatch(r"        \w+: .+,", line)
        method = in_trait and line.startswith(("    fn ", "    async fn "))
        if line.startswith(("pub ", "    pub ")) or variant or field or method:
            if decl.endswith("(") and "fn " in decl:
                for part in lines[i + 1:]:
                    decl += " " + part.strip()
                    if "{" in part or (method and part.endswith(";")):
                        break
            decl = decl.rstrip("{,; ").partition(" = ")[0].replace("( ", "(").replace(", )", ")")
            doc = f"`{decl}`"
            _, arrow, result = decl.rpartition(" -> ")
            if arrow and result.startswith(("Result<", "std::io::Result<")):
                doc += f"\n\n# Errors\n\n`{result}`"
            indent = line[:len(line) - len(line.lstrip())]
            output.append(f"{indent}#[doc = {json.dumps(doc)}]")
        output.append(line)
    return "\n".join(output) + "\n"


def main():
    files = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
    failed = False
    write = sys.argv[1:] == ["--write"]
    for name in files.decode().split("\0"):
        path = Path(name)
        if path.is_symlink() or not path.is_file():
            continue
        if path.suffix == ".rs" and path.is_relative_to("crates/norn-cell-rivet"):
            expected = rivet_docs(path)
            if path.read_text() != expected:
                if write:
                    path.write_text(expected)
                else:
                    print(f"{path}: regenerate API metadata with python3 scripts/ci/source_comments.py --write", file=sys.stderr)
                    failed = True
            continue
        elif path.name.split(".")[0] == "Dockerfile":
            scan = docker_comments
        elif path.suffix == ".py":
            scan = python_comments
        elif path.suffix in {".qnt", ".spock", ".lean"}:
            scan = model_comments
        else:
            continue
        for line in scan(path):
            print(f"{path}:{line}: remove the source comment", file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
