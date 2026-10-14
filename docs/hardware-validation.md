# Hardware and regression coverage

Updated 2026-10-13. The local Windows RTX 3060 has executed a bounded native Rust UI asset pass through Vulkan and Direct3D 12 with identical output pixels. This is incomplete authored UI content, not original-frame parity or a playable Rust build. The metadata snapshot and one-shot pass are not sustained performance evidence. The user's latest priority is Windows native Rust gameplay first; Linux, Android and multiplayer follow later.

## Device matrix

| Device | Known evidence | Unverified work / initial goal |
| --- | --- | --- |
| ASUS ROG Strix G513QM, Ryzen 9 5900HX, RTX 3060 Laptop GPU | Read-only local queries on 2026-10-12: 8 cores/16 threads, 16,558,153,728 physical-memory bytes, Windows 11 Home 10.0.26300, NVIDIA driver 617.42, 6,144 MiB dedicated VRAM. Radeon driver 31.0.21923.11000 drives the reported 1920×1080/144 Hz display. 2026-10-13: native Vulkan and DX12 executed 5 recovered legal UI draws /10 triangles at1280×720 with identical RGBA output. | Sustained 1080p60 is a goal. Full original-pass/image fidelity, game boot, gameplay, input latency, sustained power/temperature and performance comparison remain unverified. |
| Native Linux x64 desktop | Platform lane required; no renderer/device execution by this probe | Identify actual GPU/driver/kernel/display/power and run recovered Vulkan passes before claiming support. |
| Core i7-8565U / Intel UHD 620 / 32 GB system RAM | Reported configuration in the implementation brief, not locally verified. 32 GB is system RAM, not dedicated graphics memory. | Investigate correct 720p30 first. Hardware access/opt-in remote test results are missing; no support claim. |
| ROG Ally X | Reported existing Windows release slowdown at 1× Performance while overlay FPS appears high; screenshot text/settings incomplete | Collect full model/driver/power/refresh, fixed route, useful frames and simulation cadence. First establish sustained 30, then assess 40/60. |
| Steam Deck LCD | No direct hardware access or captured Rust/Vulkan run | Test native SteamOS in Gaming/Desktop Mode, integrated controls/Steam Input, sleep/wake and sustained gameplay. Initial 30; evaluate 40/60 by display/profile. |
| Steam Deck OLED | No direct hardware access; do not inherit LCD results | Same coverage independently, with model-specific display/power/thermal measurements. |
| Personal Retroid Pocket 5 / first Android target | User-reported device choice; exact unit, installed OS, GPU, RAM, driver and usable Vulkan features have not been queried. No specifications inferred from the product name. | First personal Android validation target. Obtain a read-only capability report on this actual unit, then test local ARM64 execution, integrated controls/lifecycle, import and sustained recovered Vulkan work. No support or 30 FPS claim yet. |
| Android Adreno | No named device, API, Vulkan features, driver or execution evidence | Choose a device only after capability probing; controller-playable sustained 30 is a goal. No universal Snapdragon minimum inferred. |
| Android Mali | No named device, API, Vulkan features, driver or execution evidence | Independent shader/format/lifecycle/thermal validation required. Adreno results cannot establish Mali support. |

The Windows snapshot reported the active Windows power scheme as **Turbo**, battery status code 2 and 100% charge. `nvidia-smi` reported 47°C and 23.84 W at one instant, with the power limit unavailable. These are not sustained gameplay measurements, proof of ASUS firmware/fan mode, or an independent plugged-in benchmark confirmation. WMI's 32-bit `AdapterRAM` value was inconsistent with physical NVIDIA VRAM; use the 6,144 MiB driver report, not the truncated WMI value. Record actual external power, firmware performance mode, temperatures and duration again immediately before a comparison. The snapshot must not be presented as live state on another date.

Private evidence: `private/renderer-hardware.json`. Initial sandbox CIM queries were denied; a read-only elevated query succeeded. No power settings were changed.

## Regression inventory

Sources below are the implementation brief's reports and the existing read-only local investigation. The original Reddit screenshots/URLs were not supplied to this renderer work, so wording, settings and missing text have not been reconstructed.

| ID / status | Report and known facts | Competing hypotheses / distinguishing capture |
| --- | --- | --- |
| GFX-001 / unverified report | Steam Deck chopped menus, upper-screen corruption, dark gameplay in the existing release; precise SteamOS/Proton/launcher/backend versions unknown | Fixed menu and warehouse/alley frames with render-target formats, depth/stencil, blending, viewport/scissor, presentation dimensions, texture bytes and barrier history. Compare native Vulkan only after it exists; do not attribute cause to Proton or hardware from symptoms. |
| PERF-001 / unverified report | Ally X appears slow despite relatively high overlay FPS at 1× Performance | Record simulation ticks, unique completed frame identities and presents separately alongside input and a timed route. Test frame cap, loading and stalls without changing physics speed. Distinguish repeated presents, CPU simulation stall, GPU load and power/thermal limits. |
| GFX-002 / existing-release report, cause unknown | Colored stripe flashes and black surfaces at higher rates | Same route/replay at 30/60/high refresh, preserving texture/mesh payload identities and lifetime. Inspect shader translation, formats, index conversion, streaming completion and synchronization. A static cache concern is not an established cause. |
| PERF-002 / research hypothesis | A Skate 3 renderer replacement reportedly greatly improved performance | Actual repository and game-specific renderer architecture identified in renderer-experiment.md. Repeat equivalent Skate 2 inputs before making any gain claim. |

For each reproduced case, store a private case ID, game/build/tool/driver revisions, hardware/power, save or deterministic route identifier, camera, output/internal resolution, quality, fixed warmup, screenshots/captures, resource hashes and timestamps. Retain the failing run. A fix requires a bounded change plus repeat of the same case and a check on another tested GPU; random settings changes do not count.

## Required sustained protocol

Use comparable game revision, scene/save/route, internal/output resolution, visible effects, driver and power. Pin Xenia and the C++ release separately; record emulator patches and settings. Record cold compilation/cache runs separately from warmed runs, and repeat samples. No baseline has been collected by this task.

For handheld/mobile, run at least **20 continuous minutes of gameplay after warmup**, including streaming, missions, replay and controller interactions, and report the final portion. Capture temperature, power/limit, memory/residency, cache state, display refresh, cap, resolution and quality; identify throttling and battery behavior. Include median, p95/p99, missed budgets, simulation cadence, useful rendered frames and input latency only when its method is reliable. Approximately 16.67 ms is the 60 FPS budget; 33.33 ms is the 30 FPS budget. A high presentation counter during slow simulation fails the intended outcome.

SteamOS requires integrated controls and distinct Steam Input/direct-input paths without duplicates, Gaming/Desktop modes, overlay, external display, audio changes, suspend/resume and safe save/relaunch. Android additionally requires surface loss/recreation, background/foreground, lock/orientation, audio focus, memory pressure, scoped-storage import and interrupted-save handling. Test DualSense/Xbox USB and Bluetooth, reconnect, trigger ranges, mappings and latency per device. A console test executable or cross-compile proves none of these.

The future opt-in remote package should contain only the compiled probe/application, versioned settings, instructions and a sanitized report exporter. No personal saves, original game bytes, account details, full local paths or unbounded logs should be uploaded. No remote test was requested or sent in this task; the UHD 620 and other unavailable hardware entries remain unverified.
