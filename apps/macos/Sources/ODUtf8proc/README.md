# Vendored utf8proc 2.11.3

This directory vendors the upstream `v2.11.3` release for `GuestNameKeyV1`.

- Upstream: <https://github.com/JuliaStrings/utf8proc/tree/v2.11.3>
- Source archive: <https://github.com/JuliaStrings/utf8proc/archive/refs/tags/v2.11.3.tar.gz>
- Verified archive SHA-256: `abfed50b6d4da51345713661370290f4f4747263ee73dc90356299dfc7990c78`
- Unicode data version: 17.0.0
- Vendored files: upstream `utf8proc.c`, `utf8proc_data.c`, `utf8proc.h`, and the unmodified full `LICENSE.md`.
- Changes: no upstream source changes. `utf8proc_data.c` is included by `utf8proc.c` as in upstream's Makefile build, so SwiftPM compiles only `utf8proc.c`.
- Consumer: the `ODShared` Swift target only; no public host ABI or runtime package dependency.

`GuestNameKeyV1` passes explicit input lengths to `utf8proc_map` and uses only `STABLE|DECOMPOSE`, then `STABLE|DECOMPOSE|CASEFOLD`. The project policy and Unicode data license details are in [`docs/policies/DEPENDENCIES.md`](../../../../docs/policies/DEPENDENCIES.md).
