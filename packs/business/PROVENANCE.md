# Provenance

The source here is newly written. No code or data files were copied.

| Source | Commit | Licence | Used for |
| --- | --- | --- | --- |
| [mantle-udm](https://github.com/moqui/mantle-udm) | `f53aba9` | CC0-1.0 | list of record types |
| [mantle-usl](https://github.com/moqui/mantle-usl) | `b917f78` | CC0-1.0 | list of error rules, amounts of the purchase and sales test runs |
| [ofbiz-applications](https://github.com/apache/ofbiz-applications) | `21cf436` | Apache-2.0 | list of state changes, automatic rules and tests |
| [UBL 2.1](https://docs.oasis-open.org/ubl/UBL-2.1.html) | | OASIS | invoice structure and tax categories |

`edge-cases.json` quotes the messages of mantle-usl. `port.json` names every state change and automatic rule of mantle and OFBiz, and every OFBiz test, with our answer. A matching step does not prove the same behaviour.

Two anchors differ from what you might expect:

- `Employment` is a catalogue entry, not `core.AgentRole`: that interface fixes member names that employment does not have.
- `StoredValue` is not `core.Claim`: a claim needs a due date and a gift card has none.
