# Dependency notices

`rust-dependencies.json` records the exact resolved Cargo packages, declared licenses, copied notice paths and SHA-256 values. It includes the optional GPU feature and target-conditional dependencies, so it is broader than any one native executable.

Reproduce with the project-local Rust environment:

```powershell
cargo metadata --all-features --locked --offline --format-version 1 > private/evidence/dependencies-with-gpu.json
python scripts/Collect-RustLicenses.py private/evidence/dependencies-with-gpu.json
```

Some published packages omit their notice files; the inventory marks those entries explicitly. Recover their notices from pinned upstream source before preparing a release. Original notice bytes are preserved without line-ending normalization.

Top-level reference notices describe development research sources. Their presence does not add those projects' runtimes to the native game. See `docs/reference-provenance.md` for actual use. Game code and assets are not relicensed by this project's MIT license.
