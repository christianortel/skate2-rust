"""Compare a fixed native startup checkpoint, including all mapped memory."""
import hashlib
import json
from pathlib import Path
import sys

root = Path(__file__).resolve().parent.parent
reports = [Path(arg).resolve() for arg in sys.argv[1:3]]
destination = Path(sys.argv[3]).resolve()
if not destination.is_relative_to(root / "private"):
    raise ValueError("Boot comparison evidence must remain in private/")
states = [json.loads(path.read_text(encoding="utf-8-sig")) for path in reports]
fields = ["input_sha256", "compiled_generated_source_sha256", "outcome", "last_pc",
          "instructions_executed", "calls", "services", "gpr", "fpr_bits", "vr",
          "lr", "ctr", "cr", "xer", "fpscr", "memory", "layout", "loader"]
if any(state.get("schema_version") != 2 for state in states):
    raise ValueError("Both inputs must contain version 2 complete snapshots")
if any(not state.get("native_execution") for state in states):
    raise ValueError("Both inputs must record native execution")
differences = [field for field in fields if states[0][field] != states[1][field]]
evidence = {
    "schema_version": 1, "scope": "Same compiled native startup slice and stopped state",
    "compared_fields": fields, "matched": not differences, "different_fields": differences,
    "gameplay_boot_complete": False,
    "inputs": [{"path": str(path.relative_to(root)),
                "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                "os": state["host_os"], "arch": state["host_arch"]}
               for path, state in zip(reports, states)],
    "instructions_executed": states[0]["instructions_executed"],
    "mapped_bytes": sum(region["bytes"] for region in states[0]["memory"]),
    "mapped_regions": len(states[0]["memory"]),
}
with destination.open("x", encoding="utf-8") as file:
    json.dump(evidence, file, indent=2)
    file.write("\n")
print(json.dumps(evidence))
sys.exit(bool(differences))
