import ast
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


def main():
    files = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
    failed = False
    for name in files.decode().split("\0"):
        path = Path(name)
        if path.name.split(".")[0] == "Dockerfile":
            scan = docker_comments
        elif path.suffix == ".py":
            scan = python_comments
        elif path.suffix in {".qnt", ".spock", ".lean"}:
            scan = model_comments
        else:
            continue
        if not path.is_symlink() and path.is_file():
            for line in scan(path):
                print(f"{path}:{line}: remove the source comment", file=sys.stderr)
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
