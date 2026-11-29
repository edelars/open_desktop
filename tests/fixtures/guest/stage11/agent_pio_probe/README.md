# Stage 11 COM2 PIO probe

`agent_pio_probe.bin` is guest code assembled from `entry.S` by
`tools/build/build_stage11_agent_probe.py`. The committed `manifest.json` records
the source, linker script, generated binary hashes and toolchain used to create
the fixture. Regenerate it with:

```sh
python3 tools/build/build_stage11_agent_probe.py --install-fixture
```

This is a Long64 CPL0 firmware-board probe, not an OS agent. It configures the
opt-in COM2 UART, polls LSR.DR, reads two bytes with CPU `IN AL,DX`, stores them
at guest physical/linear address `0x00800000`, sends `OK` with CPU `OUT DX,AL`,
then halts. The test injects the two input bytes through the host
`AgentChannel`; it does not inject guest register state or bypass CPU PIO.

The fixture proves only guest CPU PIO routing through COM2 on the firmware
board. It does not prove the S11-23 `HELLO`/`CAPABILITIES`, `TIME_SYNC`,
`SHUTDOWN` protocol dialogue, VMHost/control-v2 integration, or OS compatibility.
