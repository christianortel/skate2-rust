# Skate 2 Rust research

An experimental Windows x64 runtime for studying how translated PowerPC code behaves in native Rust. **This project does not produce a playable game yet.** For the separate Windows player, see [Skate 2 PC](https://github.com/christianortel/skate2-recompile-pc).

[Run the memory demo](#try-the-memory-test) · [Startup evidence](docs/project-status.md) · [Architecture](docs/architecture.md) · [Platform checks](docs/platform-validation.md)

## Try the memory test

![The test writes four bytes starting at 0x1002. The first two and last two bytes of the eight-byte region stay unchanged.](docs/memory-slice.svg)

This [small test fixture](crates/ppc-runtime/tests/memory_slice.rs) uses synthetic data. With the Rust toolchain installed, run it from the workspace root. It needs no original game files or graphics hardware.

```sh
cargo test --locked -p ppc-runtime --test memory_slice
```

The test first writes four bytes inside an eight-byte mapping. It then tries a write starting at `0x1004` that would cross into the next mapping. The checked slice operation must reject that write and leave both regions unchanged. A passing run reports one successful test.

## Project status

The October 2026 checkpoint shows native startup and file reads on Windows x64. The graphics experiments run independently. The startup path has yet to open a usable window, draw a game-driven frame or accept player input.

| Question | Start here |
| --- | --- |
| Which milestones have been demonstrated? | [Project status](docs/project-status.md) |
| How does the runtime fit together? | [Architecture](docs/architecture.md) |
| Which systems have been tested? | [Platform validation](docs/platform-validation.md) |

The immediate goal is a working Windows build. Linux, Android and multiplayer are future targets. The memory test above exercises one part of the runtime and makes no claim about playability.

## License and provenance

Newly authored code is [MIT licensed](LICENSE). Third-party material retains its original terms. See the [notices](THIRD_PARTY_NOTICES.md) and [reference credits](docs/reference-provenance.md). Game assets, personal saves and local captures stay out of the repository.
