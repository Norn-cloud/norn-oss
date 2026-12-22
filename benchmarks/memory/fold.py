import sys, collections
counts = collections.Counter(); stack = []
def flush():
    if stack: counts[";".join(reversed(stack))] += 1
    stack.clear()
for line in sys.stdin:
    line = line.rstrip()
    if not line: flush()
    elif line[0] in " \t":
        name = line.split(None, 1)[1] if len(line.split(None, 1)) > 1 else "?"
        stack.append(name.split("+0x")[0])
flush()
for key, value in counts.most_common(): print(value, key)
