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


def main():
    files = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
    failed = False
    for name in files.decode().split("\0"):
        path = Path(name)
        if path.is_symlink() or not path.is_file() or path.suffix != ".py":
            continue
        for line in python_comments(path):
            print(f"{path}:{line}: remove the source comment", file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
