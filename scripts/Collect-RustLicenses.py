"""Inventory Cargo's resolved graph and preserve supplied package notices.

Feed metadata from `cargo metadata --all-features --locked --offline
--format-version 1`. Missing upstream notices remain explicit; the inventory
does not infer license text or assert distribution readiness.
"""
import hashlib
import json
from pathlib import Path
import shutil
import sys

root = Path(__file__).resolve().parent.parent
metadata = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8-sig"))
destination = root / "licenses" / "rust"
destination.mkdir(exist_ok=True)
inventory = []
for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
    if not package.get("source"):
        continue
    package_root = Path(package["manifest_path"]).parent.resolve()
    sources = {p for p in package_root.iterdir() if p.is_file()
               and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))}
    if package.get("license_file"):
        sources.add((package_root / package["license_file"]).resolve())
    files = []
    for source in sorted(sources):
        if not source.resolve().is_relative_to(package_root):
            raise ValueError(f"License path escapes package: {package['name']}")
        target = destination / f"{package['name']}-{package['version']}-{source.name}"
        shutil.copyfile(source, target)
        files.append({"path": target.relative_to(root).as_posix(),
                      "sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
                      "source": "published Cargo package"})
    inventory.append({"name": package["name"], "version": package["version"],
                      "license": package.get("license"), "source": package["source"],
                      "repository": package.get("repository"), "notices": files,
                      "notice_status": "preserved" if files else "missing from published package"})
(root / "licenses" / "rust-dependencies.json").write_text(
    json.dumps(inventory, indent=2) + "\n", encoding="utf-8")
print(json.dumps({"packages": len(inventory),
                  "notice_files": sum(len(p["notices"]) for p in inventory),
                  "packages_missing_notices": [p["name"] for p in inventory if not p["notices"]]}))
