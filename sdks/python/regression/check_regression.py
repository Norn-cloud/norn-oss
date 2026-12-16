# %%
import sys

import pandas as pd

from norn_regression import Cell, check_regression

project = sys.argv[1] if len(sys.argv) > 1 else "."
cell = Cell.from_project(project)

# %%
result = check_regression("lab.Sample", target="y", features=["x1", "x2", "x3"], order="t", cell=cell)
print(f"{result.spec['object_type']} at revision {result.spec['dataset_revision'][:12]}: {result.status} "
      f"({result.spec['rows_used']} of {result.spec['rows']} rows used; spec {result.spec['spec']})")
pd.set_option("display.width", 200)
pd.set_option("display.max_colwidth", 60)
table = result.frame()[["assumption", "test", "subject", "status", "statistic", "p_value", "threshold"]]
print(table.to_string(index=False))

# %%
for check in result.checks:
    if check.status in ("fail", "warn"):
        print(f"[{check.status}] {check.test} ({check.subject}): {check.remediation}  [threshold: {check.threshold}; {check.threshold_source}]")
