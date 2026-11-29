# Stage 11 COM2 HELLO/CAPABILITIES PIO probe

`agent_pio_probe.bin` is guest code assembled from `entry.S` by
`tools/build/build_stage11_agent_probe.py`. The committed `manifest.json` records
the source, linker script, generated binary hashes and toolchain used to create
the fixture. Regenerate it with:

```sh
python3 tools/build/build_stage11_agent_probe.py --install-fixture
```

This is a Long64 CPL0 firmware-board probe, not an OS agent. It configures the
opt-in COM2 UART and sends a fixed, normative v1 `HELLO` frame (seq 1, Linux,
build `probe-1`) byte-by-byte with CPU `OUT DX,AL`. It polls LSR.DR and receives
the complete 48-byte `CAPABILITIES` frame through CPU `IN AL,DX`, storing it at
guest physical/linear address `0x00800000`, then halts. The board test supplies
CAPABILITIES in five-byte fragments through the host `AgentChannel`; it does not
inject guest register state or bypass CPU PIO.

The fixture proves frame bytes traverse guest CPU PIO through COM2 on the
firmware board. The production Swift host service accepts the same HELLO frame
and emits the same CAPABILITIES frame bytes in a separate golden test, which
passed 1/1. The Swift unit test uses a fake channel, so it does not run the
service against the CPU fixture in one session. `CAPABILITIES` is stored but
not parsed by the guest; `TIME_SYNC`, `SHUTDOWN`, VMHost/control-v2 guest
integration, and OS compatibility remain unproven.
