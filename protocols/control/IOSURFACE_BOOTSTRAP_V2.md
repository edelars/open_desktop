# Test-only IOSurface bootstrap v2

This private opt-in protocol is a bounded proof for S10-17. It does not carry frames or implement the product IOSurface transport. Version 1 is not accepted by this version.

## fd 8

App sends a big-endian unsigned 16-bit JSON length followed by exactly that many UTF-8 bytes, max 2048. The reader has one five-second overall deadline. JSON fields: `version` (2), `service` (at most 128 UTF-8 bytes, prefix `dev.opendesk.s10-17.`), `run` (UUID string), `epoch` (nonzero unsigned 64-bit integer), `capability` (32-byte Data encoded base64), `app` and `broker` (objects with `pid`, `euid`, `asid`, `cdhash` as base64 20-byte Data), and `deadline` (unsigned monotonic uptime nanoseconds). `testCrossService` is optional and exists only for the explicit adversarial smoke. Invalid, truncated, expired, oversized or unknown-version records cause the helper to fail closed. The secret is not in argv, environment, plist, or logs.

## Relay and direct authentication

Each run uses a distinct launchd service. App REGISTER sends its anonymous listener endpoint and exact spawned helper PID over XPC. Broker allows REGISTER only from the expected app PID and GET only from the registered helper PID; effective UID, audit session and pinned active 20-byte CDHash constrain both. App and helper pin the broker's CDHash before resuming their connections; app records broker PID from the trusted XPC metadata after REGISTER and conveys it on fd 8. The helper verifies broker PID/EUID/ASID on GET. The direct app listener accepts only the spawned helper PID/EUID/ASID and pins its CDHash. The helper pins app CDHash and verifies its trusted PID/EUID/ASID.

The helper sends a fresh 32-byte nonce. App sends a fresh 32-byte nonce and HMAC-SHA256 with the capability over the UTF-8 string `OpenDesktop/S10-17/auth/v1/app/<lowercase UUID>/`, followed by big-endian 64-bit epoch, helper nonce, app nonce. Helper verifies it, and sends the corresponding HMAC with role `helper`; app verifies before enabling direct PING. One challenge and one successful authentication are allowed per accepted connection. Wrong proof, role, run, epoch, nonce, or capability fails authentication; replay of the challenge/authentication is refused. PING before authentication fails.

## Lifetime and limitations

The authenticated helper keeps the direct connection during ControlV2. STOP acknowledgement, EOF, XPC interruption/invalidation or error closes the app listener and tracked direct connections, erases owned capability buffers, boots out the per-run job and reaps the helper. Handshake is bounded by the fd 8 deadline. `memset_s` clears application-owned mutable storage; Foundation, CryptoKit and kernel may hold temporary copies that this code cannot guarantee to erase. A new run uses fresh service, UUID, capability and nonces.

Adversarial and crash coverage is limited to the tests in the stage report. A saved endpoint object after shutdown, simultaneous app/helper/broker death, all timeout/error combinations and installed signed app remain unverified; this contract does not assert production readiness. App Sandbox is not supported by this proof.
