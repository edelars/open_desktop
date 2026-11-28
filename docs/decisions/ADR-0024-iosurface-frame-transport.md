# ADR-0024 — Defer IOSurface frame transport pending cross-process bootstrap proof

**Date:** 2026-11-28  
**Status:** Deferred; S10-17 remains open.  
**Task:** [S10-17](../plans/STAGE_10.md#s10-17-plan), following accepted baseline [S10-10](../reports/STAGE_10_REPORT.md#s10-10-baseline).  
**Tracking:** [ISSUE-722](../KNOWN_ISSUES.md#issue-722).

## Decision

Do not implement or select the IOSurface B path yet. The current ODFT path remains unchanged. The bounded API spike did not prove that the existing app → VMHost process model can transfer an IOSurface send right, reconstruct the surface in the other process, read shared pixels, and tear down the right/surface safely. It produced no valid B measurement, so no A/B conclusion is recorded.

This is a deferral, not a finding that cross-process IOSurface is impossible. Revisit after a supported XPC/launchd bootstrap is defined for the app and VMHost processes and a fresh spike passes the full transfer, pixel-visibility, and teardown checks.

## Evidence and constraints

S10-10 provides the real guest-memory → slot → Metal baseline on the same machine, resolutions, and presentation path. At 2560×1600, the measured averages are 4.660 ms guest-memory → slot copy, 1.134 ms slot → Metal texture copy, and 36.166 ms publication → present. Scoped instrumented CPU averages are 4.657 ms for VMHost guest-memory → slot copy and 1.180 ms for UI slot → texture copy plus render submission. These CPU figures exclude guest execution, protocol/dispatch/commit/ACK, process-wide CPU, and GPU execution. They identify a candidate copy to test; they do not show what IOSurface would save.

Apple documents `IOSurfaceCreateMachPort` as returning a Mach port that retains a reference to the surface until the port is deallocated; `IOSurfaceLookupFromMachPort` recreates an IOSurface reference and does not destroy the port ([create](https://developer.apple.com/documentation/iosurface/iosurfacecreatemachport%28_%3A%29), [lookup](https://developer.apple.com/documentation/iosurface/iosurfacelookupfrommachport%28_%3A%29)). Metal exposes `MTLDevice.makeTexture(descriptor:iosurface:plane:)` for an IOSurface-backed texture ([Metal resource creation](https://developer.apple.com/metal/resource-creation)). Those APIs do not by themselves establish the application's cross-process rendezvous, frame-generation ordering, or PRESENT/RELEASE lifetime protocol. IOSurface is not presumed to remove every copy.

Apple documents XPC Mach-send-right dictionary values (`xpc_dictionary_set_mach_send` and `xpc_dictionary_copy_mach_send`) and says named Mach-service connections require a service advertised through launchd ([set Mach send right](https://developer.apple.com/documentation/xpc/xpc_dictionary_set_mach_send%28_%3A_%3A_%3A%29), [Mach service connection](https://developer.apple.com/documentation/xpc/xpc_connection_create_mach_service%28_%3A_%3A_%3A%29)). XPC endpoints are intended to be passed in an existing XPC message; `NSXPCListenerEndpoint` documentation likewise describes transfer over an existing `NSXPCConnection` ([XPC endpoint](https://developer.apple.com/documentation/xpc/xpc_endpoint_t), [NSXPCListenerEndpoint](https://developer.apple.com/documentation/foundation/nsxpclistenerendpoint)). The current app → VMHost launch path uses inherited socketpairs and has no XPC bootstrap connection for this right. Numeric IOSurface IDs or task-local Mach names will not be smuggled through `SCM_RIGHTS`.

The API spike was temporary and bounded:

- `IOSurfaceCreate` and `IOSurfaceCreateMachPort` succeeded in a standalone process outside the workspace sandbox. The test surface was 64×64 BGRA with a 256-byte row stride. This verified local allocation and port creation only.
- A per-user launchd service described by a temporary plist in `/private/tmp` bootstrapped successfully outside the sandbox. The sandboxed launch attempt returned EIO; it was not treated as evidence that launchd bootstrap is unsupported.
- The client then exited with SIGTRAP (133) inside `xpc_connection_create_mach_service`, before connection resume or message send. The launchd service was active, but it received no request. There was no `xpc_dictionary_set_mach_send` transfer, `IOSurfaceLookupFromMachPort` in the receiver, cross-process pixel read, or verified right/reference teardown. The temporary service was booted out. The spike source and temporary launchd files were not added to the repository.
- Apple advises replacing direct Mach-message use with XPC and warns against relying on unsupported direct Mach APIs ([Mach IPC security restrictions](https://developer.apple.com/documentation/xcode/conforming-to-mach-ipc-security-restrictions)). This ADR therefore does not adopt a hand-built `mach_msg` transport as a shortcut.

## Revisit gate

First establish and test a supported XPC bootstrap in the intended process model. The proof must transfer the IOSurface send right as a capability, not a numeric identifier, then verify that the receiving process can look up the same surface, observe producer writes, and release the imported reference/right without leaking or reusing a surface while a consumer still owns it. Define producer/consumer generation ownership and synchronize before reusing the surface. Do not begin A/B until this proof passes.

If the bootstrap is proven, compare the existing ODFT baseline against an opt-in IOSurface candidate using the same guest, dimensions, Metal renderer and offscreen oracle. Use 1920×1080 and 2560×1600; warm up and collect at least 20 matched presented frames per condition and repeat at least three alternating pairs. Run as the ordinary user at nice −5. Preserve generation/hash matches, dropped/coalesced counts, presentation latency, process CPU, IOSurface/texture pool and lifetime counts, and machine/build/display fingerprint in bounded raw data. Match frames by generation; do not claim a result from a locally shared test object or asynchronous publish without presentation acknowledgement.

For the experiment only (not a product SLA), use these provisional review gates from the S10-17 architecture review: at 2560×1600, at least 10% and 0.5 ms/frame reduction in the scoped VMHost+UI CPU beyond run-to-run noise; p95 publish → present regression no greater than `max(1 ms, 5%)`; and no correctness, dropped-frame, or resource-lifetime regression. If the bootstrap remains unproven, record that integration blocker and do not collect A/B numbers. If the comparison fails these gates, retain ODFT and state the measurements that would justify revisiting.

## Consequences

- S10-10 remains the only accepted performance evidence; this ADR adds no A/B result or overall speedup claim.
- ODFT/control/C ABI and the production app/VMHost pipeline do not change.
- S10-17 and ISSUE-722 remain open until the bootstrap proof and decision gates are completed.
