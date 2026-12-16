# %%
import json
import sys
from pathlib import Path

import pandas as pd

from norn_client import AuthenticatedClient
from norn_client.api.definitions import get_definitions_catalog
from norn_client.api.objects import get_object_links, query_objects
from norn_client.models import Refusal

project = Path(sys.argv[1] if len(sys.argv) > 1 else ".")

# %%
session = json.loads((project / ".norn/dev.json").read_text())
token = (project / ".norn/dev.token").read_text().strip()
scope = session["scope"]
client = AuthenticatedClient(base_url=session["url"], token=token)
where = {"org_id": scope["orgId"], "environment_id": scope["environmentId"]}


def ok(answer):
    """The document, or stop with the cell's refusal."""
    if isinstance(answer, Refusal) or answer is None:
        raise SystemExit(f"refused: {answer}")
    return answer


# %%
catalog = ok(get_definitions_catalog.sync(client=client, **where))
artifacts = pd.DataFrame(
    [
        {"kind": item.additional_properties.get("kind"), "id": item.additional_properties.get("artifactId")}
        for item in catalog.artifacts
    ]
)
print(f"revision {catalog.version}: {len(artifacts)} artifacts")
print(artifacts.groupby("kind").size().to_string())

# %%
def objects(object_type: str) -> pd.DataFrame:
    rows, after = [], None
    while True:
        page = ok(
            query_objects.sync(object_type, client=client, limit=200, **where, **({"after": after} if after else {}))
        )
        for record in page.records:
            values = record.values.to_dict() if record.values else {}
            rows.append({"id": record.id, "version": record.version, "withheld": record.withheld, **values})
        after = page.next_
        if not after:
            return pd.DataFrame(rows)


products = objects("shop.Product")
print(products.to_string(index=False))
lines = objects("shop.OrderLine")
print(lines.to_string(index=False))

# %%
sku = products["id"].iloc[0]
links = ok(get_object_links.sync("shop.Product", sku, client=client, **where))
edges = pd.DataFrame([edge.to_dict() for edge in links.items])
print(f"links touching shop.Product/{sku}:")
print(edges.to_string(index=False))
