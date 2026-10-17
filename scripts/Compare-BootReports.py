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
versions = [state.get("schema_version") for state in states]
if versions[0] not in (2, 3, 4, 5, 6) or versions[0] != versions[1]:
    raise ValueError("Both inputs must contain complete snapshots of the same supported version (2, 3, 4, 5 or 6)")
if versions[0] >= 3:
    fields += ["instruction_count_policy", "exclusive_single_thread", "reconstructed_blocks",
               "gpr_unknown_origins", "system_time_policy", "compiled_harness_source_sha256",
               "compiled_lockfile_sha256", "compiled_private_output_sha256", "runtime_source_sha256"]
if versions[0] >= 4:
    fields += ["named_objects"]
if versions[0] >= 5:
    fields += ["fpscr_unknown_mask", "fpr_integer_mask", "floating_provenance_policy"]
if versions[0] >= 6:
    fields += ["cr_unknown_mask", "integer_condition_provenance_policy", "content_files", "content_file_policy"]
for policy in ("signed_word_division_policy", "physical_memory_policy",
               "untranslated_instruction_boundaries", "instruction_fault_policy"):
    if any(policy in state for state in states):
        if not all(policy in state for state in states):
            raise ValueError("Both reports must include the same explicit policy metadata")
        fields.append(policy)
if any(not state.get("native_execution") for state in states):
    raise ValueError("Both inputs must record native execution")
differences = [field for field in fields if states[0][field] != states[1][field]]
evidence = {
    "schema_version": 1, "scope": "Same compiled native startup slice and stopped state; host clock inputs compared exactly",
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
