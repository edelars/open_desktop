# ADR-0024 — Defer IOSurface frame transport pending cross-process bootstrap proof

**Date:** 2026-11-29
**Status:** Deferred; S10-17 remains open.  
**Task:** [S10-17](../plans/STAGE_10.md#s10-17-plan), following accepted baseline [S10-10](../reports/STAGE_10_REPORT.md#s10-10-baseline).  
**Tracking:** [ISSUE-722](../KNOWN_ISSUES.md#issue-722).

## Decision

Do not implement or select the IOSurface B path yet. The current ODFT path remains unchanged. A new isolated system harness proved per-user launchd broker bootstrap, anonymous XPC endpoint relay, XPC Mach-send transfer, receiver IOSurface lookup, matching cross-process pixels over two generations, and reference/right lifetime. It did not exercise the existing app → VMHost process model, product identity policy, renderer or PRESENT/RELEASE path. It produced no valid B measurement, so no A/B conclusion is recorded.

This remains a deferral, not a finding that cross-process IOSurface is impossible. Revisit after a supported XPC/launchd bootstrap is defined and integrated for the app and VMHost processes and the frame protocol is measured against ODFT.

## Evidence and constraints

S10-10 provides the real guest-memory → slot → Metal baseline on the same machine, resolutions, and presentation path. At 2560×1600, the measured averages are 4.660 ms guest-memory → slot copy, 1.134 ms slot → Metal texture copy, and 36.166 ms publication → present. Scoped instrumented CPU averages are 4.657 ms for VMHost guest-memory → slot copy and 1.180 ms for UI slot → texture copy plus render submission. These CPU figures exclude guest execution, protocol/dispatch/commit/ACK, process-wide CPU, and GPU execution. They identify a candidate copy to test; they do not show what IOSurface would save.

Apple documents `IOSurfaceCreateMachPort` as returning a Mach port that retains a reference to the surface until the port is deallocated; `IOSurfaceLookupFromMachPort` recreates an IOSurface reference and does not destroy the port ([create](https://developer.apple.com/documentation/iosurface/iosurfacecreatemachport%28_%3A%29), [lookup](https://developer.apple.com/documentation/iosurface/iosurfacelookupfrommachport%28_%3A%29)). Metal exposes `MTLDevice.makeTexture(descriptor:iosurface:plane:)` for an IOSurface-backed texture ([Metal resource creation](https://developer.apple.com/metal/resource-creation)). Those APIs do not by themselves establish the application's cross-process rendezvous, frame-generation ordering, or PRESENT/RELEASE lifetime protocol. IOSurface is not presumed to remove every copy.

Apple documents XPC Mach-send-right dictionary values (`xpc_dictionary_set_mach_send` and `xpc_dictionary_copy_mach_send`) and says named Mach-service connections require a service advertised through launchd ([set Mach send right](https://developer.apple.com/documentation/xpc/xpc_dictionary_set_mach_send%28_%3A_%3A_%3A%29), [Mach service connection](https://developer.apple.com/documentation/xpc/xpc_connection_create_mach_service%28_%3A_%3A_%3A%29)). XPC endpoints are intended to be passed in an existing XPC message; `NSXPCListenerEndpoint` documentation likewise describes transfer over an existing `NSXPCConnection` ([XPC endpoint](https://developer.apple.com/documentation/xpc/xpc_endpoint_t), [NSXPCListenerEndpoint](https://developer.apple.com/documentation/foundation/nsxpclistenerendpoint)). The current app → VMHost launch path uses inherited socketpairs and has no XPC bootstrap connection for this right. Numeric IOSurface IDs or task-local Mach names will not be smuggled through `SCM_RIGHTS`.

The API spike was temporary and bounded:

- `IOSurfaceCreate` and `IOSurfaceCreateMachPort` succeeded in a standalone process outside the workspace sandbox. The test surface was 64×64 BGRA with a 256-byte row stride. This verified local allocation and port creation only.
- A per-user launchd service described by a temporary plist in `/private/tmp` bootstrapped successfully outside the sandbox. The sandboxed launch attempt returned EIO; it was not treated as evidence that launchd bootstrap is unsupported.
- The client then exited with SIGTRAP (133) inside `xpc_connection_create_mach_service`, before connection resume or message send. The launchd service was active, but it received no request. There was no `xpc_dictionary_set_mach_send` transfer, `IOSurfaceLookupFromMachPort` in the receiver, cross-process pixel read, or verified right/reference teardown. The temporary service was booted out. The spike source and temporary launchd files were not added to the repository.
- On 2026-11-29, `python3 tests/system/iosurface_bootstrap_smoke.py --output /private/tmp/od-s10-17-bootstrap` passed on macOS 26.7.1 arm64, UID 501. It creates a unique per-user LaunchAgent broker, spawns app-role producer and VMHost-role receiver PIDs 965/966, and relays an anonymous XPC endpoint. PING/PONG passed. A 64×64 BGRA surface with 256-byte row stride was sent as an XPC Mach-send capability and imported by `IOSurfaceLookupFromMachPort`; full-pixel SHA-256 matched across generation 1 (`6e026978b464fb31badd3a07cdc6fea49d0246d716e685a992544b63c640f12d`) and generation 2 (`2db017a53d696f5a68bca6d6e0e4c8178b15b9438b313e7da0d1371e5ab66bfe`). Receiver RELEASE preceded rewrite. Receiver retained and reread gen2 after producer IOSurface and send-right release; QUIT_ACK and receiver exit passed. Producer counts were 1 create/1 release for surface and send right; receiver counts were 2 imports/2 reference releases and 2 copied rights/2 deallocations. Python enforced the exact evidence stages and balanced counters before reporting PASS; timeout cleanup terminates and verifies the producer process group, while `finally` boots out the unique broker. `launchctl bootstrap` and `launchctl bootout` both returned 0. Broker PID was 962; ad-hoc binary SHA-256 `983ad481efbf225a4dd83076b9ed875283cc3fb88fb0b1ef397fb165e5cdd153`. Detailed logs and report: `/private/tmp/od-s10-17-bootstrap/run-501-ab0ad3fa25e94a089a5f68916288ae8c/`.
- Apple advises replacing direct Mach-message use with XPC and warns against relying on unsupported direct Mach APIs ([Mach IPC security restrictions](https://developer.apple.com/documentation/xcode/conforming-to-mach-ipc-security-restrictions)). This ADR therefore does not adopt a hand-built `mach_msg` transport as a shortcut.

## Revisit gate

Next integrate the proven capability transfer into a supported app→VMHost bootstrap with an explicit identity policy. Then connect surface generations to the product frame PRESENT/RELEASE protocol and exercise process crash/timeout teardown. Do not begin A/B until those integration checks pass.

If the bootstrap is proven, compare the existing ODFT baseline against an opt-in IOSurface candidate using the same guest, dimensions, Metal renderer and offscreen oracle. Use 1920×1080 and 2560×1600; warm up and collect at least 20 matched presented frames per condition and repeat at least three alternating pairs. Run as the ordinary user at nice −5. Preserve generation/hash matches, dropped/coalesced counts, presentation latency, process CPU, IOSurface/texture pool and lifetime counts, and machine/build/display fingerprint in bounded raw data. Match frames by generation; do not claim a result from a locally shared test object or asynchronous publish without presentation acknowledgement.

For the experiment only (not a product SLA), use these provisional review gates from the S10-17 architecture review: at 2560×1600, at least 10% and 0.5 ms/frame reduction in the scoped VMHost+UI CPU beyond run-to-run noise; p95 publish → present regression no greater than `max(1 ms, 5%)`; and no correctness, dropped-frame, or resource-lifetime regression. If the bootstrap remains unproven, record that integration blocker and do not collect A/B numbers. If the comparison fails these gates, retain ODFT and state the measurements that would justify revisiting.

## Consequences

- S10-10 remains the only accepted performance evidence; this ADR adds no A/B result or overall speedup claim.
- ODFT/control/C ABI and the production app/VMHost pipeline do not change.
- S10-17 and ISSUE-722 remain open until the bootstrap proof and decision gates are completed.
