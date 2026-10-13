"""Read-only reference metadata collection; game-derived reports stay private."""
import argparse
import hashlib
import json
import pathlib
import re

parser = argparse.ArgumentParser()
parser.add_argument("reference_root", type=pathlib.Path)
args = parser.parse_args()
root = pathlib.Path(__file__).resolve().parent.parent
source = args.reference_root.resolve()
partition = source / "skate2/generated/default/codegen.partition.json"
extraction = root / "private/evidence/reference-extraction.txt"
names = {}
tables = []
for library in ("xam", "xboxkrnl"):
    table = source / f"tools/rexglue-sdk-source/src/kernel/{library}/export_table.inc"
    raw = table.read_bytes()
    tables.append({"library": library, "sha256": hashlib.sha256(raw).hexdigest()})
    for match in re.finditer(r"XE_EXPORT\(\w+,\s*(0x[0-9A-Fa-f]+),\s*(\w+),", raw.decode()):
        names[(library, int(match[1], 16))] = match[2]
imports = []
for match in re.finditer(r"import=(\w+) ordinal=(\d+) value=([0-9A-F]+) thunk=([0-9A-F]+)", extraction.read_text()):
    imports.append({"library": match[1], "ordinal": int(match[2]), "name": names.get((match[1], int(match[2]))), "value_address": match[3], "thunk_address": match[4], "rust_implementation": "absent", "executed_by_slice": False})
data = json.loads(partition.read_text())
result = {
    "schema": 1,
    "scope": "Static discovery leads and import metadata; no proof of executed services or complete function discovery",
    "reference_partition_sha256": hashlib.sha256(partition.read_bytes()).hexdigest(),
    "function_start_leads": len(data["assignments"]),
    "source_partitions": len(set(data["assignments"].values())),
    "export_table_hashes": tables,
    "imports": imports,
    "stub_count": 0,
    "note": "No service stubs were added. Missing services must cause explicit failure when a future boot path reaches them.",
}
target = root / "private/evidence/reference-inventory.json"
target.write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps({"discovery_leads": result["function_start_leads"], "static_imports": len(imports), "unresolved_names": sum(x["name"] is None for x in imports)}))
