# A7.1 in-progress AVX profile inventory (2026-12-20)

The [26 December follow-up](#a72e-20261226) records changes since the
original worksheet, including the status of the AVX2-only forms in
Tables 14-19 and 14-20.
The [A7.3 audit](#a73-state-and-addressing) covers additional Long64
address forms and the state a guest can observe before enabling AVX.
See the [27 December checkpoint](#admission-evidence-on-27-december)
for the current scope, measured paths and remaining acceptance criteria.
The [Windows development build](#windows-development-build) describes
the subsequent CPUID change and the boundaries of manual testing.

The original inventory of 20 December made no CPUID changes. The AVX2
promoted/VEX-only families, AVX-base Tables 14-1 through 14-7, and
AVX-VNNI/INT8/INT16 forms are inventoried with encoding worksheets. A7.1 is
not complete until every advertised AVX-base form's opcode/prefix, reserved
fields, exception priority, memory behavior and directed test status are
reconciled against its Vol. 2 entry. This document is
deliberately fail-closed. “Decoded” or “has an
executor” does not mean that every encoding form, memory fault rule, prefix
constraint, and #UD ordering has passed the profile contract.

## Pinned sources and feature ownership

The normative baseline is Intel SDM combined Volumes 1–4, document 325462-090
(revision 090), especially Vol. 1 §§14.6–14.8 and Tables 14-18–14-20, Vol. 2
instruction entries and CPUID entries, and Vol. 1 feature-enumeration material. The official PDF is [Intel SDM rev. 090
(Vol. 1–4)](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
For later dot-product families use Intel document 319433-052, *Intel Architecture
Instruction Set Extensions and Future Features Programming Reference*, Table
2-45–2-48 (VNNI-INT8/INT16 encodings), and document 319433-059, September 2025,
Table 1-3 at PDF p. 27 (current CPUID leaf/subleaf bit assignments):
[Intel instruction reference 319433-052](https://cdrdv2-public.intel.com/819680/architecture-instruction-set-extensions-programming-reference.pdf#page=119),
[Intel extension reference 319433-059](https://cdrdv2-public.intel.com/865891/319433-059-architecture-instruction-set-extensions-programming-reference_2025-0930.pdf#page=27).
Per-form encoding references include [VPDPBUSD](https://intel.github.io/SDM/instruction/VPDPBUSD.html),
[VPDPWSSD](https://intel.github.io/SDM/instruction/VPDPWSSD.html), and
[VPERM2I128](https://intel.github.io/SDM/instruction/VPERM2I128.html).

Feature bits are independent declarations, not shorthand for “some VEX code
works”:

| Feature-owned contract | CPUID declaration | Architectural state prerequisite | Forms covered by that bit |
| --- | --- | --- | --- |
| AVX base | `CPUID.01H:ECX[28]` AVX, with `ECX[26]` XSAVE and `ECX[27]` OSXSAVE | In protected/long mode, CR4.OSXSAVE must be set; XCR0[1] (SSE) and XCR0[2] (YMM) must both be 1 for VEX SIMD. VEX.128 also clears destination bits 255:128. | AVX VEX forms whose SDM instruction entry says AVX, including VEX.128 integer legacy promotions and AVX floating-point/move/logical forms. Does not imply AVX2, FMA, F16C, AES, PCLMUL, or other separate feature bits. |
| AVX2 | `CPUID.07H:0:EBX[5]` | AVX base prerequisites above; XCR0 mask `0x6` | SDM AVX2 promoted VEX.256 integer forms, AVX2-only VEX integer forms at L=0/1, broadcasts, permutes, masks, gather, and other forms whose individual SDM entry says AVX2. Do not infer AVX2 from VEX prefix or AVX VEX.128 support. |
| AVX-VNNI | `CPUID.07H:1:EAX[4]` | AVX base prerequisites above; XCR0 mask `0x6` | VEX.128/256 `VPDPBUSD`, `VPDPBUSDS`, `VPDPWSSD`, and `VPDPWSSDS` encodings with the AVX-VNNI form constraints in their SDM entries. This is distinct from AVX2. |
| AVX-VNNI-INT8 | `CPUID.07H:1:EDX[4]` (319433-059 Table 1-3) | AVX base prerequisites above; XCR0 mask `0x6` | Newer signed/unsigned byte dot-product forms (`VPDPBSSD/S`, `VPDPBSUD/S`, `VPDPBUUD/S`) from the 2025 extension reference. This is not the AVX-VNNI bit and not opcode 52/53. |
| AVX-VNNI-INT16 | `CPUID.07H:1:EDX[10]` (319433-059 Table 1-3) | AVX base prerequisites above; XCR0 mask `0x6` | `VPDPWSUD/S`, `VPDPWUSD/S`, `VPDPWUUD/S` VEX word-dot-product forms (319433-052 Tables 2-47–2-48). This is distinct from AVX-VNNI `VPDPWSSD/S` opcode 52/53. |

The execution order required for any advertised VEX SIMD form is the common
architectural gate before operand access: invalid encoding/prefix constraints
and mode checks, then CR4.OSXSAVE (`#UD` if clear), then XCR0 SSE/YMM (`#UD` if
either required component is clear), then instruction-specific checks and
operand/memory accesses. The exact architectural priority must be checked
against the individual SDM entry when multiple exceptions are possible. AVX
base and extension CPUID bits cannot make an unsupported form legal. EVEX,
AVX-512, AVX10, AMX, and non-VEX encodings are outside the AVX/AVX2/AVX-VNNI
profile gates in this document.

## AVX-base VEX form inventory (SDM Tables 14-1 through 14-7)

The rows below enumerate the mnemonic forms in the pinned SDM's AVX tables.
Forms are grouped only where the same width/operand/feature envelope applies.
Each `VEX.128/256` statement follows the SDM table; scalar and integer-only
promotions are explicitly width-limited. `VEX.vvvv`, W, map, mandatory prefix,
ModRM direction, and memory size remain instruction-specific and are called
out where a shared template is valid. The final column reflects local source
and test evidence; any row marked partial or unverified remains a profile gate.

| SDM table and exact forms | Shared encoding and dependency envelope | Current local route / tests | Status |
| --- | --- | --- | --- |
| **14-1 packed/scalar moves and unpack:** `VMOVUPS`, `VMOVSS`, `VMOVUPD`, `VMOVSD`, `VMOVLPS/LPD`, `VMOVHPS/HPD`, `VMOVLHPS`, `VMOVHLPS`, `VMOVDDUP`, `VMOVSLDUP`, `VUNPCKLPS/LPD`, `VUNPCKHPS/HPD`, `VMOVAPS`, `VMOVSHDUP`, `VMOVAPD` | AVX + XCR0 SSE/YMM, `0F` map with opcode/prefix from each legacy mnemonic. Scalar and partial-lane moves are VEX.128 only; packed entries marked yes in both columns have L=0/1. Load/store direction and vvvv-reserved vs merge/source roles are per Vol.2 form. | `VexMove128/Reg/Scalar/ScalarStore`; tests cover representative VMOVDQU, MOVNTDQ, scalar moves, not every listed form. | Partial; lane merge, alignment, register/memory, reserved-vvvv and width cases remain per-form work. |
| **14-2 packed arithmetic, vector:** `VSQRTPS/PD`, `VRSQRTPS`, `VRCPPS`, `VADDPS/PD`, `VSUBPS/PD`, `VMULPS/PD`, `VDIVPS/PD`, `VCVTPS2PD`, `VCVTPD2PS`, `VCVTDQ2PS`, `VCVTPS2DQ`, `VCVTTPS2DQ`, `VCVTTPD2DQ`, `VCVTPD2DQ`, `VCVTDQ2PD`, `VMINPS/PD`, `VMAXPS/PD`, `VHADDPS/PD`, `VHSUBPS/PD`, `VCMPPS/PD`, `VADDSUBPS/PD`, `VDPPS`, `VROUNDPS/PD` | AVX + XCR0. Most packed arithmetic forms have VEX.128/256; map/pp selects opcode types, ModRM.reg is destination and ModRM.r/m is source2; three-source forms use vvvv=src1. Packed unary sqrt/reciprocal forms reserve vvvv; scalar reciprocal forms use vvvv as merge source. Compare/DP/round forms carry imm8; 0F3A is used by imm forms. Per-form SDM Vol.2 entry controls exact pp/W/L and scalar-size conversions. | `VexFpArith` and `VexFpMisc` + `step_vex_fp`; ROUND, VHADD/VHSUB, packed and scalar reciprocal forms have named direct tests. | See [A7.3 arithmetic](#basic-avx-arithmetic), [VADDSUB and VDPPS](#packed-alternating-arithmetic-and-floating-point-dot-products) and the per-form worksheets below. |
| **14-5 scalar arithmetic and conversions:** `VCVTSI2SS/SD`, `VCVTTSS/SD2SI`, `VCVTSS/SD2SI`, `VUCOMISS/SD`, `VRSQRTSS`, `VRCPSS`, `VCOMISS/SD`, `VADDSS/SD`, `VSUBSS/SD`, `VMULSS/SD`, `VDIVSS/SD`, `VSQRTSS/SD`, `VCVTSS2SD`, `VCVTSD2SS`, `VMINSS/SD`, `VMAXSS/SD` | AVX + XCR0, VEX scalar. Opcode map/prefix chooses SS/SD; scalar L may be LIG; vvvv is merge/source for vector destinations and reserved for GPR/flags outputs; GPR conversion variants change ModRM direction and W sizing. | `VexCvtFromInt`, `VexCvtToInt`, `VexFpArith`, `VexMoveScalar`; selected directed tests. | See [A7.3 arithmetic](#basic-avx-arithmetic) and the per-form scalar worksheet. The new arithmetic checks use L=0 for scalar forms. |
| **14-3 packed moves and data processing:** `VMOVAPS/APD/DQA`, `VMOVUPS/UPD/DQU`, `VMOVMSKPS/PD`, `VLDDQU`, `VMOVNTPS/PD/DQ`, `VMOVSHDUP/SLDUP/DDUP`, `VUNPCKHPD/HPS/LPD/LPS`, `VBLENDPS/PD`, `VSHUFPD/PS`, `VBLENDVPS/PD`, `VPTEST`, `VXORPS/PD`, `VORPS/PD`, `VANDNPD/NPS`, `VANDPD/PS` | AVX + XCR0; Table14-3 gives VEX.128/256 for these packed forms. `VPTEST` writes flags; blends use immediate or extra mask source as specified; normal logical forms use destination/vvvv/rm. Aligned vs unaligned/non-temporal memory rules are separate per opcode. | `VexMove128/Reg`, `VexLogicPermute`, `VexCross` and common move/logic steps; bitwise logic and both immediate/variable blend families have direct tests. | Partial; `VLDDQU` and remaining move/data-processing forms still need exact route/test verification. |
| **14-3 with Table14-18 AVX2-width exception:** `VMOVNTDQA` | VEX.128 is AVX-owned; VEX.256 is AVX2-owned. Non-temporal aligned memory form; exact opcode and vvvv reserved value from the Vol.2 entry. | `VexMove128` aligned-load route; `vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit` proves exact L0/L1 lane reads, alignment, second-lane fault, high destination and XCR0 gate. | Direct interpreter evidence exists for both widths; no feature-bit or performance claim follows. |
| **14-4/14-6 AVX new forms:** `VBROADCASTF128`, `VBROADCASTSD`, `VBROADCASTSS` memory-source forms, `VMASKMOVPS/PD` load and store, `VEXTRACTF128`, `VINSERTF128`, `VPERMILPD` register and imm8 forms, `VPERMILPS` register and imm8 forms, `VPERM2F128`, `VTESTPS/PD`, `VZEROALL`, `VZEROUPPER` | AVX + XCR0; broadcast rows here are memory-source forms (XMM-register broadcast forms are AVX2). `VBROADCASTF128` is `66.0F38 1A`, `VBROADCASTSD` `66.0F38 19`, `VBROADCASTSS` `66.0F38 18`; `VINSERTF128`/`VEXTRACTF128` are `66.0F3A 18/19 /r ib`; `VPERM2F128` is `66.0F3A 06 /r ib`; `VPERMILPS/PD` register-control forms are `66.0F38 0C/0D /r`, immediate forms are `66.0F3A 04/05 /r ib`. Widths are as explicitly listed (mostly VEX.256; masked move and VPERMIL/VTEST include VEX.128). Immediate forms add imm8; VEX.vvvv is reserved for broadcasts/extract/zero and source-bearing for permutes/mask moves. Memory destinations occur for extracts and masked stores. | `VexCross`, `VexZeroUpper`, and handlers; tests cover selected broadcasts, permutes, extract/insert and zeroing. No mask-move route confirmed. | Partial; masked memory suppression/fault behavior and flags/operand restrictions remain open. |
| **14-5 SSE/SSE2 VEX.128 integer forms:** `VPAND/PANDN/POR/PXOR`, `VPCMPEQB/W/D`, `VPCMPGTB/W/D`, `VPADDQ`, `VPSUBQ`, `VPMADDWD`, `VPAVGB/W`, `VPMULUDQ`, `VPMULLW`, `VPMULHUW/HW`, `VPSUBSW`, `VPADDSW`, `VPSADBW`, `VPADDUSB/USW`, `VPADDSB`, `VPSUBUSB/USW/SB`, `VPMINUB/SW`, `VPMAXUB/SW`, `VPADDB/W/D/Q`, `VPSUBB/W/D/Q`, immediate and variable `VPSLLW/D/Q`, `VPSRLW/D/Q`, `VPSRAW/D`, `VPSLLDQ`, `VPSRLDQ` | AVX state. L=0 is AVX; valid L=1 forms are AVX2-owned. Most use 0F/66, ModRM.reg destination, vvvv src1 and ModRM.r/m src2. Immediate shifts instead encode destination in VEX.vvvv and use ModRM.reg as opcode extension; variable shifts use NDS and an XMM/m128 count. | `VexSse2Int`/`step_vex_sse2_int` contains a partial kind filter. The six integer compare forms have direct real-byte L=0/1 execution/fault coverage in `a7_2d_vex_sse2_integer_compares_decode_execute_and_fault_atomically`; other listed rows remain unevenly covered. | Partial; unimplemented VEX.128 rows keep the AVX base profile uncertified. |
| **14-5 SSSE3 VEX forms:** `VPHADDW/D/SW`, `VPHSUBW/D/SW`, `VPMULHRSW`, `VPSIGNB/W/D`, `VPABSB/W/D`, `VPALIGNR`, `VPSHUFB`, `VPMADDUBSW` | AVX + XCR0; historical SSSE3 mnemonic family does not add a CPUID.1 ECX[9] prerequisite to these VEX forms. `VPHADDW/D/SW`, `VPHSUBW/D/SW`, `VPSHUFB`, `VPALIGNR`, `VPMADDUBSW`, `VPSIGNB/W/D` and `VPABSB/W/D` have L=0 AVX and L=1 AVX2 forms. Most are map 0F38/pp=66, with immediate `VPALIGNR` using 0F3A. Operand source roles/reserved vvvv are per form. | `VexCross` includes PABS; the NDS integer route includes the listed forms. Direct L1 evidence for VPHADD, VPHSUB, VPSHUFB, VPALIGNR, VPMADDUBSW, VPSIGN and PABS is in their named `a7_2e_*` tests, including `a7_2e_vpabs_byte_word_dword_widths_memory_and_gates`; the PABS matrix also closes the previously missing L0 VPABSW case. | Partial; no global AVX VEX-base completeness. |
| **14-5 SSE4.1 VEX.128 forms:** `VDPPD`, `VPHMINPOSUW`, `VMPSADBW`, `VPMAXSB/SD/UD/UW`, `VPMINSB/SD/UD/UW`, `VPMOVSXBW/BD/BQ/WD/WQ/DQ`, `VPMOVZXBW/BD/BQ/WD/WQ/DQ`, `VPMULDQ`, `VPMULLD`, `VROUNDSS/SD` | AVX + XCR0; historical SSE4.1 mnemonic family does not add CPUID.1 ECX[19] to these VEX forms. VEX.128 only in Table14-5. Opcode maps include 0F38/0F3A; widening sources are narrower than destinations; scalar round is LIG (recommended L=0); opcode-specific pp/W and vvvv are per Vol.2 entry. | VEX `VPMOVSXBD`, `VPMOVSXDQ`, `VPMULLD`, `VPMULDQ` are decoded by `VexAvx2` kind handling with L=0 accepted; a directed `VPMOVSXBD m32` test exercises a VEX.128 form. Other VEX.128 routes remain incomplete. | Partial/unverified; legacy SSE4.1 routes do not establish all VEX implementation. |
| **14-5 SSE4.2 VEX.128 forms:** `VPCMPGTQ`, `PCMPESTRI/M`, `PCMPISTRI/M` | AVX + XCR0; historical SSE4.2 mnemonic family does not add a CPUID.1 ECX[20] prerequisite to these VEX forms. VEX.128 only. Vector compare uses two vector sources; string forms have imm8 and GPR/index outputs; individual Vol.2 entries define reserved fields and memory widths. | No VEX decoder route confirmed for these forms; legacy string/compare paths exist. | [Qword and string comparisons](#b14-5-string-qword) have direct tests. Only the qword comparison has an AVX2 YMM form. |
| **14-5 separate CPUID VEX forms:** `VPCLMULQDQ`, `VAESDEC/DECLAST`, `VAESENC/ENCLAST`, `VAESIMC`, `VAESKEYGENASSIST` | VEX.128 AES-round forms require AVX state + CPUID.01H:ECX[25] AES; VEX.256 VAES round forms use CPUID.07H:0:ECX[9] VAES plus AVX state. VEX.128 VPCLMULQDQ requires CPUID.01H:ECX[1] PCLMULQDQ plus AVX; VEX.256 VPCLMULQDQ uses CPUID.07H:0:ECX[10]. AESIMC/KEYGEN are VEX.128 only. | VPCLMUL returns `Operation::Evex` with VEX metadata; VAES routes to `Operation::Aes`; separate feature paths. | Separate feature contracts; must not be implied by AVX base. |
| **14-5 POPCNT row:** legacy `POPCNT` | `CPUID.01H:ECX[23]`; GPR instruction, not AVX vector state even though listed in the promotion table. | Separate GPR route. | Excluded from AVX SIMD/XCR0 contract. |
| **14-7 VEX.128 non-arithmetic:** `VLDMXCSR`, `VSTMXCSR`, `VMOVSS/SD`, `VCMPSS/SD`, `VMOVHPS/HPD`, `VMOVLPS/LPD`, `VMOVLHPS/HLPS`, `VMOVQ/D`, `VPACKUSWB`, `VPACKSSDW`, `VPACKSSWB`, `VPUNPCKHBW/HWD/HDQ/HQDQ`, `VPUNPCKLBW/LWD/LDQ/LQDQ`, `VPSHUFHW/LW/D`, `VPMOVMSKB`, `VMASKMOVDQU`, `VPAND/PANDN/POR/PXOR`, `VPINSRW`, `VPEXTRW`, `VPALIGNR`, `VPSHUFB`, `VEXTRACTPS`, `VINSERTPS`, `VPACKUSDW`, `VPCMPEQQ`, `VPBLENDVB/W`, `VPEXTRW/B/D/Q`, `VPINSRB/D/Q` | AVX state; historical SSSE3/SSE4.1 family names do not add their legacy CPUID bits to VEX forms unless an individual Vol. 2 entry explicitly assigns that dependency. Direction, map 0F/0F38/0F3A, immediate, vvvv reservation, GPR/memory size and L ownership differ by mnemonic. | VEX integer subset includes direct row evidence for PUNPCK/PACK, SSSE3/SSE4.1 promotions, blends and string forms; VEX MOV/FP paths and MXCSR tests are separate. Integer insertion/extraction still has open forms. | Partial overall; this task closes PUNPCK/PACK result/width/fault rows, with wrong-pp architectural #UD mapping still unresolved. |

These groups exhaust the AVX-base mnemonic families named by Tables 14-1–14-7,
but they are not yet a fully filled Vol. 2 encoding worksheet: for each listed
mnemonic, precise opcode/pp/W/L, legal ModRM forms, vvvv reserved/source role,
fault class and directed test still require a row-level audit. This limitation
is intentional and fail-closed; do not mark A7.1 complete until those cells
are linked per form.

### Exact-form worksheet: Table 14-1 move/unpack subset

The rows below pin the legacy-promoted move/unpack encodings to Intel SDM
Vol. 2 entries (revision 090). `NP` means no mandatory prefix; `LIG` means the
L bit is ignored by the instruction (scalar entries still operate on XMM
state; Intel recommends encoding scalar instructions with L=0); “reserved
vvvv” means the encoded field must be `1111b`. These are encoding contracts,
not claims that local execution covers all edge cases.

| Exact VEX form(s) | Map/opcode/pp/W/L | ModRM and vvvv contract | Local route / validation |
| --- | --- | --- | --- |
| <a id="b14-1-moves"></a>`VMOVUPS xmm/ymm, xmm/ymm/m128/m256`; `VMOVUPS m128/m256, xmm/ymm` | `0F 10` load, `0F 11` store; NP; WIG; L=0/1 | Load/store direction is distinct. VEX.vvvv reserved; memory width follows L. | `VexMove128/Reg`; representative unaligned move tests, not all forms. |
| `VMOVUPD xmm/ymm, xmm/ymm/m128/m256`; `VMOVUPD m128/m256, xmm/ymm` | `66.0F 10` load, `66.0F 11` store; WIG; L=0/1 | VEX.vvvv reserved; direction and width follow opcode/L. | Same move route; exact 66-prefix + memory cases not all directed. |
| `VMOVAPS xmm/ymm, xmm/ymm/m128/m256`; `VMOVAPS m128/m256, xmm/ymm` | `0F 28` load, `0F 29` store; NP; WIG; L=0/1 | VEX.vvvv reserved; aligned memory forms can fault on alignment. | `VexMove128/Reg`; alignment and all widths need directed checks. |
| `VMOVAPD xmm/ymm, xmm/ymm/m128/m256`; `VMOVAPD m128/m256, xmm/ymm` | `66.0F 28` load, `66.0F 29` store; WIG; L=0/1 | VEX.vvvv reserved; aligned memory forms can fault on alignment. | Same route; no full aligned-form matrix verified. |
| `VMOVSS xmm1, xmm2, xmm3` | `F3.0F 10 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | NDS register form: ModRM.reg=dst, vvvv=merge source, r/m=low scalar source. Upper YMM is zeroed. | `VexMoveScalar`; selected merge case; paired scalar load/store test covers zeroing, exact widths and adjacent bytes. |
| `VMOVSS xmm1, m32` | `F3.0F 10 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | Memory-only load form; vvvv reserved and noncanonical values #UD; low dword loaded and all higher XMM/YMM bits zeroed. | `VexMoveScalar`; exact 4-byte read and upper zero tested; page-fault atomicity covered by staged scalar route. |
| `VMOVSS m32, xmm` | `F3.0F 11 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | Store form; ModRM.reg is source; VEX.vvvv reserved and noncanonical values #UD. | `VexMoveScalarStore`; exact 4-byte store and adjacent-byte preservation tested. |
| `VMOVSS xmm1, xmm2, xmm3` (opcode 11 register form) | `F3.0F 11 /r`; WIG; LIG (recommended L=0) | Destination encoded by ModRM.r/m; ModRM.reg is scalar source; vvvv is merge source. | `VexMoveScalar`; opcode-11 register merge and upper-zero case tested. |
| `VMOVSD xmm1, xmm2, xmm3` | `F2.0F 10 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | NDS register form: ModRM.reg=dst, vvvv=merge source, r/m=low 64-bit source; upper YMM zeroed. | `VexMoveScalar`; selected merge case; paired scalar load/store test covers zeroing, exact widths and adjacent bytes. |
| `VMOVSD xmm1, m64` | `F2.0F 10 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | Memory-only load form; vvvv reserved and noncanonical values #UD; low qword loaded and all higher XMM/YMM bits zeroed. | `VexMoveScalar`; exact 8-byte read and upper zero tested; page-fault atomicity covered by staged scalar route. |
| `VMOVSD m64, xmm` | `F2.0F 11 /r`; WIG; LIG (software should use L=0; L=1 fail-closed Unsupported as potentially unpredictable) | Store form; ModRM.reg is source; VEX.vvvv reserved and noncanonical values #UD. | `VexMoveScalarStore`; exact 8-byte store and adjacent-byte preservation tested. |
| `VMOVSD xmm1, xmm2, xmm3` (opcode 11 register form) | `F2.0F 11 /r`; WIG; LIG (recommended L=0) | Destination encoded by ModRM.r/m; ModRM.reg is scalar source; vvvv is merge source. | `VexMoveScalar`; opcode-11 register merge and upper-zero case tested. |
| `VMOVLPS xmm1, xmm2, m64`; `VMOVLPS m64, xmm` | `0F 12` load, `0F 13` store; WIG; L=0 (L=1 #UD); load ModRM.r/m memory-only | Load merges low 64 bits from memory and retains high half from vvvv; store uses reserved vvvv and ModRM.reg source. The register-source opcode 12 form is the distinct VMOVHLPS. | `VexMovePartial/Store`; exact m64, unaligned, merge and adjacent-byte behavior tested; page-crossing #PF leaves destination unchanged. |
| `VMOVHPS xmm1, xmm2, m64`; `VMOVHPS m64, xmm` | `0F 16` load, `0F 17` store; WIG; L=0 (L=1 #UD); load ModRM.r/m memory-only | Load merges high 64 bits from memory and retains low half from vvvv; store uses reserved vvvv and ModRM.reg source. The register-source opcode 16 form is the distinct VMOVLHPS. | `VexMovePartial/Store`; exact m64, unaligned, merge and adjacent-byte behavior tested. |
| `VMOVLPD xmm1, xmm2, m64`; `VMOVLPD m64, xmm` | `66.0F 12` load, `66.0F 13` store; WIG; L=0 (L=1 #UD); load ModRM.r/m memory-only | Load merges low 64 bits from memory and retains high half from vvvv; store uses reserved vvvv and ModRM.reg source. Register ModRM form is invalid. | `VexMovePartial/Store`; exact m64 load/store and register-form #UD tested. |
| `VMOVHPD xmm1, xmm2, m64`; `VMOVHPD m64, xmm` | `66.0F 16` load, `66.0F 17` store; WIG; L=0 (L=1 #UD); load ModRM.r/m memory-only | Load merges high 64 bits from memory and retains low half from vvvv; store uses reserved vvvv and ModRM.reg source. Register ModRM form is invalid. | `VexMovePartial/Store`; exact m64 load/store and register-form #UD tested. |
| `VMOVLHPS xmm1, xmm2, xmm3`; `VMOVHLPS xmm1, xmm2, xmm3` | `0F 16` and `0F 12` respectively; NP; WIG; L=0 (L=1 #UD); ModRM.r/m must be register | Register-only forms use vvvv and r/m as distinct sources; LHPS places r/m.low into dest.high and src1.low into dest.low; HLPS places r/m.high into dest.low and src1.high into dest.high. | `VexMovePartial`; directed distinct-source and alias cases, upper-YMM zeroing, VEX.R/B extension decode and invalid L/form checks pass. |
| `VMOVDDUP xmm, xmm/m64`; `VMOVDDUP ymm, ymm/m256` | `F2.0F.WIG 12 /r`; L=0/1, AVX | VEX.vvvv reserved=1111b; ModRM.reg=dst, r/m=XMM/YMM or memory. L0 memory is exactly m64; L1 memory is m256. Duplicate the first qword of each 128-bit lane into both qword positions. | `VexSse3Duplicate` / `step_vex_sse3_duplicate`; `a7_2c_vmovddup_uses_m64_for_l0_and_m256_for_l1` covers L/W, register/memory, exact m64/m256 reads, page-boundary m64 no-overread, faults, aliases/high regs, reserved-vvvv/XCR0-before-read and unchanged MXCSR/RFLAGS. Opcode 12 pp=00/66/F3 remain separate valid VMOVLPS/VMOVLPD/VMOVHLPS/VMOVSLDUP neighbors; there is no wrong-pp encoding to reject for this opcode. |
| `VMOVSLDUP xmm/ymm, xmm/ymm/m128/m256`; `VMOVSHDUP xmm/ymm, xmm/ymm/m128/m256` | `F3.0F 12` (`SLDUP`), `F3.0F 16` (`SHDUP`); WIG; L=0/1 | VEX.vvvv reserved; dword duplication is lane-local; each 128-bit lane selects dwords 0,0,2,2 or 1,1,3,3. | `VexSse3Duplicate` / `step_vex_sse3_duplicate`; `a7_2c_vmov_sldup_shdup_duplicate_dwords_by_128_bit_lane` covers both opcodes, L/W matrix, unaligned exact-width m128/m256 reads, transactional page faults, aliases/high registers, reserved-vvvv/pp and XCR0-before-read. |
| `VUNPCKLPS xmm, xmm, xmm/m128`; `ymm, ymm, ymm/m256`; same for `VUNPCKHPS` | `VEX.128/256.NP.0F.WIG 14` (low), `15` (high); L=0/1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; both register sources use XMM/YMM by L. VEX.128 zeroes upper YMM; VEX.256 unpacks independently within each 128-bit lane. | `VexLogicPermute` / `step_vex_logic_perm`; exact register cases for both forms and widths, WIG values, destination alias, unaligned m128/m256, second-half #PF atomicity, OSXSAVE/XCR0-before-read and no MXCSR/RFLAGS changes pass. F2/F3 pp combinations decode Invalid/#UD before operand access under the SDM illegal-opcode rule. |
| `VUNPCKLPD xmm, xmm, xmm/m128`; `ymm, ymm, ymm/m256`; same for `VUNPCKHPD` | `VEX.128/256.66.0F.WIG 14` (low), `15` (high); L=0/1 | Same NDS roles as PS, with qword elements; each YMM 128-bit lane unpacks its own low/high qwords. | Same route and directed coverage, including distinct lane values and exact unaligned m128/m256 source reads. |

Source for this worksheet: Intel SDM rev. 090, Vol. 2 entries `MOVUPS`,
`MOVUPD`, `MOVAPS`, `MOVAPD`, `MOVSS`, `MOVSD`, `MOVLPS`, `MOVHPS`,
`MOVLHPS`, `MOVHLPS`, `MOVDDUP`, `MOVSLDUP`, `MOVSHDUP`, `UNPCKLPS`,
`UNPCKHPS`, `UNPCKLPD`, and `UNPCKHPD`; see the [official combined SDM
Vol. 1–4](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
The worksheet is partial: exceptional cases and some form distinctions still
need independent verification against each named entry, so none of these rows
closes the AVX-base profile gate by itself.

### Exact-form worksheet: Table 14-2 arithmetic core

This bounded subsection records the packed/scalar arithmetic opcode families;
conversion, comparison, dot-product and rounding rows from Table 14-2 remain
outside this worksheet until their per-form entries are checked. `NDS` means
VEX.vvvv supplies the first vector source. All rows are AVX-owned and require
the AVX XCR0 state contract.

| Exact VEX forms | Map/opcode/pp/W/L | ModRM and vvvv contract | Local route / validation |
| --- | --- | --- | --- |
| `VADDPS/PD xmm/ymm, xmm/ymm, xmm/ymm/m128/m256`; `VSUBPS/PD`; `VMULPS/PD`; `VDIVPS/PD` | `0F 58` add, `5C` sub, `59` mul, `5E` div; pp=NP for PS, `66` for PD; WIG; L=0/1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2. | [A7.3 arithmetic](#basic-avx-arithmetic) checks both lengths, WIG, high registers, aliases, memory width and #PF. |
| `VADDSS/SD xmm, xmm, xmm/m32/m64`; `VSUBSS/SD`; `VMULSS/SD`; `VDIVSS/SD` | Same arithmetic opcodes as packed forms; pp=`F3` for SS, `F2` for SD; WIG; LIG (recommended L=0) | NDS: ModRM.reg=dst, vvvv=merge/src1, r/m=scalar src2. Scalar result merges upper XMM lanes from vvvv; upper YMM is zeroed. | [A7.3 arithmetic](#basic-avx-arithmetic) checks the low result, src1 merge, upper zero and scalar memory widths at L=0. |
| `VSQRTPS/PD xmm/ymm, xmm/ymm/m128/m256` | `0F 51`; pp=NP (PS), `66` (PD); WIG; L=0/1 | Unary, ModRM.reg=dst, r/m=source; VEX.vvvv reserved. | [A7.3 arithmetic](#basic-avx-arithmetic) checks C4 and C5, unary source routing and both lengths. |
| `VSQRTSS/SD xmm, xmm, xmm/m32/m64` | `0F 51`; pp=`F3` (SS), `F2` (SD); WIG; LIG (recommended L=0) | ModRM.reg=dst, vvvv=merge source, r/m=scalar source. | [A7.3 arithmetic](#basic-avx-arithmetic) checks the scalar result and merge, including aliased registers and m32/m64 faults. |
| `VRCPPS xmm/ymm, xmm/ymm/m128/m256`; `VRSQRTPS` | `0F 53` reciprocal, `0F 52` reciprocal sqrt; NP; WIG; L=0/1 | Unary, ModRM.reg=dst, r/m=source; VEX.vvvv reserved=1111b. | `VexFpMisc`/`step_vex_fp` reuses `sse_fp::reciprocal`; `a7_2b_vex_reciprocal_packed_*` covers decode, WIG, error-bound/special values, memory width/fault and XCR0. |
| `VRCPSS xmm, xmm, xmm/m32`; `VRSQRTSS` | `0F 53` reciprocal, `0F 52` reciprocal sqrt; `F3`; WIG; LIG | ModRM.reg=dst, vvvv=merge source, r/m=scalar m32 or XMM source. | `VexFpMisc`/`step_vex_fp` reuses `sse_fp::reciprocal`; `a7_2b_vex_reciprocal_scalar_*` covers L=0/1, WIG, live vvvv merge, exact m32/fault, high registers, special values, flags/MXCSR, and XCR0. |
| `VMINPS/PD xmm/ymm, xmm/ymm, xmm/ymm/m128/m256`; `VMAXPS/PD` | `0F 5D` min, `0F 5F` max; pp=NP (PS), `66` (PD); WIG; L=0/1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2. NaN and signed-zero semantics must match SDM. | [A7.3 arithmetic](#basic-avx-arithmetic) checks both zero orders, QNaN/SNaN in each operand, masked and unmasked invalid and mixed exceptions across YMM halves. |
| `VMINSS/SD xmm, xmm, xmm/m32/m64`; `VMAXSS/SD` | `0F 5D` min, `0F 5F` max; pp=`F3` (SS), `F2` (SD); WIG; LIG (recommended L=0) | NDS scalar merge: ModRM.reg=dst, vvvv=src1/merge, r/m=src2. | [A7.3 arithmetic](#basic-avx-arithmetic) covers signed zeros, NaNs, merge and #XM without destination writeback. |
| `VHADDPS/PD`, `VHSUBPS/PD`, `VADDSUBPS/PD` (xmm/ymm) | `0F 7C` HADD, `7D` HSUB with pp=`F2` (PS), `66` (PD); `0F D0` ADDSUB with pp=`F2` (PS), `66` (PD); WIG; L=0/1 | NDS, ModRM.reg=dst, vvvv=src1, r/m=src2. | `a7_2c_vex_horizontal_fp_*` covers VHADD and VHSUB with aliases, exact widths, MXCSR and fault priority. The [VADDSUB tests](#packed-alternating-arithmetic-and-floating-point-dot-products) cover both lengths and both element widths. |

Source for this subsection: Intel SDM rev. 090 Vol. 2 entries `ADDPS/PD/SS/SD`,
`SUBPS/PD/SS/SD`, `MULPS/PD/SS/SD`, `DIVPS/PD/SS/SD`, `SQRTPS/PD/SS/SD`,
`RCPPS/SS`, `RSQRTPS/SS`, `MINPS/PD/SS/SD`, `MAXPS/PD/SS/SD`, `HADDPS/PD`,
`HSUBPS/PD`, and `ADDSUBPS/PD`. This worksheet does not include arithmetic
exception priority, MXCSR edge cases, or all faulting memory forms and therefore
does not certify these operations for a feature bit.

### Exact-form worksheet: Table 14-2 conversions and immediate forms

| Exact VEX forms | Map/opcode/pp/W/L | ModRM and vvvv contract | Local route / validation |
| --- | --- | --- | --- |
| `VCVTDQ2PS xmm, xmm/m128`; `ymm, ymm/m256` | `0F 5B`; NP; WIG; L=0/1 | Unary, ModRM.reg=dst, r/m=source; VEX.vvvv reserved and must encode 1111b. XMM source/destination at L=0, YMM at L=1. | `VexFpMisc`; WIG and reserved-vvvv #UD, ±2^24/halfway/signed extremes under all four MXCSR modes, PE stickiness, L=0 upper zero, L=1 masked/unmasked mixed-half PE, unaligned m128/m256 and page-crossing #PF no-commit cases pass. |
| `VCVTPS2DQ xmm/ymm, xmm/ymm/m128/m256`; `VCVTTPS2DQ` | `66.0F 5B` (round per MXCSR), `F3.0F 5B` (truncate); WIG; L=0/1 | Unary, ModRM.reg=dst, r/m=source; vvvv reserved. | `VexFpMisc`; directed rounding, signed bounds, m128/m256 widths, XCR0 order, and second-half #PF no-commit tests pass. Unmasked IE suppresses PE from either YMM half on the first #XM; this row remains partial for the full AVX contract. |
| `VCVTPD2DQ xmm, xmm/m128`; `VCVTTPD2DQ` | `F2.0F.WIG E6` (round per MXCSR), `66.0F.WIG E6` (truncate); L=0 | Unary, ModRM.reg=dst XMM, r/m=XMM/m128 source; vvvv reserved and must encode 1111b. Result is two dwords in low 64 bits; bits 127:64 and upper YMM are zero. | `VexFpMisc`; tie rounding, truncation, upper zero, WIG, 16-byte memory width, and isolated signed lower-bound cases pass. Mixed-half unmasked IE/PE fault coverage is L=1 only. |
| `VCVTPD2DQ xmm, ymm/m256`; `VCVTTPD2DQ` | Same pp/map/opcode as preceding row; WIG; L=1 | L selects four-double YMM/m256 source, result remains XMM with four dwords; vvvv reserved and must encode 1111b; upper YMM is zero. | `VexFpMisc`; four-lane result, 32-byte source, signed bounds/indefinite, and low/high unmasked-IE vs opposite-half PE tests pass. |
| `VCVTDQ2PD xmm/ymm, xmm/m64/m128` | `F3.0F E6`; WIG; L=0/1 | Unary, ModRM.reg=dst, r/m source is half-width integer vector; vvvv reserved. | [A7.3 widening test](#basic-avx-arithmetic) covers both widths and W values, high registers, #PF and reserved vvvv. |
| `VCVTPS2PD xmm, xmm/m64`; `VCVTPS2PD ymm, xmm/m128` | `0F 5A`; WIG; L=0/1 | Unary; VEX.vvvv=1111b; source width 64/128 bits, destination width 128/256 bits. | `VexFpMisc`; exact-width reads, normal/subnormal/NaN behavior, DAZ/DE, upper zero and #PF atomicity now have directed coverage. |
| `VCVTPD2PS xmm, xmm/m128`; `VCVTPD2PS xmm, ymm/m256` | `66.0F 5A`; WIG; L=0/1 | Unary; VEX.vvvv=1111b; source width 128/256 bits, XMM destination carries 64/128 result bits and zeroes the remainder. | `VexFpMisc`; all MXCSR rounding modes, range/NaN exceptions, both source widths and #PF atomicity now have directed coverage. |
| `VCMPPS/PD xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8` | `VEX.NDS.128/256.0F.WIG C2` (PS), `VEX.NDS.128/256.66.0F.WIG C2` (PD); L=0/1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; imm8[4:0] selects one of 32 predicates; [7:5] reserved. Each true lane is all ones, false is zero; VEX.128 clears YMM upper state. | `VexFpMisc` + `sse_fp::compare_mask_lane`; all 32 predicates across PS/PD and L=0/1, WIG, operand order/aliases, QNaN signaling matrix, SNaN IE, m128/m256 #PF atomicity and unmasked mixed-lane IE/DE are directed. Nonzero reserved imm8[7:5] remains fail-closed Unsupported because SDM does not specify a #UD. Intel SDM rev. 090, VCMPPS/VCMPPD entries. |
| `VCMPSS xmm, xmm, xmm/m32, imm8`; `VCMPSD xmm, xmm, xmm/m64, imm8` | `VEX.NDS.128.F3.0F.WIG C2` (SS), `VEX.NDS.128.F2.0F.WIG C2` (SD); canonical L=0; L=1 is unpredictable and rejected as Unsupported. | ModRM.reg=dst, vvvv=src1 merge, r/m=src2; imm8[4:0] selects all 32 predicates; [7:5] reserved. Low 32/64 result bits are an all-ones/zero mask; remaining XMM bits merge from src1, YMM upper is zero. Memory width is exactly m32/m64. | `VexFpMisc` + `sse_fp::compare_mask_lane`; all predicates and relation classes for SS/SD, both W encodings, NaN signaling, aliases, merge/zero, exact memory width/#PF, #XM, EFLAGS preservation and OSXSAVE/XCR0 gates are directed. High imm8 bits remain Unsupported without a synthetic #UD. |
| `VDPPS xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8`; `VDPPD xmm, xmm, xmm/m128, imm8` | `66.0F3A 40` (DPPS), `66.0F3A 41` (DPPD); WIG; DPPS L=0/1, DPPD L=0 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; immediate controls multiply/add masks. | [VDPPS](#packed-alternating-arithmetic-and-floating-point-dot-products) has imm8, width, exception priority and fault tests. `a7_2d_vdppd_*` covers VDPPD controls, aliases, NaNs and memory faults. |
| `VROUNDPS xmm/ymm, xmm/ymm/m128/m256, imm8`; `VROUNDPD` | `VEX.128/256.66.0F3A.WIG 08` (PS), `09` (PD); L=0/1 | Unary, ModRM.reg=dst, r/m=source; vvvv reserved (`1111b`); memory width is 16/32 bytes. Imm[1:0]=explicit RC; imm[2]=Round Select (1 uses MXCSR.RC); imm[3]=suppress PE; imm[7:4] ignored. | `VexFpMisc` + `step_vex_fp` + `sse_fp::round`; W=0/1 and L=0/1, all 256 imm values × four MXCSR.RC values, signed zero/qNaN/sNaN, PE suppression and exact m128/m256 fault atomicity are covered. |
| `VROUNDSS xmm, xmm, xmm/m32, imm8`; `VROUNDSD xmm, xmm, xmm/m64, imm8` | `VEX.LIG.66.0F3A.WIG 0A` (SS), `0B` (SD); scalar operations always use XMM | ModRM.reg=dst, vvvv=merge source, r/m=scalar source; low element is rounded, the rest of XMM is copied from vvvv and YMM upper is zero. Memory width is exactly 4/8 bytes. Imm8 fields match the packed forms. | Same route as packed ROUND. Both L encodings, W=0/1, all imm8 values, merge/upper-zero, qNaN/sNaN and masked/unmasked PE/IE are covered. |

### Exact-form worksheet: Table 14-5 scalar VEX forms

| Exact forms | Map/opcode/pp/W/L | Operand/vvvv contract | Current route / validation |
| --- | --- | --- | --- |
| `VCVTSI2SS xmm, xmm, r32/m32`; `VCVTSI2SS xmm, xmm, r64/m64` | `VEX.NDS.LIG.F3.0F.W0 2A /r` (r32/m32), `W1` (r64/m64); canonical L=0 | ModRM.reg=destination XMM, vvvv=merge source, r/m=signed GPR or memory integer source; W selects input width. Low dword is converted, XMM[127:32] merges from vvvv, YMM[255:128] zeroes. | `VexCvtFromInt`; W0/W1 register and memory widths, all MXCSR rounding modes, signed edges, aliases, PE, #PF atomicity and XCR0 ordering pass. L=1 is unpredictable per SDM and rejected as `Unsupported`, not reported as #UD. |
| `VCVTSI2SD xmm, xmm, r32/m32`; `VCVTSI2SD xmm, xmm, r64/m64` | `VEX.NDS.LIG.F2.0F.W0 2A /r` (r32/m32), `W1` (r64/m64); canonical L=0 | ModRM.reg=destination XMM, vvvv=merge source, r/m=signed GPR or memory integer source; W selects input width. Low qword is converted, XMM[127:64] merges from vvvv, YMM[255:128] zeroes. | `VexCvtFromInt`; W0/W1 register and memory widths, 2^53 precision tie and MXCSR rounding, signed edges, aliases, unmasked PE, #PF atomicity and XCR0 ordering pass. L=1 is unpredictable per SDM and rejected as `Unsupported`, not reported as #UD. |
| `VCVTSS2SD xmm, xmm, xmm/m32`; `VCVTSD2SS xmm, xmm, xmm/m64` | `F3.0F.WIG 5A` (SS→SD); `F2.0F.WIG 5A` (SD→SS); LIG, software encodes L=0 | NDS: ModRM.reg=dst, VEX.vvvv=merge source, r/m=scalar source; bits above the converted element through XMM merge from vvvv, YMM high zeroes. | `VexFpMisc`; register/m32/m64 widths, WIG, L=0, merge/upper-zero, rounding, NaN/subnormal flags and exact-width #PF atomicity now have directed tests. L=1 remains Unsupported because SDM warns of cross-generation unpredictable behavior. |
| `VCVTSS2SI r32/r64, xmm/m32`; `VCVTSD2SI r32/r64, xmm/m64` (MXCSR rounding) | `VEX.LIG.F3.0F.W0/W1 2D` (SS), `VEX.LIG.F2.0F.W0/W1 2D` (SD); canonical L=0 | ModRM.reg=GPR destination; r/m=XMM/memory source; VEX.vvvv must be `1111b`; W selects r32/r64 destination. W0 writes a dword and zero-extends the GPR. | `VexCvtToInt`; all four W0/W1 × SS/SD forms, MXCSR modes, exact m32/m64 reads, signed bounds/indefinite, IE/PE masks, W0 zero-extension, #PF atomicity and XCR0 ordering pass. Invalid vvvv is architectural #UD; L=1 stays Unsupported as SDM-unpredictable. |
| `VCVTTSS2SI r32/r64, xmm/m32`; `VCVTTSD2SI r32/r64, xmm/m64` (truncate) | `VEX.LIG.F3.0F.W0/W1 2C` (SS), `VEX.LIG.F2.0F.W0/W1 2C` (SD); canonical L=0 | Same operand direction and reserved-vvvv contract as the MXCSR-rounded conversions; W selects GPR width. Truncation is toward zero independent of MXCSR.RC. | `VexCvtToInt`; truncate-vs-round tests across RC modes, signed bounds, NaN/Inf, precision flag, exact source width and #PF no-commit pass. Invalid vvvv is architectural #UD; L=1 stays Unsupported as SDM-unpredictable. |
| `VUCOMISS xmm, xmm/m32`; `VCOMISS xmm, xmm/m32` | `VEX.LIG.NP.0F.WIG 2E` (UCOMI), `2F` (COMI); L=0 canonical; L=1 is unpredictable and rejected as Unsupported | ModRM.reg=src1, r/m=XMM or exact m32 src2; vvvv must encode 1111b or #UD. ZF/PF/CF encode unordered/greater/less/equal; OF/SF/AF clear; unrelated RFLAGS preserved. UCOMI signals IE for SNaN; COMI for QNaN and SNaN. | `VexFpMisc` / `step_vex_fp`; relation flags, NaNs, DE/DAZ, reserved-vvvv #UD, OSXMMEXCPT delivery, exact m32 reads and #PF atomicity pass directed tests. |
| `VUCOMISD xmm, xmm/m64`; `VCOMISD xmm, xmm/m64` | `VEX.LIG.66.0F.WIG 2E` (UCOMI), `2F` (COMI); L=0 canonical; L=1 is unpredictable and rejected as Unsupported | Same source/flags contract as SS, with low 64-bit operands and exact m64 source width; vvvv must encode 1111b or #UD. | `VexFpMisc` / `step_vex_fp`; relation flags, NaNs, DE/DAZ, reserved-vvvv #UD, OSXMMEXCPT delivery, exact m64 reads and #PF atomicity pass directed tests. |

These scalar forms use XMM state even though SDM describes their L field as
ignored. The common AVX XCR0 gate remains required; encoding L=0 is the safe
software convention called out by Intel for scalar VEX forms.

The `VCVTSI2SS/SD` sub-slice follows Intel SDM rev. 090 Vol. 2A entries
`CVTSI2SS` (p. 3-239) and `CVTSI2SD` (p. 3-237): VEX.NDS, opcode `0F 2A`,
F3/F2 selects SS/SD, and VEX.W selects a signed r/m32 or r/m64 input in 64-bit
mode. ModRM.reg is the destination and VEX.vvvv is the merge source. The
directed tests cover W0/W1 register and exact-width memory operands, all four
MXCSR rounding modes around 2^24/2^53 ties, signed extrema, destination/src1
aliasing, masked and unmasked PE, page-crossing #PF with no destination/MXCSR
commit, and XCR0-before-memory ordering. VEX.L=1 is deliberately returned as
Unsupported because Intel says it can behave unpredictably between processor
generations; this is fail-closed handling, not an architectural #UD claim.
The common public OSXSAVE #UD path is covered by `vex_without_osxsave_is_ud`.
Sources: [Intel SDM rev. 090 Vol. 2A, CVTSI2SS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=939),
[CVTSI2SD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=937).

The scalar float-to-GPR sub-slice follows Intel SDM rev. 090 Vol. 2A
`CVTSS2SI`, `CVTSD2SI`, `CVTTSS2SI`, and `CVTTSD2SI`: opcode `0F 2D` uses
MXCSR.RC, opcode `0F 2C` truncates toward zero, F3/F2 selects SS/SD, and W
selects the r32/r64 destination in 64-bit mode. ModRM.reg names the GPR
destination and ModRM.r/m names XMM or m32/m64; vvvv must be `1111b` or the
encoding is #UD. The directed harness checks both W widths, W0 zero-extension,
all rounding controls versus truncation, signed limits/indefinite, NaN and
infinity IE, inexact PE and unmasked #XM non-commit, exact source widths,
page-crossing #PF with no GPR/MXCSR change, and OSXSAVE/XCR0 gates. L=1 remains
Unsupported because Intel describes it as unpredictable across processor
generations. Sources: [CVTSS2SI, SDM rev. 090](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=942),
[CVTSD2SI](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=933),
[CVTTSD2SI](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=954).

These rows remain an implementation worksheet, not a feature certification.
Every entry marked incomplete must be matched against the exact Vol. 2
operation/exception text and directed interpreter tests before the AVX bit can
be considered complete.

The VCVTPS2DQ/VCVTTPS2DQ sub-slice also tests the shared packed VEX exception
aggregation rule. Intel SDM Rev. 090 Vol. 1 §11.5.3 separates pre-computation
IE/DE/ZE from post-computation OE/UE/PE; its `FP::Prioritize_Exceptions`
pseudocode suppresses post flags if the combined SIMD operation has an
unmasked pre exception. Low- and high-half invalid conversions paired with
masked inexact conversions therefore record IE and raise #XM without recording
PE on that first fault. This is implemented by `vex_exception_flags` for the
shared `step_vex_fp` path, and requires regression coverage for neighboring
VEX FP operation families before it can be considered complete.

Sources: [Intel SDM rev. 090, Vol. 1 §§11.5.3.2–11.5.3.3](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf);
[Intel ISA pseudocode `FP::Prioritize_Exceptions`](https://intel.github.io/SDM/definition/FP_Prioritize_Exceptions.html).

The paired VCVTPD2DQ/VCVTTPD2DQ sub-slice follows Intel SDM rev. 090 Vol. 2A
entries `CVTPD2DQ` and `CVTTPD2DQ`: F2.0F.WIG E6 uses MXCSR rounding,
66.0F.WIG E6 truncates, L=0 reads XMM/m128, and L=1 reads YMM/m256 while the
destination remains XMM. The 256-bit memory form is read as two 16-byte pieces;
a fault in the second piece leaves XMM/YMM destination and MXCSR unchanged.
The directed mixed-half cases use the L=1 form for each instruction, with an
unmasked out-of-range conversion in either half and masked inexact conversions
in the opposite half. Sources: [Intel SDM rev. 090 Vol. 2A, CVTPD2DQ](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=914),
[CVTTPD2DQ](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=945).

The VCVTDQ2PS sub-slice follows Intel SDM rev. 090 Vol. 2A `CVTDQ2PS`:
VEX.128.0F.WIG 5B converts four signed dwords from XMM/m128, while
VEX.256.0F.WIG 5B converts eight from YMM/m256; both forms use MXCSR.RC, can
raise PE, and require VEX.vvvv=1111b. Tests cover exact values at ±2^24, halfway
integers just outside that range, signed 32-bit extremes, all four rounding
modes, sticky PE, and both halves of VEX.256 masked/unmasked PE. Unaligned
sources are accepted; exact 16/32-byte reads that cross a page and fault leave
destination and MXCSR unchanged. A malformed reserved-vvvv encoding now
classifies this known form as Invalid (#UD). Source: [Intel SDM rev. 090 Vol. 2A,
CVTDQ2PS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=913).

The paired VCVTPS2PD/VCVTPD2PS forms follow Intel SDM rev. 090 Vol. 2A:
`0F 5A` is WIG VCVTPS2PD (L=0 reads XMM/m64 and writes XMM; L=1 reads
XMM/m128 and writes YMM), while `66 0F 5A` is WIG VCVTPD2PS (L=0 reads
XMM/m128, L=1 reads YMM/m256; both write XMM and zero all result bits above
the converted pair/vector). Both reserve VEX.vvvv=1111b; a matched encoding
with another value classifies as Invalid/#UD. VCVTPS2PD is exact for normal
inputs and raises DE for a subnormal source unless DAZ converts it to signed
zero; signaling NaNs raise IE, quiet NaNs do not, and exact widening does not
invent PE. VCVTPD2PS uses MXCSR.RC and covers ties, overflow, tiny results,
quiet/signaling NaNs, masked sticky flags and unmasked IE/OE/UE/PE. The mixed
YMM cases also check low/high lane composition and exception aggregation.
Unaligned memory operands are accepted; each exact-width source is read before
destination/MXCSR commit, with an injected page fault preserving both. The
shared VEX XCR0 YMM gate is checked before the memory operand; the shared
CR4.OSXSAVE gate has its general regression in `vex_without_osxsave_is_ud`.
Sources: [Intel SDM rev. 090 Vol. 2A, CVTPD2PS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=920),
[CVTPS2PD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=930).

The scalar VCVTSS2SD/VCVTSD2SS pair follows Intel SDM rev. 090 Vol. 2A:
`F3 0F.WIG 5A` and `F2 0F.WIG 5A` are VEX.NDS forms with LIG. ModRM.reg is the
destination, VEX.vvvv is the merge source, and ModRM.r/m is XMM or exactly m32
(SS→SD) / m64 (SD→SS). L=0 is the required software encoding convention; the
SDM says L=1 can be unpredictable across processor generations, so the local
decoder leaves it Unsupported. VCVTSS2SD writes the converted binary64 low
qword; VCVTSD2SS writes the converted binary32 low dword. Both copy all
remaining bits through XMM from VEX.vvvv and zero YMM[255:128]. W=0/1 is
accepted as WIG. Tests cover ties under all MXCSR rounding modes, signed zero,
QNaN/SNaN, subnormals/DAZ/DE, masked exceptions and unmasked IE/DE/OE/UE/PE,
plus exact unaligned m32/m64 access and #PF without destination or MXCSR
commit. Sources: [Intel SDM rev. 090 Vol. 2A, CVTSS2SD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=940),
[CVTSD2SS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=935).

The VROUNDPS/PD/SS/SD slice implements `VEX.66.0F3A.WIG` opcodes 08–0B.
Packed forms use L=0/1 and reserved vvvv; scalar forms are LIG, use vvvv as
the merge source, and zero YMM upper state. Every imm8 value is executed for
all four MXCSR.RC modes across all four forms. Intel defines imm8[1:0] as
explicit RC, imm8[2] as Round Select (1 uses MXCSR.RC), imm8[3] as PE
suppression, and imm8[7:4] as ignored. Suppression never removes IE from an
sNaN; qNaN and signed zero are preserved. Public tests cover unmasked/masked
PE and IE, W=0/1, both scalar L encodings, packed L widths, exact m32/m64/m128/
m256 source spans, #PF with no destination/MXCSR/RIP commit, and OSXSAVE/XCR0
#UD before memory access. The immediate fields are pinned to Intel's official
[Architecture Instruction Set Extensions Programming Reference, 319433-024,
pp. 1034–1036](https://www.intel.com/content/dam/develop/external/us/en/documents/319433-024-697869.pdf#page=1034)
and cross-checked against [SDM combined revision 090, ROUNDPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1871)
and the ROUNDSD entry. CPUID bits remain unchanged; this is interpreter
correctness coverage, not a performance claim or AVX-base certification.

### Exact-form worksheet: Table 14-3 moves, logic and blends

| Exact VEX forms | Map/opcode/pp/W/L | ModRM and vvvv contract | Local route / validation |
| --- | --- | --- | --- |
| `VMOVMSKPS r32, xmm/ymm`; `VMOVMSKPD r32, xmm/ymm` | `0F.WIG 50` (PS), `66.0F.WIG 50` (PD); L=0/1; AVX owns both widths | ModRM.reg is the 32-bit GPR destination; r/m is a vector register only; VEX.vvvv reserved=1111b. Each element sign bit becomes the corresponding low mask bit; upper GPR bits are zeroed. | `VexCrossKind::Movmskps/Movmskpd`, `step_vex_cross`; `a7_2c_vmovmskps_pd_extract_lane_signs_for_both_widths_and_wig_values` covers PS/PD × L0/L1 × W0/1, all lane signs, extended GPR/vector registers, GPR zero-extension, and unchanged flags/MXCSR/vector state. `a7_2c_vmovmsk_invalid_fields_and_missing_xcr0_fault_before_commit` covers bad vvvv/pp, memory ModRM #UD before data access, and missing XCR0. Shared public OSXSAVE/CR4 precedence is covered by `a7_2b_public_cpuid_cr4_contract_enables_vex_fault_priority`. |
| <a id="b14-3-llddqu"></a>`VLDDQU xmm, m128`; `VLDDQU ymm, m256` | `F2.0F.WIG F0 /r`; L=0/1 | Memory source only; ModRM.mod=3 invalid; VEX.vvvv reserved; unaligned load. VEX.128 zeroes upper YMM. | `VexMove128` unaligned load route; exact architectural data width/result, aligned and unaligned CPL0, WIG, register/bad-vvvv/pp #UD, page fault atomicity, OSXSAVE/XCR0 tests. Does not claim physical bus accesses are limited to operand width. |
| `VMOVNTPS m128/m256, xmm/ymm`; `VMOVNTPD` | `0F.WIG 2B` (PS), `66.0F.WIG 2B` (PD); L=0/1, AVX | Memory destination only; ModRM.reg is vector source, vvvv reserved, ModRM.mod must not be 3. Alignment is 16/32 bytes by width. | `VexMove128`; `vex_movntps_pd_store_width_alignment_fault_and_admission_contract` covers both pp forms, L0/L1, W0/1, exact 16/32-byte write with no read, alignment #GP, write #PF/no retirement, invalid pp/vvvv/register form, XCR0.YMM gate, and extended YMM9 source. |
| <a id="b14-3-vmovntdqa"></a>`VMOVNTDQA xmm, m128`; `VMOVNTDQA ymm, m256` | `VEX.128/256.66.0F38.WIG 2A /r`; L=0 AVX, L=1 AVX2 | ModRM.reg=destination, r/m memory-only, vvvv reserved=1111b; aligned 16/32-byte read. | `VexMove128` aligned-load route; `vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit` covers L0/L1, W0/1, exact 16/32-byte lane reads, YMM9 destination, misalignment #GP before read, second-lane #PF with no destination/RIP commit, malformed pp/vvvv/register r/m no-read, and XCR0.YMM no-read. |
| <a id="b14-3-movntdq"></a>`VMOVNTDQ m128, xmm`; `VMOVNTDQ m256, ymm` | `66.0F.WIG E7 /r`; L=0/1 AVX | Memory destination only; ModRM.reg is vector source, vvvv reserved, ModRM.mod must not be 3; alignment is 16/32 bytes by width. The rev.090 entry contains a conflicting sentence saying L must be 0, but its encoding table and VEX.256 instruction definition permit L=1. | `VexMove128`; `vex_movntdq_stores_aligned_128_and_256_bit_operands` covers L0/L1 success, alignment/fault/gate behavior. `vex_movntps_pd_store_width_alignment_fault_and_admission_contract` exercises E7 W=1 and invalid E7 pp/vvvv/register forms, alongside PS/PD exact write tracing and shared store admission guards. |
| <a id="b14-3-movdqa"></a>`VMOVDQA xmm/ymm, xmm/ymm/m128/m256`; `VMOVDQA m128/m256, xmm/ymm` | `66.0F 6F` load, `66.0F 7F` store; WIG; L=0/1 | VEX.vvvv reserved; aligned register/memory move. | `VexMove128/Reg`; all lengths/alignment-fault forms not fully tested. |
| <a id="b14-3-movdqu"></a>`VMOVDQU xmm/ymm, xmm/ymm/m128/m256`; `VMOVDQU m128/m256, xmm/ymm` | `F3.0F 6F` load, `F3.0F 7F` store; WIG; L=0/1 | VEX.vvvv reserved; unaligned register/memory move. | `VexMove128/Reg`; representative unaligned move tests, not all widths/fault forms. |
| `VBLENDPS xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8`; `VBLENDPD` | `66.0F3A 0C` (PS), `0D` (PD); WIG; L=0/1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; imm8 bit 0 selects lane 0 and set bits choose src2; only the vector's lane bits matter. | `VexCross`; all 256 immediates, L/W values, aliases, unaligned m128/m256, page-fault atomicity and XCR0/invalid-pp no-touch tests now cover both forms. |
| `VSHUFPS xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8`; `VSHUFPD` | `0F C6` (PS), `66.0F C6` (PD); WIG; L=0/1 | NDS: ModRM.reg=dst, vvvv=src1 (live), r/m=src2; imm8 controls lane selection. Register and memory r/m forms are both legal. | `VexLogicPermute`; `a7_2c_vshufps_vshufpd_exhaust_immediates_and_memory_contract` covers all 256 immediates × PS/PD × L0/L1 × W0/1, aliases, high registers, exact unaligned m128/m256 reads, page-fault no-commit, invalid pp/map0 no-read, and XCR0-before-read. |
| `VBLENDVPS xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, xmm/ymm` | `66.0F3A.W0 4A /r /is4`; L=0/1 | ModRM.reg=dst, vvvv=src1, r/m=src2, immediate[7:4]=mask register; immediate[3:0] ignored. Each dword's mask sign bit chooses src2 when set. | `VexCross`; all 16 mask registers × 16 ignored low-nibble values, widths, aliases, unaligned memory/#PF and XCR0/invalid-encoding tests cover both forms. |
| `VBLENDVPD xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, xmm/ymm` | `66.0F3A.W0 4B /r /is4`; L=0/1 | Same four-operand form; each qword's mask sign bit chooses src2 when set. | `VexCross`; direct selector, lane-sign, width, alias, memory/fault and gate tests. |
| <a id="b14-3-test-move"></a>`VPTEST xmm/ymm, xmm/ymm/m128/m256` | `66.0F38.WIG 17 /r`; L=0/1 | ModRM.reg=src1, r/m=src2; VEX.vvvv reserved as 1111b. `ZF=(src1 & src2)==0`; `CF=(src2 & ~src1)==0`; OF/SF/AF/PF clear; other flags preserved. | `VexCross`; all CF/ZF combinations, W/L, ModRM.r/m alias, memory widths/#PF, invalid-vvvv and OSXSAVE/XCR0 gate cases tested. |
| `VTESTPS xmm/ymm, xmm/ymm/m128/m256`; `VTESTPD` | `66.0F38.W0 0E` (PS), `0F` (PD); L=0/1 | ModRM.reg=A, r/m=B; VEX.vvvv reserved as 1111b. Tests only each dword/qword sign bit: `ZF=all(A.sign & B.sign)==0`; `CF=all(B.sign & !A.sign)==0`; OF/SF/AF/PF clear; other flags preserved. | `VexCross`; all four CF/ZF combinations with low bits varied, PS/PD × 128/256, aliases, unaligned m128/m256, #PF no-commit, bad-vvvv/W #UD and OSXSAVE/XCR0-before-memory tested. |
| `VANDPS/PD`, `VANDNPS/PD`, `VORPS/PD`, `VXORPS/PD` (xmm/ymm) | `0F 54/55/56/57`; NP for PS, `66` for PD; WIG; L=0/1; F2/F3 pp invalid | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; ANDN computes `~src1 & src2`. | `VexLogicPermute`; all PS/PD × opcode × W/L register forms, aliasing, exact unaligned m128/m256 reads, both-width #PF no-commit, upper-zero, unchanged MXCSR/RFLAGS and invalid-pp #UD before memory access tested. |

### Exact-form worksheet: Table 14-4/14-6 new AVX forms

| Exact VEX forms | Map/opcode/pp/W/L | ModRM and vvvv contract | Local route / validation |
| --- | --- | --- | --- |
| `VBROADCASTSS xmm/ymm, m32`; `VBROADCASTSD ymm, m64`; `VBROADCASTF128 ymm, m128` | `66.0F38.W0 18` (SS), `19` (SD), `1A` (F128); SS L=0/1; SD/F128 L=1 | Memory source only in AVX forms; destination is ModRM.reg; vvvv reserved. XMM-register-source broadcast encodings have AVX2 ownership and are excluded here. | `VexCross`; selected broadcasts tested, not full source/width restrictions. |
| `VMASKMOVPS xmm/ymm, xmm/ymm, m128/m256`; `VMASKMOVPD xmm/ymm, xmm/ymm, m128/m256` (load) | `66.0F38.W0 2C` (PS), `2D` (PD); L=0/1 | ModRM.reg=dst, vvvv=vector mask, r/m=memory; masked-off elements suppress accesses. | `VexCross`; `a7_2c_vmaskmov_ps_pd_load_store_matrix_is_sparse_and_lane_exact`, `a7_2c_vmaskmov_zero_and_inactive_page_lanes_do_not_access_memory`, `a7_2c_vmaskmov_active_faults_preserve_load_destination_and_store_offlanes`, and `a7_2c_vmaskmov_load_aliases_mask_and_uses_extended_registers` cover PS/PD × load/store × widths, active/inactive fault cases and gates. Interpreter contract is directly tested; this does not advertise an AVX bit. |
| `VMASKMOVPS m128/m256, xmm/ymm, xmm/ymm`; `VMASKMOVPD m128/m256, xmm/ymm, xmm/ymm` (store) | `66.0F38.W0 2E` (PS), `2F` (PD); L=0/1 | ModRM.r/m=memory destination, ModRM.reg=vector data, vvvv=vector mask; masked-off elements remain untouched. | Same `VexCross` slice and active/inactive-page/fault tests as load. Active-store partial completion is not asserted beyond tested interpreter policy. |
| `VTESTPS xmm/ymm, xmm/ymm/m128/m256`; `VTESTPD` | `66.0F38.W0 0E` (PS), `0F` (PD); L=0/1 | ModRM.reg is first vector source, r/m is second; VEX.vvvv reserved. Writes CF/ZF and clears OF/SF/AF/PF. | No route/test confirmed; flags behavior is a required AVX contract. |
| `VPERMILPS xmm/ymm, xmm/ymm, xmm/ymm/m128/m256`; `VPERMILPD` | `66.0F38.W0 0C` (PS), `0D` (PD); L=0/1 | NDS: ModRM.reg=dst, vvvv=source data, r/m=per-lane control. | `VexCross` `PermilpsReg/PermilpdReg`; selected route/tests, full memory and control cases remain open. |
| `VPERMILPS xmm/ymm, xmm/ymm/m128/m256, imm8`; `VPERMILPD` | `66.0F3A.W0 04` (PS), `05` (PD); L=0/1 | Unary source in r/m; vvvv reserved; immediate selects per-lane permutations. | `VexCross` immediate kinds; exact W/imm and memory coverage incomplete. |
| `VPERM2F128 ymm, ymm, ymm/m256, imm8` | `66.0F3A.W0 06`; L=1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; imm8 selects/zeros 128-bit lanes. | `VexCross::Perm2f128`; targeted tests exist, full control and fault coverage incomplete. |
| `VINSERTF128 ymm, ymm, xmm/m128, imm8`; `VEXTRACTF128 xmm/m128, ymm, imm8` | `66.0F3A.W0 18` insert, `19` extract; L=1 | Insert: ModRM.reg=dst, vvvv=merge src1, r/m=128-bit src2. Extract reverses destination/source direction and reserves vvvv. imm8[0] selects lane. | `VexCross` insert/extract forms; route exists but direction, reserved fields and memory faults need full cases. |
| `VZEROUPPER`; `VZEROALL` | `0F 77`, no ModRM; WIG; L=0 for upper, L=1 for all | VEX.vvvv reserved; `VZEROUPPER` preserves low XMM halves and clears YMM[255:128], `VZEROALL` clears all YMM state. | `VexZeroUpper`; directed test coverage exists, but all encoding-invalid cases remain to check. |

The Table 14-3/14-4/14-6 rows above are explicitly incomplete where a local
route is absent or only representative tests exist. Memory-masked operations
cannot be certified from an ordinary read/write helper because mask-controlled
fault suppression is part of their architectural behavior.
Encoding authority: Intel SDM rev. 090 Vol. 2 entries `MOVDQA/MOVDQU`,
`MOVMSKPS/PD`, `LDDQU`, `MOVNTPS/PD/DQ`, `BLENDPS/PD`, `BLENDVPS/PD`,
`SHUFPS/PD`, `PTEST`, and `AND/ANDN/OR/XORPS/PD`; plus `BROADCASTSS/SD/F128`,
`MASKMOVPS/PD`, `VTESTPS/PD`, `PERMILPS/PD`, `PERM2F128`, and
`INSERTF128/EXTRACTF128`. Use the pinned combined Vol. 2 source above for the
per-form opcode/operand tables.

### Exact-form worksheet: Table 14-5 promoted VEX.128 integer forms

These are 128-bit VEX forms only. Unless a row says otherwise, `L=0`, WIG,
ModRM.reg is destination, VEX.vvvv is src1 and ModRM.r/m is src2. Memory is
allowed only in the r/m source position and has the instruction's 128-bit or
narrower source width. This table records the encoding families and exact
opcode bytes; each individual mnemonic remains subject to its own reserved
fields, memory width, exception and CPUID checks.

| Exact forms / opcode set | VEX encoding contract | Current route / tests |
| --- | --- | --- |
| <a id="b14-5-logical"></a>`VPAND`, `VPANDN`, `VPOR`, `VPXOR` | `66.0F.WIG DB`, `DF`, `EB`, `EF /r`; L=0; NDS binary | `a7_2e_vex256_integer_logicals_cover_order_aliases_and_exact_memory` and the [logical checks](#promoted-integer-forms) cover all four operations including VPOR. |
| <a id="b14-5-compare"></a>`VPCMPEQB/W/D`, `VPCMPGTB/W/D` | `66.0F.WIG 74/75/76` (equal B/W/D), `64/65/66` (signed greater-than B/W/D); L=0 AVX and valid L=1 AVX2; NDS binary, ModRM.reg=dst, vvvv=src1, r/m=src2 | `a7_2d_vex_sse2_integer_compares_decode_execute_and_fault_atomically` exercises all six opcodes, both L and W values, signed boundaries, aliases, flags, MXCSR and m128/m256 faults. [Wrong pp raises #UD](#promoted-integer-prefixes). |
| <a id="b14-5-arithmetic-shuffle"></a>`VPMADDWD`, `VPMULUDQ`, `VPMULLW`, `VPMULHUW`, `VPMULHW`, `VPSADBW` | `66.0F.WIG F5`, `F4`, `D5`, `E4`, `E5`, `F6 /r`; L=0; NDS binary | The [lane tests](#promoted-integer-forms) compute results independently at both lengths. They cover PMADDWD wrap, all immediate shuffle controls, m128/m256 sources and a second-half page fault. |
| <a id="b14-5-average"></a>`VPAVGB/W` | `66.0F.WIG E0/E3 /r`; L=0 AVX, valid L=1 AVX2; NDS binary | `a7_2d_vex_unsigned_averages_decode_execute_and_fault_atomically` covers both exact opcodes, widths, WIG, rounded-up edge values, aliases, unaligned m128/m256 and #PF no-commit. |
| <a id="b14-5-minmax-multiply"></a>`VPMINUB/SW`, `VPMAXUB/SW` | `66.0F.WIG DA/EA`, `DE/EE /r`; L=0; NDS binary | The [lane tests](#promoted-integer-forms) check signed word and unsigned byte comparisons at both lengths, including register aliases, memory and faults. |
| <a id="b14-5-saturating"></a>`VPADDSB/W`, `VPADDUSB/USW`, `VPSUBSB/W`, `VPSUBUSB/USW` | `66.0F.WIG EC/ED`, `DC/DD`, `E8/E9`, `D8/D9 /r`; L=0 AVX, valid L=1 AVX2; NDS binary, ModRM.reg=dst, vvvv=src1, r/m=src2 | `a7_2d_vex_sse2_saturating_add_sub_forms_decode_execute_and_fault_atomically` exercises all eight forms at L=0/1 and W=0/1 with signed/unsigned clamp edges, aliases, exact m128/m256 reads and #PF no-commit. |
| <a id="b14-5-wrapping"></a>`VPADDB/W/D`, `VPSUBB/W/D` | `66.0F.WIG FC/FD/FE` for add B/W/D; `F8/F9/FA` for sub B/W/D; L=0 AVX, valid L=1 AVX2; NDS binary | Covered by `a7_2d_vex_sse2_wrapping_add_sub_forms_decode_execute_and_fault_atomically`; Q forms have their own row. |
| <a id="b14-5-wrapping-q"></a>`VPADDQ`, `VPSUBQ` | `66.0F.WIG D4/FB /r`; L=0 AVX, valid L=1 AVX2; NDS binary | Dedicated qword cases in `a7_2d_vex_sse2_wrapping_add_sub_forms_decode_execute_and_fault_atomically`. |
| <a id="b14-5-shifts"></a>`VPSLLW/D/Q`, `VPSRLW/D/Q`, `VPSRAW/D` immediate forms | `66.0F.WIG 71 /6,/2`, `72 /6,/2`, `73 /6,/2`, `71 /4`, `72 /4` plus imm8; L=0; destination in VEX.vvvv, ModRM.reg is opcode extension, r/m is register source | The [immediate-shift matrix](#immediate-shifts-and-narrow-widening) checks all eight element shifts with each imm8, W value and length. The memory forms are invalid. |
| `VPSLLDQ`, `VPSRLDQ` immediate forms | `66.0F.WIG 73 /7` (left), `/3` (right) + imm8; L=0; destination in VEX.vvvv, ModRM.reg is extension, r/m is register source | The [same tests](#immediate-shifts-and-narrow-widening) check both byte shifts within each 128-bit lane. |
| <a id="b14-5-variable-shifts"></a>`VPSRLW/D/Q`, `VPSRAW/D`, `VPSLLW/D/Q` variable-count forms | `66.0F.WIG D1/D2/D3` (PSRL), `E1/E2` (PSRA), `F1/F2/F3` (PSLL) `/r`; L=0; NDS; ModRM.r/m is XMM or m128 count vector. | All eight [scalar-count shifts](#promoted-integer-forms) have XMM and YMM tests. Each uses the low 64 bits of XMM or m128. The tests cover count boundaries, high bits, aliases and faults. |
| <a id="b14-5-ssse3"></a>SSSE3 `VPSHUFB`; `VPHADDW/D/SW`; `VPMADDUBSW`; `VPHSUBW/D/SW`; `VPSIGNB/W/D`; `VPMULHRSW`; `VPABSB/W/D` | `66.0F38.WIG 00` (PSHUFB); `01/02/03` (PHADDW/D/SW); `04` (PMADDUBSW); `05/06/07` (PHSUBW/D/SW); `08/09/0A` (PSIGNB/W/D); `0B` (PMULHRSW); `1C/1D/1E` (PABSB/W/D) `/r`; VPHADD, VPSHUFB, VPMADDUBSW, PSIGNB/W/D and PABSB/W/D have valid L=0/1. Binary operations use NDS, unary PABS reserves vvvv. | VEX.128 direct tests cover VPSHUFB (`a7_2d_vpshufb_*`), VPHADD/VPHSUB, VPMADDUBSW, VPSIGN and VPMULHRSW (`a7_2d_vphadd_vphsub_*`, `a7_2d_vpmaddubsw_*`, `a7_2d_vpsign_*`, `a7_2d_vpmulhrsw_*`). L1 direct coverage is in the named per-form `a7_2e_*` tests, including `a7_2e_vpabs_byte_word_dword_widths_memory_and_gates`. That PABS test covers B/W/D at both widths, including L0 VPABSW, exact m128/m256 reads, alias/high-register, XCR0 and #PF no-commit cases. Other SSSE3 rows remain independently partial or unverified. |
| SSSE3 `VPALIGNR xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8` | `66.0F3A.WIG 0F /r ib`; L=0 AVX, valid L=1 AVX2; NDS binary + imm8, 128-bit lane-local concatenation | `VexSsse3Int`; L0 `a7_2d_vpalignr_vex128_exhausts_imm8_and_source_order` plus separate alias/fault/invalid test; L1 `a7_2e_vpalignr_vex256_exhausts_imm8_and_memory_contract` exhausts imm8×W and covers aliases, high registers with both inputs consumed, exact unaligned m256, second-chunk #PF atomicity, wrong-pp and XCR0 gates. |
| <a id="b14-5-widening"></a>SSE4.1 `VPMOVSXBW/BD/BQ/WD/WQ/DQ` and `VPMOVZXBW/BD/BQ/WD/WQ/DQ` | `66.0F38.WIG 20–25 /r` (sign extend), `30–35 /r` (zero extend); L=0; unary, vvvv reserved; source is narrower than XMM destination | The VEX.128 tests include the sign and zero extension pairs for BW, WD, WQ and BQ. SXBD, ZXBD, SXDQ and ZXDQ have separate checks. [SXDQ uses m64 for XMM](#immediate-shifts-and-narrow-widening). [All twelve YMM operations](#a72e-20261226) have routes. The source width depends on both element sizes and L. |
| <a id="b14-5-minmax-multiply-detail"></a>SSE4.1 `VPMULDQ`, `VPMULLD`; `VPMAXSB/SD/UW/UD`, `VPMINSB/SD/UW/UD` | `66.0F38.WIG 28`, `40`, `3C/3D/3E/3F` (max SB/SD/UW/UD), `38/39/3A/3B` (min SB/SD/UW/UD) `/r`; L=0/1 for min/max and multiply; binary NDS | `VPMULDQ/LLD` have direct L0 AVX and L1 AVX2 register/memory tests (`a7_2e_vpmulld_pmuldq_cover_l1_memory_faults_aliases_and_fields`). All eight VEX.128 min/max forms are directly tested by `a7_2d_vex128_sse41_minmax_covers_all_signed_and_unsigned_forms`; all eight VEX.256 AVX2 forms are directly tested by `a7_2e_vex256_sse41_minmax_covers_l1_forms_memory_aliases_and_gates`, including both W values, lane-distinct results, aliases/high registers, exact m256 reads, second-chunk #PF no-commit, wrong-pp no-read and missing-XCR0 no-read. |
| <a id="b14-5-reduction"></a>SSE4.1 `VPHMINPOSUW`; `VMPSADBW`; `VDPPD` | `66.0F38.WIG 41 /r` (PHMINPOS, unary reserved vvvv); `66.0F3A.WIG 42 /r ib` (MPSADBW, NDS); `66.0F3A.WIG 41 /r ib` (DPPD, NDS) | All three have narrow VEX.128 routes and directed tests. MPSADBW L=1 is its valid AVX2 sibling; VPHMINPOSUW and VDPPD explicitly #UD at L=1. |
| <a id="b14-5-string-qword"></a>SSE4.2 `VPCMPGTQ`; `VPCMPESTRM/I`; `VPCMPISTRM/I` | `66.0F38.WIG 37 /r` (PCMPGTQ; L=0 AVX and L=1 AVX2); `66.0F3A.WIG 60/61 /r ib` (explicit string compare mask/index), `62/63 /r ib` (implicit string compare mask/index; strings L=0 only). String VEX.vvvv is reserved `1111`; ModRM.reg/rm are the string sources. Explicit W=0 uses signed EAX/EDX; W=1 uses signed RAX/RDX. | Qword compare tests `a7_2d_vex128_qword_compare_forms_are_binary_signed_and_transactional` and `a7_2e_vex256_qword_compares_cover_signed_lanes_memory_aliases_and_gates` cover both widths, including the AVX2 signed-lane and m256 fault/gate cases. All four string forms use `VexSse42String` and the existing string core after OSXSAVE/XCR0 gates. Tests exhaust all imm8 values for both explicit and implicit opcodes, W0/W1, length sign/saturation, flags/output, aliases, unaligned exact m128, #PF and invalid-field no-access. Bit 7 has no defined control meaning and is ignored. |

Table 14-5's integer rows are owned by the AVX feature for their VEX.128
encoding, despite the legacy SSE family name. AES-NI and PCLMUL forms remain
separate feature owners and are inventoried in the earlier family row. Local
implementation is partial: recognizing a legacy operation or a shared
`Sse2IntKind` is not evidence that all promoted VEX encodings, source widths,
reserved fields and memory exceptions are implemented.
Encoding authority: Intel SDM rev. 090 Vol. 1 Table 14-5 for the promoted
surface and Vol. 2 entries for each mnemonic family in the worksheet. The
opcode strings above are form summaries; each exact Op/En entry remains the
authority for reserved bits, memory source size and exception conditions.

### Exact-form worksheet: Table 14-7 non-arithmetic forms

| Exact form(s) | Map/opcode/pp/W/L | ModRM/vvvv and immediate/memory contract | Current route / validation |
| --- | --- | --- | --- |
| <a id="b14-7-mxcsr"></a>`VLDMXCSR m32`; `VSTMXCSR m32` | `0F AE /2` load, `/3` store; NP; WIG; L=0 | Memory-only; vvvv reserved. | VEX MXCSR path maps to existing MXCSR operations; machine-state tests cover some behavior. |
| <a id="b14-7-pack"></a>`VPACKSSWB`; `VPACKSSDW`; `VPACKUSWB` | `66.0F.WIG 63`, `6B`, `67 /r`; L=0 | NDS, ModRM.reg=dst, vvvv=src1, r/m=src2. | `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically` checks both lengths and W values, aliases, saturation, operand order, unaligned reads and a page fault before commit. [Wrong pp raises #UD](#promoted-integer-prefixes). |
| <a id="b14-7-unpack"></a>`VPUNPCKLBW/LWD/LDQ/LQDQ`; `VPUNPCKHBW/HWD/HDQ/HQDQ` | `66.0F.WIG 60` (LBW), `61` (LWD), `62` (LDQ), `6C` (LQDQ); `68` (HBW), `69` (HWD), `6A` (HDQ), `6D` (HQDQ) `/r`; L=0 | NDS binary, lane-local interleave. | `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically` checks both lengths and W values, aliases, high registers, source and lane order, unaligned reads and a page fault before commit. [Wrong pp raises #UD](#promoted-integer-prefixes). |
| <a id="b14-7-shuffle"></a>`VPSHUFD`, `VPSHUFHW`, `VPSHUFLW` | `66.0F 70` (D), `F3.0F 70` (HW), `F2.0F 70` (LW); WIG; L=0; `ib` | Unary r/m source, vvvv reserved; imm8 selects elements. | `Sse2IntKind` VEX route recognizes these prefix forms; immediate and lane behavior tests are partial. |
| <a id="b14-7-movmskb"></a>`VPMOVMSKB r32, xmm` | `66.0F.WIG D7 /r`; L=0 | ModRM.reg=GPR destination, r/m=XMM register source; vvvv reserved. | The [byte-mask test](#promoted-integer-prefixes) checks XMM9 and YMM9, both W values, the zero-extended GPR result, the reserved source field and rejection of memory operands. |
| `VMASKMOVDQU xmm, xmm` | `66.0F.WIG F7 /r`; L=0 | Two XMM register operands only; VEX.vvvv reserved. Masked byte stores use implicit DS:(E/R)DI destination. | `VexSse2Int`; `a7_2c_vmaskmovdqu_wig_store_mask_and_unaligned_contract`, `a7_2c_vmaskmovdqu_uses_edi_and_extended_registers`, `a7_2c_vmaskmovdqu_gates_and_invalid_encodings_precede_memory`, and `a7_2c_vmaskmovdqu_zero_mask_writes_nothing_but_keeps_range_fault_model` directly test VEX gates, address-size, mask/store and invalid forms. The model retains its documented full-range fault behavior; hardware masked-off fault suppression is implementation-dependent. |
| <a id="b14-7-scalar-transfers"></a>`VPINSRW xmm1, xmm2, r32/m16, imm8` | `66.0F.WIG C4 /r ib`; L=0 | NDS: ModRM.reg=dst, vvvv=merge src1, r/m=GPR or m16 source; imm8 selects word lane. In 64-bit mode W=1 is ignored by the SDM note. | No route confirmed for VPINSRW; separate VPINSRD path does not imply VPINSRW. |
| <a id="b14-7-extractw-register"></a>`VPEXTRW r32, xmm, imm8` | `66.0F.WIG C5 /r ib`; L=0 | ModRM.reg=GPR destination, r/m=XMM register source; vvvv reserved; imm8 selects word. In 64-bit mode W=1 is ignored by the SDM note. | No VEX decoder route confirmed. |
| <a id="b14-7-extractw-scalar"></a>`VPEXTRW r32/m16, xmm, imm8` | `66.0F3A.W0 15 /r ib`; L=0 | ModRM.reg=XMM source, r/m=GPR/m16 destination; vvvv reserved; imm8 selects word; GPR result is zero-extended while memory form writes 16 bits. | No VEX decoder route confirmed. |
| <a id="b14-7-extract"></a>`VEXTRACTPS r32/m32, xmm, imm8` | `66.0F3A.WIG 17 /r ib`; L=0 | ModRM.reg=XMM source, r/m=GPR/m32 destination; vvvv reserved; imm8 selects dword. | No VEX decoder route confirmed. |
| <a id="b14-7-insertps"></a>`VINSERTPS xmm, xmm, xmm/m32, imm8` | `66.0F3A.WIG 21 /r ib`; L=0 | NDS: ModRM.reg=dst, vvvv=src1, r/m=register or m32 source; imm8 controls insertion and zeroing. | No VEX decoder route confirmed. |
| <a id="b14-7-qword-pack"></a>`VPACKUSDW`; `VPCMPEQQ` | `66.0F38.WIG 2B` (pack), `29` (compare); L=0 AVX and L=1 AVX2 for both | NDS binary; vvvv=src1 and r/m=src2. Each 128-bit lane packs four SRC1 dwords to its low four words and four SRC2 dwords to its high four words. | `VPACKUSDW` has L0/L1 saturation/order, WIG, alias/high R/B, unaligned exact m128/m256, second-chunk #PF no-commit, wrong-pp/map and XCR0 no-read evidence in `a7_2d_vpackusdw_saturates_and_packs_src1_low_src2_high` and `a7_2e_vpackusdw_vex256_packs_each_lane_with_memory_aliases_and_gates`. `VPCMPEQQ` has binary lane, alias, memory-fault and invalid-encoding evidence in `a7_2d_vex128_qword_compare_forms_are_binary_signed_and_transactional` and `a7_2e_vex256_qword_compares_cover_signed_lanes_memory_aliases_and_gates`. |
| <a id="b14-7-blends"></a>`VPBLENDVB xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, xmm/ymm`; `VPBLENDW xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8` | `66.0F3A.W0 4C /r /is4`; `66.0F3A.WIG 0E /r ib`; L=0 AVX, L=1 AVX2 | Both are NDS. VPBLENDVB uses imm8[7:4] to select a mask XMM/YMM (low nibble ignored); each mask byte's sign bit selects SRC2 and the two YMM halves use distinct mask halves. VPBLENDW uses imm8 bit i for word i, repeated independently in each 128-bit lane. | `VexSse41Binary`/`step_vex_sse41_binary`; VPBLENDVB has exhaustive selector/ignored-nibble L0/L1, distinct masks per YMM half, aliases, high registers, exact m128/m256, second-chunk #PF, malformed pp/W and XCR0 no-read evidence in `a7_2d_vpblendvb_exhausts_mask_selector_and_ignored_nibble`, `a7_2d_vpblendvb_alias_extended_memory_fault_and_invalid_forms`, and `a7_2e_vpblendvb_vex256_uses_selected_ymm_mask_with_memory_and_gates`. VPBLENDW has all L0/L1 immediate values, aliases, high registers, exact memory, fault and gate evidence in its named `a7_2d_*`/`a7_2e_*` tests. |
| <a id="b14-7-pinsr-scalar"></a>`VPINSRB xmm, xmm, r32/m8, imm8`; `VPINSRD xmm, xmm, r32/m32, imm8`; `VPINSRQ xmm, xmm, r64/m64, imm8` | `66.0F3A.WIG 20 /r ib` (RB); `.W0 22` (RD); `.W1 22` (RQ); L=0 | NDS destination/merge in ModRM.reg/vvvv; scalar source in r/m; imm8 selects lane. In 64-bit mode W=1 is ignored for RB. | VPINSRB/D/Q and the additional map 0F C4 VPINSRW route are covered in the [element tests](#avx-element-transfers). |
| <a id="b14-7-extr-scalar"></a>`VPEXTRB r32/m8, xmm, imm8`; `VPEXTRD r32/m32, xmm, imm8`; `VPEXTRQ r64/m64, xmm, imm8` | `66.0F3A.WIG 14 /r ib` (RB); `.W0 16` (RD); `.W1 16` (RQ); L=0 | Source XMM in ModRM.reg; scalar/GPR/memory destination in r/m; vvvv reserved; imm8 selects lane. In 64-bit mode W=1 is ignored for RB. | VPEXTRB/D/Q and both VPEXTRW encodings are covered in the [element tests](#avx-element-transfers). |
| <a id="b14-7-movd-gpr"></a>`VMOVD xmm, r32/m32`; `VMOVQ xmm, r64/m64` | `66.0F.W0 6E /r` (D), `66.0F.W1 6E /r` (Q); VEX.128 only, L=0 | ModRM.reg=XMM destination, r/m=GPR/memory source; vvvv reserved. Upper XMM/YMM bits zeroed according to form. | MovdLoad and MovqFromGeneral. See [VMOVD/Q tests](#avx-scalar-moves-between-xmm-gpr-and-memory) for register extension, upper bits and memory widths. |
| `VMOVD r/m32, xmm`; `VMOVQ r/m64, xmm` | `66.0F.W0 7E /r` (D), `66.0F.W1 7E /r` (Q); VEX.128 only, L=0 | ModRM.reg=XMM source, r/m=GPR/memory destination; vvvv reserved. | MovdStore and MovqToGeneral. See [VMOVD/Q tests](#avx-scalar-moves-between-xmm-gpr-and-memory) for store widths and GPR zero-extension. |
| <a id="b14-7-movq-vector"></a>`VMOVQ xmm, xmm/m64` | `F3.0F.WIG 7E /r`; VEX.128, L=0 | ModRM.reg=XMM destination, r/m=XMM/m64 source; vvvv reserved; upper destination bits zeroed. | MovqLoad. See [VMOVD/Q tests](#avx-scalar-moves-between-xmm-gpr-and-memory) for register and memory sources. |
| `VMOVQ xmm/m64, xmm` | `66.0F.WIG D6 /r`; VEX.128, L=0 | ModRM.reg=XMM source, r/m=XMM/m64 destination; vvvv reserved. | MovqStore is now admitted. See [VMOVD/Q tests](#avx-scalar-moves-between-xmm-gpr-and-memory) for XMM and m64 destinations and faults. |

This Table14-7 worksheet exposes remaining exact-form work rather than
implying support from legacy routes. VPEXTRD W0 now has direct decoder and
execution coverage; masked implicit-address stores, other scalar
insert/extract directions and GPR width/W combinations still need directed
coverage before AVX base can be certified.
Encoding authority: Intel SDM rev. 090 Vol. 1 Table 14-7 and Vol. 2 entries
`LDMXCSR/STMXCSR`, `PACKSSWB/PACKSSDW/PACKUSWB`, `PUNPCK*`, `SHUFPD/SHUFPS`,
`MOVMSKPS`, `MASKMOVDQU`, `PINSRW`, `PEXTRW`, `EXTRACTPS`, `INSERTPS`,
`PCMPEQQ`, `PACKUSDW`, `BLENDVB/BLENDW`, `PINSRB/RD/RQ`, and
`PEXTRB/RD/RQ`.

<a id="separate-aespclmul-vex-forms-not-owned-by-avx-base"></a>
### Separate AES/PCLMUL VEX forms (not owned by AVX base)

| Exact VEX forms | Map/opcode/pp/W/L | Operand/vvvv contract | CPUID owner and local status |
| --- | --- | --- | --- |
| `VAESENC/VAESENCLAST/VAESDEC/VAESDECLAST xmm/ymm, xmm/ymm, xmm/ymm/m128/m256` | `66.0F38.WIG DC/DD/DE/DF /r`; VEX.128 L=0; VEX.256 L=1 | NDS: ModRM.reg=dst, vvvv=src1 AES state, r/m=src2 round key; operates independently per 128-bit lane. | VEX.128 requires AES CPUID.01H:ECX[25] + AVX/XCR0; VEX.256 uses VAES CPUID.07H:0:ECX[9] + AVX/XCR0. `Operation::Aes` route exists; per-width feature gates and tests remain incomplete. |
| `VAESIMC xmm, xmm/m128` | `66.0F38.WIG DB /r`; VEX.128 L=0 | Unary; ModRM.reg=dst, r/m=source; VEX.vvvv reserved. | AES CPUID.01H:ECX[25] + AVX/XCR0; decoder has AES route, exact reserved-vvvv and fault tests required. |
| `VAESKEYGENASSIST xmm, xmm/m128, imm8` | `66.0F3A.WIG DF /r ib`; VEX.128 L=0 | Unary source in r/m, VEX.vvvv reserved; imm8 selects key-generation assist. | AES CPUID.01H:ECX[25] + AVX/XCR0; exact immediate/reserved fields need coverage. |
| `VPCLMULQDQ xmm/ymm, xmm/ymm, xmm/ymm/m128/m256, imm8` | `66.0F3A.WIG 44 /r ib`; VEX.128 L=0 and VEX.256 L=1 | NDS: ModRM.reg=dst, vvvv=src1, r/m=src2; imm8 selects 64-bit halves, operation is lane-local. | VEX.128: CPUID.01H:ECX[1] PCLMULQDQ + AVX/XCR0. VEX.256: CPUID.07H:0:ECX[10] VPCLMULQDQ + AVX/XCR0. Current decoder routes `Operation::Evex` with VEX metadata; VEX-specific gate and form tests remain open. |

These extension rows stay outside the AVX-base completeness gate. They still
need their own owner-bit and XCR0 checks, because AES/PCLMUL/VAES/VPCLMUL
declarations do not follow from CPUID.1 AVX alone.

## Per-form #UD, fault, and test gap ledger

The encoding worksheets identify what each instruction form must enforce. The
following ledger records the outstanding checks by exact-form group; “route”
means only a decode/execution path, not a completed architectural test.

| Forms in the worksheets | Outstanding #UD/encoding checks | Outstanding memory/fault/semantic tests |
| --- | --- | --- |
| Table 14-1 packed moves and unpacks | For each form, check reserved-vvvv only where the entry reserves it; verify source/merge vvvv for unpack and partial moves; opcode/pp and ModRM direction; L=0/1 legality; VEX R/B extension acceptance. Scalar forms are LIG (recommended L=0); partial moves remain L=0-only. | Unaligned vs aligned memory; #GP for aligned VMOVAPS/APD/DQA and non-temporal VMOVNTDQ misalignment; page-crossing load/store; upper YMM zero; scalar merge vs memory-load zeroing; VMOVNTDQ 128/256 alignment. |
| Table 14-2 packed/scalar arithmetic | Per-form pp/W/L and reserved-vvvv validation; scalar LIG encoding behavior; VCMP imm8 predicate bits and ignored upper bits; ROUND imm8 control and ignored fields; conversion direction/width | MXCSR rounding and exception flags/masks; NaN and signed-zero behavior for min/max; scalar upper-lane merge; source-width memory faults for widening/narrowing conversions; distinguish VCMP vector result/MXCSR behavior from COMI/UCOMI EFLAGS. |
| Table 14-3 logic, blends and moves | Per-form reserved vvvv and W0/WIG restrictions; `/is4` register selection and immediate low-nibble behavior; memory-only/non-memory ModRM checks | Alignment and #PF for VMOVNT stores; lane masks for VBLEND*/VSHUF*; flags for VPTEST; destination preservation on source fault; all 128/256 widths. |
| Table 14-4/14-6 broadcasts, permutes, masked moves and tests | Broadcast AVX-memory vs AVX2-register ownership; exact L/W and vvvv; VPERMIL/VPERM2/VINSERT/EXTRACT immediate and reserved fields; VTEST W0/flags | Masked load/store suppression per element and restart/fault behavior; memory-width and alignment; insert/extract direction and page faults; VTEST flags; upper zeroing. |
| Table 14-5 SSE2/SSSE3/SSE4 integer promotions | Exact L=0 and W policy, vvvv source vs reserved for unary/shift forms, ModRM extension digits, immediate lane selectors; no legacy-feature conjunct for AVX VEX promotions | Lane-local integer result checks for each form, source-width memory read faults, destination atomicity on read fault, GPR zero-extension/width for extract forms, all immediate values. |
| Table 14-5 scalar conversions and compares | GPR W width, scalar LIG, reserved vvvv for output-to-GPR and compare forms; pp/round/truncate opcode distinction | Signed/unsigned boundaries, invalid conversion flags/indefinite results, MXCSR rounding, COMI/UCOMI EFLAGS including NaNs, memory operand faults. |
| Table 14-7 MXCSR, pack/unpack, insert/extract, string and masked byte operations | Exact opcode forms, reserved vvvv, W handling/64-bit SDM notes, register-only vs memory forms, immediate selection; VEX string-comparison operands and result-index outputs | MXCSR state transfer; integer pack/unpack lane order; selected insert/extract lane results and GPR zero-extension; implicit-address VMASKMOVDQU masked-store behavior; string compare flags/index state; source and destination faults. |

No row in this ledger has full form-by-form directed coverage yet. In
particular, the accepted decoder subset has a smaller test surface than the
feature-owned AVX base. The CPUID.1 AVX/XSAVE/OSXSAVE exposure therefore stays
under audit, and no extension feature bit can be enabled from this matrix.

### Row-level reconciliation and remaining evidence

This checklist is the A7.1 handoff to implementation. “Covered” below means a
named VEX test exists for the listed behavior; it does not certify every
encoding or exception ordering for the family. Tests with legacy encodings are
not counted as VEX evidence. For every unresolved row, the exact Vol. 2 form
must first be recorded with map, mandatory prefix, W/L, ModRM/register-memory
restrictions, vvvv role, feature owner, and source operand width. Then the
listed edge tests are required before that form can count toward a CPUID bit.

| Exact worksheet family and current route | Existing direct test evidence (VEX-specific unless identified as prerequisite-only) | Row-level gaps to close before certification |
| --- | --- | --- |
| Table 14-1 move/unpack (`VexMove128` / `step_vex_move`; FP `VUNPCK*` maps to `VexLogicPermute`) | `vex256_moves_and_logic`, `vex_movdqu_unaligned_load_store`, `vex_movntdq_stores_aligned_128_and_256_bit_operands`, `vex_partial_moves_preserve_lanes_use_exact_width_and_zero_ymm_upper`, `vex_partial_move_fault_gate_and_invalid_forms_are_side_effect_free`, `vex_scalar_memory_moves_use_scalar_width_and_clear_upper_xmm_on_load`; FP unpack tests plus integer PUNPCK/PACK test `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically` | Remaining move gaps: alignment/misalignment #GP for aligned forms; complete R/B memory addressing matrix; all VEX move families outside this slice. Partial/scalar forms cover exact narrow widths, merge/load/store direction, upper-zero, aliases, L=1 #UD for partial forms, reserved-vvvv and fault behavior. FP and integer unpack rows are separate evidence. |
| Table 14-2 packed/scalar FP (`VexFpArith` / `VexFpMisc`; `step_vex_fp`) | `vex128_addps_decodes_and_zeroes_upper`, `vex256_addps_writes_both_lanes`; test names for selected conversions, rounds, and packed/scalar reciprocal below | See [A7.3 arithmetic](#basic-avx-arithmetic) for C4/C5, register and memory, SS/SD, PS/PD and exception checks. |
| Table 14-2 comparisons/conversions/rounding (`VexFpMisc`; `step_vex_fp`) | `vex256_cvtpd2ps_narrows_into_low`, `vex128_cvttpd2dq_truncates_and_zeroes_upper`, `vex128_cvtpd2dq_rounds_and_cvtdq2pd_widens`, `vex256_e6_conversions_match_the_legacy_kernels`, `vex_roundsd_uses_src1_for_merge_and_src2_for_rounding`, `vex_roundsd_memory_reads_unaligned_m64_and_merges_src1`, `vex_e6_conversions_memory_sources_read_the_exact_operand` | Add direct VCMP predicate/immediate cases (including ignored upper imm bits); all conversion directions, packed widths, signed boundaries, indefinite/exception results, MXCSR modes, NaN/EFLAGS for COMI/UCOMI; exact GPR width and reserved vvvv for scalar/GPR forms; memory source exact-width/page-fault cases. Current tests cover selected forms only. |
| Table 14-3 logical/move, `VBLEND*`, `VSHUF*`, `VPTEST` and `VTESTPS/PD` (`step_vex_sse2_int`, `step_vex_cross`, selected move route) | `vex256_moves_and_logic`, bitwise logic tests, immediate/variable blend test families, `vex_vptest_sets_only_cf_zf_for_all_results_and_widths`, `vex_vptest_memory_fault_gate_and_reserved_vvvv_preserve_state`, `vex_vtestps_pd_uses_only_sign_bits_for_cf_zf`, `vex_vtest_memory_fault_and_invalid_fields_are_side_effect_free`, and `vex_permute_oracle_cases` | Immediate VBLENDPS/PD cover all imm8 values and selectors; VBLENDVPS/PD cover all mask registers and ignored low nibbles, sign-bit selection, aliases, widths and faults. VPTEST and VTESTPS/PD have exact ZF/CF results, required flag clearing, unrelated-flag preservation, no vector/MXCSR writes, memory fault atomicity and #UD/gate evidence. Remaining `/is4` or memory admissibility outside these blend forms and other Table14-3 rows stay open. Bitwise AND/ANDN/OR/XOR PS/PD retain exact WIG/pp/L, result, alias, width, fault and state-preservation evidence. |
| Table 14-4/14-6 broadcasts/permutations/inserts/extracts, `VTEST*`, masked moves (`step_vex_cross`, `step_vex_avx2`) | `vex_cross_lane_forms`, `vex_permute_oracle_cases`, `vextractf128_store_needs_no_read`, `vex_broadcastss_unaligned_memory_executes`; `vex_pbroadcastq_register_and_memory_forms` is AVX2-specific evidence | Reconcile each AVX-owned memory broadcast against AVX2 register-source ownership; validate W/L/vvvv and immediate bit behavior, memory-only/register-only ModRM forms, inserted/extracted lane and upper state, VTEST flags. VMASKMOV byte/dword/qword families and their per-element fault suppression/restart are unimplemented or unverified; do not infer them from ordinary vector loads. |
| Table 14-5 integer promotions (`Sse2IntKind`, `VexShiftImmKind`, `VexCrossKind`, `VexAvx2Kind`; `step_vex_sse2_int` / `step_vex_shift_imm` / `step_vex_cross` / `step_vex_avx2`) | `vex256_paddq_and_pshufd`, `vex_shift_imm_forms`, `vex_shift_imm_saturation_and_invalid_digit`, `a7_2d_vex_sse2_wrapping_add_sub_forms_decode_execute_and_fault_atomically`, `a7_2d_vex_sse2_integer_compares_decode_execute_and_fault_atomically`, PUNPCK/PACK, SSSE3/SSE4.1 test families, and AVX2 widening/multiply tests | PUNPCK/PACK, integer compares and wrapping add/sub now have per-form L0/L1, WIG, result and memory-fault evidence. Saturating add/sub, averages, legacy SSE2 multiplies, SAD, most logical forms and variable shifts remain partial. `L=1` ownership must be read from Table14-18: accepted VEX.256 forms are AVX2; AVX-only forms remain fail-closed or #UD per exact row. |
| Table 14-5 insertion/extraction and scalar-to-GPR (`VPINSR*`, `VPEXTR*`, `VMOVD/Q`) | `vpinsrd_register_extends_registers_merges_vvvv_and_zeroes_upper`, `vpinsrd_memory_uses_r13_and_commits_only_after_read`, `vpinsrd_rejects_reserved_w_and_l_encodings`, `vpinsrd_checks_xcr0_before_memory_access_or_state_commit` | VPINSRD's existing slice is specific to its VEX.128 form. Enumerate other element widths and extraction forms separately; validate GPR 32/64-bit width, lane selector imm bits, reserved vvvv, no L=1 where absent, memory source exact-width faults and unchanged destination on fault. |
| Table 14-7 MXCSR, `VPACK/VPUNPCK`, insert/extract, string and byte-mask operations | `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically` covers the eight PUNPCK and three SSE2 PACK opcodes; `a7_2d_vpackusdw_*` covers VPACKUSDW; `a7_2d_vex128_qword_compare_forms_are_binary_signed_and_transactional` and companion qword tests cover VPCMPEQQ | PUNPCK/PACK result/order, exact m128/m256 reads, aliases/high registers, WIG and no-commit source faults are now directed. Alternate pp is refused without memory access but not yet classified as architectural #UD. Remaining Table14-7 gaps (MXCSR transfer, insert/extract, byte-mask forms) stay open. |
| Cross-cutting VEX state/invalid-encoding gates | VEX-specific: `vex_without_osxsave_is_ud`, `vex128_requires_xcr0_sse_when_modelled`, `vex256_requires_xcr0_yumm_when_modelled`, `vex_scalar_merge_xcr0_gate`, `vex_cross_invalid_encodings_refused`. Prerequisite state only (non-VEX instructions): `xsave_family_roundtrip_and_gates`, `xsetbv_writes_xcr0_under_gates` | Preserve checks that invalid VEX prefix/encoding is rejected before any memory or destination effects. Add a matrix for CR4.OSXSAVE, CPUID XSAVE/OSXSAVE/AVX, XCR0[1:2], CPL/CR0 prerequisites, and #UD priority against page/alignment faults for representative exact rows. Existing gate tests do not prove ordering for every operation family. |

Memory and restart tests must be form-specific: ordinary loads/stores should
show the architecturally defined operand width and no partial destination
commit on a source fault. Masked moves need their per-element suppression and
partial-fault contract. AVX2 gathers use distinct destination, read/write mask,
and read-only VSIB index operands; on a fault, completed elements may update
the destination and clear corresponding mask elements, while the index vector
is preserved. Verify the precise restart state against the exact SDM entry.
Do not apply the ordinary-load atomicity expectation to a gather or masked
operation without checking its instruction-specific exception model. For aligned vector
memory forms, test the documented alignment exception separately from #PF.

### Proposed A7.2 vertical slices

Feature flags stay unchanged through every slice. Each slice has to pass its
focused decode/execute tests and independent Sol review before starting the
next one; the final A7.3 gate remains blocked until the complete AVX-base
surface and existing CPUID.1 AVX/XSAVE/OSXSAVE/XCR0 contract are truthful.

1. **A7.2a — VEX admission and state ordering.** Turn the cross-cutting row
   above into table-driven real-byte cases for map/pp/W/L/vvvv/ModRM legality,
   R/X/B extensions, CR4/CPUID/XCR0 prerequisites, and fault-versus-#UD
   ordering. Include one representative memory operand per decode family and
   prove rejection has no memory access or state commit. Keep address-size
   override admission form-scoped where only specific VNNI forms were audited.
2. **A7.2b — AVX packed/scalar FP semantics.** Complete missing Table 14-2
   forms in bounded opcode groups: arithmetic/unary and horizontal/dot forms;
   comparisons; conversions; scalar compare and rounding. Keep MXCSR, NaN,
   signed-zero, immediate and scalar merge checks alongside each group rather
   than treating the shared executor route as proof.
3. **A7.2c — AVX moves, logic and permutations.** Close Tables 14-1/14-3 and
   AVX-owned portions of 14-4/14-6: partial/scalar moves, logical/blend/test,
   broadcast/permute/insert/extract, and AVX `VMASKMOVPS/PD` plus
   `VMASKMOVDQU`. Add alignment, exact source width, upper-state and
   immediate/flag tests. Keep these AVX masked-move suppression/fault cases in
   a separate sub-slice.
4. **A7.2d — AVX VEX.128 integer promotions.** Reconcile Table 14-5 and the
   VEX.128 rows of Table 14-18 operation by operation. Use lane-local families
   only where their architectural semantics match the existing common helper;
   add explicit cases for every opcode, reserved field, memory form and
   immediate. Add SSSE3/SSE4 promotion routes only after their VEX-specific
   encodings and feature ownership are listed. Keep AVX2 VEX.256 ownership
   separate.
5. **A7.2e — AVX2 forms needed by the kernel, then remaining AVX2 contract.**
   First close VPBROADCASTD and every exact AVX2 kernel form, plus their memory
   and invalid encodings; then separately implement the remaining AVX2-owned
   rows (including `VPMASKMOVD/Q`, gathers and promoted VEX.256 families).
   Keep AVX2 masked/gather partial-state and restart tests separate from the
   AVX `VMASKMOVPS/PD/DQU` cases in A7.2c. This ordering may produce a synthetic
   interpreter prototype, but must not enable AVX2 or AVX-VNNI while the broader
   profile contract has gaps.
6. **A7.2f — AVX-VNNI dot-product contract.** Close the distinct AVX-VNNI
   VEX.128/256 forms `VPDPBUSD/BUSDS` and `VPDPWSSD/WSSDS` (opcodes 50–53),
   including VEX-specific state/feature checks, both widths, register and
   memory sources, wrapping versus saturation, and fault/no-commit cases.
   Keep AVX-VNNI-INT8 and AVX-VNNI-INT16 as separate owner-bit families; they
   remain out of this slice unless their feature bits are proposed for the
   same candidate.
7. **A7.2g — validation and gate evidence.** Reconcile the completed worksheet
   against decoder, executor, direct tests, and a controlled guest CPUID/XGETBV
   probe. If any currently advertised AVX-base form remains unsupported, either
   close it or recommend de-advertising the affected base feature before
   considering extension bits. Only then prepare A7.3's candidate profile and
   guest reachability check.

### A7.2a implementation status

The first bounded admission/state sub-slice is implemented in
`crates/od-isa/src/long_decode.rs` and `crates/od-isa/tests/turbo_avx.rs`.
Known-invalid C4 map values and selected already-routed VEX forms now return
`DecodeError::Invalid` for reserved `vvvv`, illegal L/W, and a register-only
ModRM violation; general stepping maps these invalid encodings to #UD. Unknown
but otherwise syntactically valid unimplemented opcodes remain `Unsupported`.
The W=1 VPINSRQ example from the original checkpoint now has an
[element-transfer route](#avx-element-transfers).
Real-byte tests assert #UD before any operand read and no state commit for
reserved-`vvvv` VPERMPD/VPSHUFD memory forms, plus decode-invalid results for
the focused cross-form W/L/ModRM cases.

The XCR0 test runs memory-source forms through the FP, move, logic/permute,
SSE2 integer, cross, AVX2, VPINSRD and AVX-VNNI executor routes with XCR0.SSE
disabled; every selected family case raises #UD before a source read or
destination write (this is not full executor-family coverage).
The OSXSAVE test now uses a memory-source VADDPS and asserts the same no-read,
no-write behavior when CR4.OSXSAVE is clear. Focused validation passed:
`cargo test -p od-isa --test turbo_avx` (43 tests),
`cargo test -p od-isa --lib vex_` (15 tests),
`cargo fmt --all -- --check`, and
`cargo check -p od-isa --all-targets --offline`.

This is a bounded sub-slice, not full A7.2a completion. The remaining work is
the complete per-form VEX map/pp/W/L/`vvvv`/ModRM and R/X/B extension matrix,
additional address/segment-prefix restrictions, and representative #UD versus
page/alignment-fault priority cases for the unresolved worksheet rows. No
CPUID profile or feature bit changed. Sol code review is pending; do not start
the next slice until that review clears the current diff.

## AVX2 promoted integer VEX.256 forms

Table 14-18 is an ownership/promotion index, not a second encoding worksheet.
Each row links to the exact-form family in the Tables 14-1 through 14-7 worksheets above. The
base worksheet remains the single location for opcode, pp, W/L, operand and
memory contract details. L=0 rows are AVX-owned; valid L=1 promotions are
AVX2-owned, except the rows explicitly labelled AVX-only or no L=1 form.
“Direct evidence” names real-byte decode/step tests; a shared enum or legacy
handler alone does not close a row.

| Table 14-18 promoted family | Linked base worksheet row | L=0 owner / direct evidence | L=1 owner / direct evidence | Remaining exact gap |
| --- | --- | --- | --- | --- |
| Unpack low/high byte, word, dword and qword (`PUNPCKL/H*`) | [B14-7 unpack](#b14-7-unpack) | All eight AVX opcodes run in `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically`. | The same test covers AVX2 L=1, WIG, aliases, high registers, m256 and fault. | [Wrong pp raises #UD](#promoted-integer-prefixes). |
| Signed/unsigned byte/word/dword packs (`PACKSSWB`, `PACKSSDW`, `PACKUSWB`) | [B14-7 pack](#b14-7-pack) | AVX forms in the same test | AVX2 L=1 in the same test | [Wrong pp raises #UD](#promoted-integer-prefixes). |
| Logical integer operations (`PAND`, `PANDN`, `POR`, `PXOR`) | [B14-5 logical](#b14-5-logical) | AVX. All four operations have a VEX.128 result check. | AVX2. PAND, PANDN, POR and PXOR have VEX.256 evidence. | See [lane tests](#promoted-integer-forms) for source order and wrong-pp handling. |
| Equality and signed greater-than B/W/D comparisons | [B14-5 compare](#b14-5-compare) | All six AVX forms directly tested | All six AVX2 forms directly tested | [Wrong pp raises #UD](#promoted-integer-prefixes). |
| Wrapping add/sub B/W/D/Q | [B14-5 wrapping B/W/D](#b14-5-wrapping) and [wrapping Q](#b14-5-wrapping-q) | AVX; all eight forms directly tested | AVX2; all eight forms directly tested | Result/width/fault covered; wrong-pp classification is separate. |
| Saturating signed/unsigned add/sub B/W | [B14-5 saturating](#b14-5-saturating) | AVX; all eight forms directly tested | AVX2; all eight forms directly tested | Result/width/fault covered. |
| Rounded unsigned average B/W | [B14-5 average](#b14-5-average) | AVX; both forms directly tested | AVX2; both forms directly tested | Result/width/fault covered. |
| Integer multiply, multiply-add, SAD, min/max and shuffles (`PMULHUW/HW`, `PMULLW`, `PMULUDQ`, `PMADDWD`, `PSADBW`, `PMINUB/MAXUB/MINSW/MAXSW`, `PSHUF*`) | [B14-5 arithmetic/SAD](#b14-5-arithmetic-shuffle), [B14-5 min/max](#b14-5-minmax-multiply), and [B14-7 shuffle](#b14-7-shuffle) | The [lane tests](#promoted-integer-forms) cover all 13 XMM register forms. | The same tests cover all 13 YMM register forms. | The [independent checks](#promoted-integer-forms) cover both W values, aliases, exact memory widths and a fault during the second YMM read for all 13 forms. |
| Immediate and variable packed shifts (`PSLL*`, `PSRL*`, `PSRA*`, `PSLLDQ/PSRLDQ`) | [B14-5 immediate shifts](#b14-5-shifts) and [variable shifts](#b14-5-variable-shifts) | AVX. All ten immediate and eight scalar-count forms have XMM tests. | AVX2. The same forms have YMM tests. | See the [immediate matrix](#immediate-shifts-and-narrow-widening) and [scalar-count tests](#promoted-integer-forms) for separate register and memory evidence. |
| SSSE3 horizontal, shuffle, sign, absolute, align, multiply and blend families | [B14-5 SSSE3](#b14-5-ssse3) and [B14-7 blends](#b14-7-blends) | AVX; named VEX.128 tests cover the listed tested forms, including PABSB/W/D | AVX2 for valid L=1 siblings; named L1 direct coverage now includes PABSB/W/D as well as the other rows called out in B14-5 | Remaining per-form L1 gaps are listed in B14-5; do not infer coverage for untested mnemonics from a shared route. |
| SSE4.1 min/max | [B14-5 min/max/multiply worksheet](#b14-5-minmax-multiply-detail) | AVX; all eight VEX.128 min/max forms directly tested | AVX2; all eight VEX.256 forms now directly tested | L0/L1 owner split and per-form semantics are covered; this does not establish target retirement or feature-bit readiness. |
| SSE4.1 widening byte/word/dword forms | [B14-5 widening](#b14-5-widening) | AVX. Direct tests cover the BW, WD, WQ, BQ, BD and DQ pairs. | AVX2. All twelve YMM variants are routed, including the eight added in [A7.2e](#a72e-20261226). | The [L0 SXDQ check](#immediate-shifts-and-narrow-widening) uses m64. Keep narrow memory widths distinct at both lengths. |
| `PMULLD`, `PMULDQ` | [B14-5 min/max/multiply worksheet](#b14-5-minmax-multiply-detail) | AVX; L0 direct register/memory tests | AVX2; L1 direct register/memory tests | Paired test covers widths, WIG, source roles, aliases and faults. Owner split is AVX L0 / AVX2 L1. |
| `MPSADBW` | [B14-5 reduction](#b14-5-reduction) | AVX; VEX.128 selectors/results have direct coverage in `a7_2d_vmpsadbw_exhausts_controls_and_ignores_high_immediate_bits` and `a7_2d_vmpsadbw_alias_extended_memory_fault_and_invalid_forms` | AVX2. The VEX.256 form now selects independent controls in imm8[2:0] and imm8[5:3]. | See `a7_2d_vmpsadbw_ymm_uses_independent_imm_fields_per_lane`. |
| `PCMPEQQ`, `PCMPGTQ` | [B14-7 qword compare/pack](#b14-7-qword-pack) and [B14-5 string/qword compare](#b14-5-string-qword) | AVX; VEX.128 direct tests | AVX2; VEX.256 direct tests cover signed/equality lane patterns, aliases, WIG, extended R/X/B with SIB, exact unaligned m256, second-chunk #PF atomicity, missing-XCR0 no-read, and malformed pp/map no-read | L0/L1 result and operand-fault evidence is present; no runtime retirement or performance claim. |
| `PACKUSDW` | [B14-7 qword compare/pack](#b14-7-qword-pack) | AVX; VEX.128 direct tests cover saturation and operand order | AVX2; VEX.256 direct tests cover lane-local packing, saturation edges, WIG, aliases/high registers, exact unaligned m256, second-chunk #PF atomicity and XCR0-before-read | L0 and L1 results and memory-fault evidence are present; no runtime retirement or performance claim. |
| `MOVDQA`, `MOVDQU`, `MOVNTDQ` promotion rows marked AVX in Table 14-18 | [B14-3 aligned move](#b14-3-movdqa), [unaligned move](#b14-3-movdqu), and [non-temporal move](#b14-3-movntdq) | AVX | AVX (not AVX2), per Table 14-18 | Exact 256-bit aligned/unaligned/non-temporal contracts remain part of the AVX-base audit. |
| `MOVNTDQA` | [B14-3 VMOVNTDQA](#b14-3-vmovntdqa) | AVX; VEX.128 m128 direct evidence exists | AVX2; VEX.256 m256 direct evidence exists | Exact aligned loads, reserved-vvvv, XCR0 gate and second-lane fault are covered by `vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit`. |
| `PTEST`, `LDDQU` | [B14-3 test](#b14-3-test-move) and [LDDQU](#b14-3-llddqu) | AVX | AVX (no AVX2 promotion) | Direct VEX tests exist; retain under AVX-base closure, not AVX2. |
| Scalar/GPR forms (`MOVD/Q`, `PINSRW`, `PEXTRW`, `PEXTRD/Q/B`, `PINSRB/RD/RQ`, `PHMINPOSUW`) | [B14-7 VPINSRW](#b14-7-scalar-transfers), [VPEXTRW](#b14-7-extractw-register), [VPEXTRW scalar](#b14-7-extractw-scalar), [VEXTRACTPS](#b14-7-extract), [VINSERTPS](#b14-7-insertps), [VPINSRB/D/Q](#b14-7-pinsr-scalar), [VPEXTRB/D/Q](#b14-7-extr-scalar), [VMOVD/Q](#b14-7-movd-gpr), and [VPHMINPOSUW](#b14-5-reduction) | AVX, VEX.128 only where the Vol. 2 entry defines it | No valid VEX.256 AVX2 promotion for these rows | VPEXTRD W0 now has direct exact-form interpreter evidence; remaining directions/forms stay AVX-base gaps. Do not accept L=1 as an AVX2 sibling where the exact row has no L=1 form. |
| `PCMPESTRI/M`, `PCMPISTRI/M` | [B14-5 string/qword compare](#b14-5-string-qword) | AVX, VEX.128; direct explicit/implicit string tests | No VEX.256 promotion | AVX-base row; no L1 AVX2 form. |
| AES and PCLMUL rows | [separate AES/PCLMUL worksheet](#separate-aespclmul-vex-forms-not-owned-by-avx-base) | AES-NI/PCLMUL feature owners | No AVX2 promotion | Separate CPUID contracts; not AVX2 evidence. |

The crosswalk links each Table 14-18 family to its Table 14-1–14-7 worksheet row without duplicating encoding strings. It deliberately does
not restate opcode bytes: follow each base-row link for the exact encoding and
named tests. AVX2 closure order by remaining work is: (1) incomplete per-form
widening and SSSE3/SSE4.1 siblings; (2) SSE2 multiply/SAD/min/max/shuffle and
logical/shift coverage; (3) exact L1 memory/fault and malformed-field closure for any route
that already exists. The AVX-base rows remain a separate prerequisite and are
not certified by this Table 14-18 crosswalk.

## AVX2 VEX-only families and new primitives

SDM Tables 14-19 and 14-20 cover forms not represented by simply promoting a
legacy 128-bit instruction. Operand roles and memory widths below follow the
SDM instruction forms; `vvvv` and W constraints are instruction-specific.

| Exact AVX2 form family | Width / form shape | CPUID/XCR0 | Current decode/execution and tests | Status |
| --- | --- | --- | --- | --- |
| `VBROADCASTI128`, `VBROADCASTSD ymm,xmm`, `VBROADCASTSS xmm-source` | `VBROADCASTI128`/`VBROADCASTSD` are VEX.256; register-source `VBROADCASTSS` is VEX.128/256 and AVX2-owned, while its memory-source form is AVX-owned | AVX2 or AVX according to exact source form; AVX base + XCR0[2:1] | `VexCrossKind` contains `Broadcasti128`, `Broadcastsd`, `Broadcastss`; tests in `turbo_avx.rs` | The [broadcast tests](#broadcasts-and-permutations) check the register and memory forms separately, including reserved fields and the memory-only I128 source. |
| `VPBROADCASTB/W/D/Q` | VEX.128/256 integer broadcast forms, source XMM or scalar memory according to form | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind` implements byte, word, dword and qword broadcasts. | See [A7.2e](#a72e-20261226) for exact scalar widths, W and register versus memory forms. |
| VEX.256 `VMOVNTDQA ymm, m256` | AVX2 form (VEX.128 `VMOVNTDQA xmm,m128` is AVX-owned); aligned non-temporal load, ModRM.r/m memory only, VEX.vvvv reserved | AVX2 + AVX base; XCR0[2:1] | `VexMove128`; `vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit` covers exact lane reads, alignment, fault-before-commit and XCR0 gating | Direct interpreter coverage exists; retain separate AVX2 ownership. |
| `VEXTRACTI128`, `VINSERTI128` | VEX.256, imm8 selects 128-bit lane; insert has destination merge source plus register/memory source | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind::Extracti128` and `Inserti128` have separate routes. | `a7_2e_vextracti128_decodes_selects_and_stores_exactly` and `a7_2e_vinserti128_memory_selector_and_fault_contract` cover integer operand direction and width. |
| `VPMASKMOVD/Q` | VEX.128/256 vector load/store forms; mask-vector controls per-element access | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind` has D/Q loads and stores. | `avx2_vpmaskmovd_q_load_store_matrix_is_sparse_and_lane_exact` covers zero masks, partial stores and active faults. |
| `VPERMD`, `VPERMPS`, `VPERMQ`, `VPERMPD` | VEX.256 cross-lane permutation; register index or memory data forms as specified; immediate vs vector control differs | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind` implements all four operations. | See [A7.2e](#a72e-20261226) for VPERMQ. The [A7.3 permutation checks](#broadcasts-and-permutations) cover register and memory data for the other three forms. |
| `VPMOVMSKB ymm` | VEX.256 source register, GPR result; no memory source form | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind::Pmovmskb`; memory source rejected; directed VEX tests | [The byte-mask test](#promoted-integer-prefixes) uses a high source and destination register, both lengths, WIG and malformed forms. |
| `VPSLLDQ ymm`, `VPSRLDQ ymm` | VEX.256 immediate byte shifts, 128-bit lane-local behavior | AVX2 + AVX base; XCR0[2:1] | `VexShiftImmKind` has `Pslldq` and `Psrldq`; targeted shift tests | [The immediate-shift matrix](#immediate-shifts-and-narrow-widening) covers the lane boundaries, both W values and every imm8 at both lengths. |
| `VPBLENDD` | VEX.128/256, immediate element mask, two data sources | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind::Blendd` at 0F3A 02 W0. | See [A7.2e](#a72e-20261226) and `a7_vpermq_blendd_and_broadcast_bw_cross_forms_execute_and_reject_bad_fields`. |
| `VPSLLVD/Q`, `VPSRLVD/Q`, `VPSRAVD` | VEX.128/256 variable per-lane shifts; source vector, count vector or memory, destination | AVX2 + AVX base; XCR0[2:1] | `VexAvx2Kind` distinguishes all five forms. W selects dword or qword for logical shifts. VPSRAVD is W0. | The [A7.2e](#a72e-20261226) checks cover both widths and per-element counts. |
| `VGATHERDPD/QPD`, `VGATHERDPS/QPS`, `VPGATHERDD/DQ/QD/QQ` | VEX.128/256 indexed memory gather, VSIB; ModRM.reg is a read/write destination and VEX.vvvv is a separate read/write mask vector | AVX2 + AVX base; XCR0[2:1] | `Operation::VexGather` keeps the VSIB vector index separate from the base GPR. | See [VSIB and restart](#vsib-loads-and-restart) for all eight kinds, both vector lengths and partial faults. |
| `VPERM2I128` | VEX.256, two vector sources, imm8 selects/zeros 128-bit lanes | AVX2 + AVX base; XCR0[2:1] | `VexCrossKind::Perm2i128`; targeted tests exist | `a7_2e_vperm2i128_exhausts_selectors_memory_width_and_faults_atomically` covers the full imm8 space, memory width and fault behavior. |
| VEX.256 `VPMOVSXBD`, `VPMOVSXDQ`, `VPMULLD`, `VPMULDQ` | VEX.256 AVX2 forms; the corresponding VEX.128 legacy-instruction promotions are AVX-owned; widening memory source is narrower than destination | AVX2 for L=1; AVX for L=0; AVX base + XCR0[2:1] | `VexAvx2Kind` currently includes these four kinds and tests the AVX2 forms | Implemented AVX2 subset; still needs per-form opcode/W/L, memory-width, `vvvv`, and #UD matrix validation. |
| VEX.128/256 `VPSLLVD` | Variable per-lane logical dword shift; ModRM.reg destination, VEX.vvvv data source, ModRM.r/m count vector or memory | AVX2 + AVX base; XCR0[2:1] | `VexAvx2Kind::Psllvd`; targeted tests | Implemented subset; exact W constraint and memory/fault forms require remaining audit. |
| VEX.128/256 `VPSRAVD` | VEX.128/256.66.0F38.W0 `46 /r`; per-dword arithmetic right shift with lane-local counts | AVX2 + AVX base; XCR0[2:1] | `VexAvx2Kind::Psravd`; directed test covers both widths, source aliases, sign-fill counts, memory widths and fault/gate ordering | Implemented semantic subset; no CPUID change or kernel-retirement claim. |

This table is not a performance claim. The full AVX2 CPUID bit owns all
architecturally enumerated AVX2 VEX forms, including forms not present in the
Geekbench kernel. The kernel-specific subset can be a semantic prototype, but
cannot justify advertising the global AVX2 bit.

## AVX-VNNI and newer byte-dot-product forms

All rows below also require the base AVX state contract: XSAVE and AVX
capability, dynamic OSXSAVE (`CPUID.01H:ECX[27]` reflects CR4.OSXSAVE),
CR4.OSXSAVE set, and XCR0 SSE/YMM bits 1 and 2 set. `L=0/1` selects XMM/YMM
and an XMM/YMM-or-memory source of 16/32 bytes unless the exact row says
otherwise. These prerequisites do not merge the extension feature owners.

| Form / opcode | Exact owner and VEX contract | Local route and direct evidence | Remaining gap |
| --- | --- | --- | --- |
| `VPDPBUSD` / `50` | AVX-VNNI, `CPUID.07H:1:EAX[4]`; VEX.128/256 `66.0F38.W0 50 /r`, L=0/1. ModRM.reg is read/write i32 accumulator; vvvv/src1 is unsigned bytes; r/m/src2 is signed bytes. Four products plus accumulator wrap modulo 2^32. | `Operation::Vpdpbusd`, `step_vpdpbusd`; decoder unit `vpdpbusd_decodes_assembler_bytes` and executor unit `vpdpbusd_executes_signed_dot_product`. | The [four-form matrix](#four-vex-dot-products) covers register and memory forms at both widths. The static kernel uses opcode 51. |
| `VPDPBUSDS` / `51` | Same AVX-VNNI owner; VEX.128/256 `66.0F38.W0 51 /r`, L=0/1. Same accumulator and unsigned-src1 × signed-src2 roles; sum clamps to signed i32. | `Operation::Vpdpbusds`, `step_vpdpbusd`; `vex256_vpdpbusds_saturates_dword_accumulators_and_obeys_xcr0` and `vex_vpdpbusds_128_256_memory_forms_saturate_atomically` exercise register and m128/m256 forms, both saturation endpoints, aliases, R/X/B, invalid fields and source-fault no-commit. | Interpreter semantics are directly covered. Runtime dispatch/retirement is unobserved; feature bit remains clear pending all AVX-VNNI siblings and full AVX-base contract. This is the opcode present in the static target kernel. |
| `VPDPWSSD` / `52` | AVX-VNNI owner; VEX.128/256 `66.0F38.W0 52 /r`, L=0/1. ModRM.reg is read/write i32 accumulator; vvvv/src1 and r/m/src2 are signed words; pairwise products accumulate with wrapping i32 result. | `Operation::Vpdpwssd` uses the unmasked word-dot helper with VEX state checks. | The [four-form matrix](#four-vex-dot-products) exercises XMM and YMM. Guest selection is unverified. |
| `VPDPWSSDS` / `53` | Same AVX-VNNI owner; VEX.128/256 `66.0F38.W0 53 /r`, L=0/1. Same signed-word products and accumulator; result saturates to signed i32. | `Operation::Vpdpwssds` uses the same VEX checks and signed saturation. | See the [four-form matrix](#four-vex-dot-products). This form remains on the general step. |
| AVX-VNNI-INT8 signed×signed: `VPDPBSSD` / `50`, `VPDPBSSDS` / `51` | Owner `CPUID.07H:1:EDX[4]` (319433-059 Table 1-3), plus base AVX state; VEX.128/256 `F2.0F38.W0`, L=0/1. Both sources are signed bytes in vvvv/src1 and r/m/src2 order. Opcode 50 wraps; 51 saturates accumulator to signed i32. | No distinct opcode+pp decoder ownership or direct tests confirmed; existing AVX-VNNI route handles only pp=66. | Exact signedness, memory/fault, malformed-field and feature-gate proof required. |
| AVX-VNNI-INT8 signed×unsigned: `VPDPBSUD` / `50`, `VPDPBSUDS` / `51` | Same INT8 owner; VEX.128/256 `F3.0F38.W0`, L=0/1. vvvv/src1 is signed bytes; r/m/src2 is unsigned bytes. Opcode 50 wraps; 51 saturates accumulator to signed i32. | No distinct opcode+pp route or direct tests confirmed. | Exact source roles, memory/fault and feature-gate proof required. |
| AVX-VNNI-INT8 unsigned×unsigned: `VPDPBUUD` / `50`, `VPDPBUUDS` / `51` | Same INT8 owner; VEX.128/256 `NP.0F38.W0`, L=0/1. Both source vectors are unsigned bytes. Opcode 50 wraps; 51 saturates accumulator to unsigned u32 (`0xFFFF_FFFF` maximum), not signed i32 ([Intel 319433-052, pp. 120–123](https://cdrdv2-public.intel.com/819680/architecture-instruction-set-extensions-programming-reference.pdf#page=120)). | No distinct opcode+pp route or direct tests confirmed. | Exact source roles, unsigned saturation, memory/fault and feature-gate proof required. |
| AVX-VNNI-INT16 signed×unsigned: `VPDPWSUD` / `D2`, `VPDPWSUDS` / `D3` | Owner `CPUID.07H:1:EDX[10]` (319433-059 Table 1-3), plus base AVX state; VEX.128/256 `F3.0F38.W0`, L=0/1. vvvv/src1 is signed words; r/m/src2 is unsigned words. D2 wraps; D3 saturates accumulator to signed i32 ([Intel SDM rev. 090, Vol. 2C, p. 2535](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2535)). | No separate decoder/executor owner or directed tests confirmed. | Exact operand signedness, memory/fault and feature-gate proof required. |
| AVX-VNNI-INT16 unsigned×signed: `VPDPWUSD` / `D2`, `VPDPWUSDS` / `D3` | Same INT16 owner; VEX.128/256 `66.0F38.W0`, L=0/1. vvvv/src1 is unsigned words; r/m/src2 is signed words. D2 wraps; D3 saturates accumulator to signed i32. | No separate route or directed tests confirmed. Existing AVX-VNNI word forms are pp=66 opcodes 52/53 with distinct mnemonics. | Exact operand signedness, memory/fault and feature-gate proof required. |
| AVX-VNNI-INT16 unsigned×unsigned: `VPDPWUUD` / `D2`, `VPDPWUUDS` / `D3` | Same INT16 owner; VEX.128/256 `NP.0F38.W0`, L=0/1. Both source vectors are unsigned words. D2 wraps; D3 saturates accumulator to unsigned u32 (`0xFFFF_FFFF` maximum), not signed i32 ([Intel 319433-052, pp. 120–123](https://cdrdv2-public.intel.com/819680/architecture-instruction-set-extensions-programming-reference.pdf#page=120)). | No separate route or directed tests confirmed. | Exact source roles, unsigned saturation, memory/fault and feature-gate proof required. |

Mixed INT16 signedness has an internal source conflict. The rev. 090 per-opcode prose (lines 142586–142618 in the text extraction of Intel document 325462-090; [Vol. 2C pp. 2535–2536](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2535)) appear to reverse the mixed source roles relative to its formal operation pseudocode (lines 142718–142725 in that text extraction; same pages). This report follows the formal pseudocode: `VPDPWSUD` is signed src1/vvvv × unsigned src2/r/m; `VPDPWUSD` is unsigned src1/vvvv × signed src2/r/m. That mapping also matches the 319433-052 operation block (printed pp. 2-50–2-51, [PDF pp. 123–124](https://cdrdv2-public.intel.com/819680/architecture-instruction-set-extensions-programming-reference.pdf#page=123)). The conflict is recorded as-is, not labelled an erratum. Any future direct test must use asymmetric signed/unsigned vectors that distinguish the two interpretations; no such test is currently claimed.

Owner references: AVX-VNNI is `CPUID.07H:1:EAX[4]`; AVX-VNNI-INT8 is
`CPUID.07H:1:EDX[4]`; AVX-VNNI-INT16 is `CPUID.07H:1:EDX[10]` (Intel
319433-059 Table 1-3). The extension CPUID bits stay clear until every form
owned by each bit has a truthful implementation and state contract. The
kernel-specific evidence for opcode 51 does not close opcode 50, 52/53, or
newer pp/opcode forms.

## Local CPUID/XCR0 and test reconciliation

The Windows profile in `crates/od-isa/src/cpuid.rs` currently exposes leaf 1
XSAVE, OSXSAVE and AVX bits and leaf 7.0 `EBX=0x20000108` (AVX2 bit 5 clear);
leaf 7.1 EAX is zero (AVX-VNNI bit 4 clear). CPUID tests are in
`crates/od-isa/tests/s2_57_cpuid_windows.rs`. The common executor VEX gate is
in `crates/od-isa/src/execute.rs` at `vex_osxsave_gate` and `vex_xcr0_gate`; targeted
gate/state tests are in `crates/od-isa/tests/turbo_avx.rs`. This is a code-path
cross-reference, not yet a certification that CPUID.1's AVX contract is
complete. A7.3 must audit the whole AVX base as well as new extension forms;
missing advertised AVX forms must be implemented or AVX/XSAVE/OSXSAVE exposure
must be revised before AVX2/AVX-VNNI is added.

The static Geekbench ELF's AVXVNNI dispatch checks leaf 7.1 EAX[4] and XCR0
mask `0x6`, but not leaf 7.0 EBX[5]; the selected function contains AVX2
`VPBROADCASTD` in addition to AVX-VNNI dot-product operations. If the workload
is to select this kernel, a truthful candidate must advertise and implement
both AVX2 and AVX-VNNI; this local dependency does not make either global
contract complete. The current fail-closed profile keeps both bits clear.

## Exit criteria before feature bits change

1. Replace each “partial/unverified” cell with exact Vol. 2 opcode map, pp, W,
   L, ModRM operand forms, vvvv role/reserved value, address-size/segment
   constraints, and an implementation/test link for every encoding form.
2. Add/extend tests for register and memory forms, aliasing, upper-zero/merge,
   all legal and illegal prefix combinations, XCR0/OSXSAVE ordering, precise
   fault behavior and gather restart state where applicable.
3. Prove the existing CPUID.1 AVX/XSAVE/OSXSAVE and XCR0 contract is complete or
   reduce the exposed base feature bits. Audit VEX FP/move, FMA/F16C and other
   separate feature ownership independently; do not silently fold those into
   AVX2.
4. Keep AVX2 `07H:0 EBX[5]`, AVX-VNNI `07H:1 EAX[4]`, AVX-VNNI-INT8
   `07H:1 EDX[4]`, and AVX-VNNI-INT16 `07H:1 EDX[10]` clear until their full
   feature-owned form sets pass the corresponding interpreter contract.
   EVEX/AVX-512 remains outside this gate.

## A7.2b bounded arithmetic sub-slice (2026-12-20)

The first A7.2b sub-slice covers the already-routed general VEX FP arithmetic
path without changing the advertised CPUID feature set. Directed cases in
`crates/od-isa/tests/turbo_avx.rs` cover:

- exact decode bytes and operand/shape metadata for VADDPS, VSUBPD, VMULPS
  YMM, VDIVSD, VSQRTPS/SS, VMINSS and VMAXSD;
- execution of packed ADD/SUB/MUL/DIV/SQRT/MIN/MAX and scalar VADDSS/VADDSD/
  VSQRTSS merge and upper-zero behavior;
- MXCSR directed rounding, PE/ZE/IE sticky flags, MINSS second-source
  selection for equal signed zeros and NaNs;
- scalar/packed memory reads of 4/8/16 bytes, VEX.256 two-half 32-byte reads,
  and a second-half #PF with no register, MXCSR or RIP commit;
- public runner checks for OSXSAVE-clear #UD, OSXSAVE+OSXMMEXCPT unmasked
  divide-by-zero #XM, OSXMMEXCPT-clear #UD, and refusal to admit
  CR4.OSXSAVE with a profile that lacks CPUID.1:ECX.XSAVE;
- dynamic CPUID.1:ECX[27] clear/set with CR4.OSXSAVE clear/set, with
  CPUID.1:ECX[26] remaining the profile's XSAVE capability bit, plus public
  XGETBV #UD/success paths corresponding to CR4.OSXSAVE.

To make those public checks reachable, the CPUID-profile runner admits a
narrow CR4 state only when CR4 is the project base value plus OSFXSR,
OSXMMEXCPT and/or OSXSAVE, CR0 is not modeled by that entry point, and the
selected CPUID profile declares XSAVE. This exception admits no CR4 write
instruction; writes still require an explicit CR4 profile. The normal
no-profile `step` entry point and all extension-feature bits remain fail-closed.
The dynamic CPUID.1:ECX.OSXSAVE behavior follows the Intel SDM feature-flag and
CR4 validation rules ([CPUID/CR4 dependency](https://intel.github.io/SDM/definition/Is_CR4_Value_Valid.html),
[XGETBV prerequisite](https://intel.github.io/SDM/instruction/XGETBV.html)).

Checks: `cargo fmt --all -- --check` passed;
`cargo test -p od-isa --test turbo_avx --offline` passed 49/49;
`cargo test -p od-isa --test s2_57_cpuid_windows --offline` passed 19/19;
`cargo check -p od-isa --all-targets --offline` passed; and `git diff --check`
passed. Incremental `graphify update .` completed with 93,104 nodes and 271,705
edges. These checks establish interpreter and control-state correctness, not
performance. A7.2b's remaining Table 14-2 conversion and dot forms and A7.1's
global AVX-base completeness gate remain open.

## A7.2b packed VCMP slice (2026-12-20)

The packed `VCMPPS`/`VCMPPD` path now implements all 32 VEX predicates from
imm8[4:0]. Tests cover all predicates in PS/PD and VEX.128/256, both operand
orders, aliases, WIG encodings, QNaN signaling distinctions and SNaN invalid
behavior. Each true lane writes an all-ones mask and each false lane writes
zero; VEX.128 clears YMM upper state. Exact m128/m256 source widths, unaligned
reads, page-crossing #PF no-commit, mixed-lane unmasked IE/DE aggregation, and
OSXSAVE/XCR0 precedence have directed coverage.

Intel SDM rev. 090 defines imm8[4:0] as the predicate and marks [7:5]
reserved in the [VCMPPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=876)
and [VCMPPD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=873)
entries. Because the entries do not specify a #UD for nonzero reserved bits,
the interpreter returns fail-closed `Unsupported` before operand access and
does not synthesize a guest fault. CPUID remains unchanged. This is
interpreter-correctness coverage only; AVX profile
completeness and workload acceleration are not claimed.

## A7.2b scalar VCMP slice (2026-12-20)

`VCMPSS` and `VCMPSD` use the existing scalar compare execution path, now
enabled for all immediate predicates 0–31. `VEX.NDS.128.F3.0F.WIG C2` is SS
with an m32 source; `VEX.NDS.128.F2.0F.WIG C2` is SD with an m64 source.
`ModRM.reg` is the destination, `vvvv` is src1 and supplies the scalar merge
bytes, and `ModRM.r/m` is src2. Each result writes an all-ones or zero mask to
the low scalar element, copies the rest of XMM from src1, and clears the YMM
upper half. W is ignored. L=0 is canonical; the SDM says L=1 can be
unpredictable, so the decoder retains fail-closed `Unsupported` rather than
claiming #UD.

Directed tests exhaust all 32 predicate truth cases for SS and SD across
less/equal/greater/QNaN, then verify SNaN invalid behavior, QNaN signaling
predicates, both W values, destination/source aliases, EFLAGS preservation,
and scalar merge/upper-zero state. They also check m32/m64 exact unaligned
reads and page-crossing #PF atomicity, reserved imm8[7:5] rejection, unmasked
#XM no destination commit, and OSXSAVE/XCR0 #UD before memory access. Intel
SDM rev. 090 Vol. 2A lists the VCMPSD and VCMPSS forms and the scalar L=1
warning in the [CMPSD entry](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf)
and [CMPSS entry](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=890).
CPUID remains unchanged; this does not complete the global AVX profile
contract or claim workload acceleration.

## A7.2b scalar COMI/UCOMI slice (2026-12-20)

The scalar `VCOMISS`/`VUCOMISS` and `VCOMISD`/`VUCOMISD` forms now have
directed coverage through the public decoder and interpreter. Intel SDM rev.
090 specifies map 0F, opcodes 2F (COMI) and 2E (UCOMI), no mandatory prefix for
single precision and 66 for double precision, WIG, and LIG. ModRM.reg is the
first XMM source and ModRM.r/m is the second XMM or m32/m64 source. VEX.vvvv
must encode 1111b; another value is #UD. L=0 is the canonical encoding; L=1
is documented as unpredictable across processor generations, so this runner
returns `Unsupported` without fabricating a guest #UD.

Tests cover less/equal/greater/unordered flags, clearing OF/SF/AF while
preserving unrelated RFLAGS, QNaN/SNaN signaling differences, subnormal DE
with DAZ both clear and set, WIG, exact unaligned memory widths, and
page-crossing #PF without architectural commit. With an unmasked invalid
exception, MXCSR sticky IE is updated while its controls are preserved;
EFLAGS and vector state remain unchanged. OSXMMEXCPT selects #XM when set and
#UD when clear. OSXSAVE/XCR0 gating takes precedence over memory access.

Sources: Intel SDM rev. 090 Vol. 2 entries [UCOMISS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2017),
[COMISS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=902),
[UCOMISD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2015), and
[COMISD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=899).
This interpreter slice does not change CPUID and is not a workload performance
claim; A7.1 profile completeness remains open.

## A7.2c direct FP VUNPCK slice (2026-12-20)

`VUNPCKLPS/HPS` and `VUNPCKLPD/HPD` execute through the existing
`VexLogicPermute` route. The rev. 090 SDM form table defines PS as
`VEX.128/256.NP.0F.WIG 14/15` and PD as `VEX.128/256.66.0F.WIG 14/15`.
ModRM.reg is the destination, VEX.vvvv is src1, and ModRM.r/m is src2. L
selects XMM/m128 or YMM/m256, and W is ignored. The VEX.256 operation is
lane-local: each 128-bit half independently interleaves its low or high
elements; VEX.128 clears the upper YMM state. These are bitwise copies and do
not read or modify MXCSR or RFLAGS.

Directed exact-byte tests cover all four mnemonics with L=0/1 and W=0/1,
distinct inputs in both YMM halves, destination/src1 aliasing, unaligned
m128/m256 sources, exact 16-byte lane reads, second-half #PF with full state
preservation, and OSXSAVE/XCR0 rejection before data access. F2/F3 pp variants
are illegal encodings and decode Invalid/#UD before data access. Intel SDM
rev. 090 §2.3.6.3/Table 2-12 assigns pp=10 to F3 and pp=11 to F2; §2.3.7
requires #UD for an illegal opcode, and Appendix B lists op14/15 unpack forms
only at pp=00/01.

Sources: Intel SDM rev. 090, [VUNPCKHPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2030),
[VUNPCKLPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2038),
and [Vol. 1 alignment rules](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=381),
[VEX.pp and illegal-opcode rules](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=631).
The VUNPCKPD entries are in the same pinned combined SDM. This is interpreter
correctness evidence only; AVX profile completeness and performance claims
remain unchanged.

## A7.2c partial and scalar VMOV slice (2026-12-20)

The AVX VEX.128 partial moves `VMOVLPS/LPD`, `VMOVHPS/HPD`, and register-only
`VMOVLHPS/VMOVHLPS` now execute through `VexMovePartial`. Opcodes `0F 12/16`
use VEX.vvvv as the merge source for memory loads and as src1 for register
forms; opcodes `0F 13/17` store exactly 64 bits from ModRM.reg and require
reserved VEX.vvvv. `66` selects the m64 PD load/store forms; the corresponding
register ModRM encodings are #UD. All these partial forms are VEX.128/WIG and
VEX.L=1 raises #UD. Loads and register forms zero YMM[255:128].

Directed exact-byte tests exercise low/high memory merges, LHPS/HLPS register
source order using distinct low/high halves in both sources, source/destination aliasing, VEX.R/B extended XMM register
decode, unaligned m64 access, exact 8-byte stores with adjacent-byte
preservation, and page-crossing m64 read and store faults without XMM/YMM/RIP
commit. The store fault test confirms an exact 8-byte write attempt before the
modeled #PF.
The XCR0 gate is verified before memory access. Existing scalar VMOVSS/SD
routes now have exact m32/m64 load/store width and adjacent-byte tests; loads
clear the higher XMM/YMM bits, opcode-11 register merge forms preserve the
rest of src1, and non-reserved vvvv in scalar memory forms decodes Invalid
(architectural #UD). Scalar VMOV L=1 is rejected as Unsupported because the
SDM warns of potentially unpredictable behavior across processor generations;
the runner does not manufacture #UD for it.

Sources: Intel SDM rev. 090 Vol. 2 entries `MOVSS`, `MOVSD`, `MOVLPS`,
`MOVHPS`, `MOVLPD`, `MOVHPD`, `MOVLHPS`, and `MOVHLPS` in the [official
combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
This is interpreter correctness evidence only; CPUID remains unchanged, the
AVX base profile is not certified, and no workload performance claim follows.

## A7.2c packed bitwise logical slice (2026-12-20)

The existing `VexLogicPermute` decoder/executor route is now directly covered
for `VANDPS/PD`, `VANDNPS/PD`, `VORPS/PD`, and `VXORPS/PD`. All forms use
VEX.128/256, map `0F`, opcodes `54/55/56/57`, WIG, and pp=00 for PS or pp=01
for PD. ModRM.reg is the destination, VEX.vvvv is src1, and ModRM.r/m is src2.
ANDN is explicitly `~src1 & src2`. VEX.128 clears the destination upper YMM
half; VEX.256 writes both halves. These bitwise operations do not modify MXCSR
or RFLAGS.

Exact-byte tests cover every opcode and valid pp at L=0/1 and W=0/1, register truth
tables, destination/src2 aliasing for ANDN, unaligned m128 and m256 sources,
exact 16-byte per-lane reads, upper-zeroing, XCR0 rejection before data access,
and m128/m256 #PF with no destination or RIP commit. F2/F3 pp combinations for
all four opcodes decode Invalid and the public-runner tests verify #UD before
memory access or state commit. The public OSXSAVE gate test also includes a
VANDNPS memory form. No executor change was needed for these existing
operations.

Sources: Intel SDM rev. 090 Vol. 2 entries `ANDPS`, `ANDNPS`, `ORPS`, `XORPS`
and their `66`-prefixed PD forms in the [official combined
SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
This slice is interpreter correctness evidence; immediate and variable blends
and VPTEST have their own direct slices, and CPUID/profile/performance claims
are unchanged.

## A7.2c immediate VBLENDPS/PD slice (2026-12-20)

The `VexCross` route now decodes and executes `VBLENDPS` (`66.0F3A 0C`) and
`VBLENDPD` (`66.0F3A 0D`) with WIG and L=0/1. ModRM.reg is destination,
VEX.vvvv is src1, and ModRM.r/m is src2. Each immediate bit selects the
corresponding lane from src2 when set and from src1 when clear: PS uses bits
0–3 for XMM and 0–7 for YMM; PD uses bits 0–1 for XMM and 0–3 for YMM. Higher
immediate bits are ignored. VEX.128 clears destination YMM upper state. These
bitwise lane selections leave MXCSR and RFLAGS unchanged.

Directed tests exhaust all 256 immediate values for both opcodes, both vector
lengths and both W values, checking decoder fields, lane results, source order,
and destination aliases with distinct data. Memory tests use unaligned m128 and
m256 operands, verify exact per-lane reads, and inject #PF while preserving
destination and RIP. Invalid pp encodings produce #UD without memory access;
an invalid XCR0 state also faults before the source is read. The existing wide
memory reader reads a 256-bit source as two 16-byte operations, both asserted
by the test. Variable `VBLENDVPS/PD` and VPTEST have dedicated adjacent slices;
this does not complete Table 14-3 or certify AVX CPUID.

Source: Intel SDM rev. 090 Vol. 2, entries `VBLENDPS` and `VBLENDPD` in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
This is interpreter correctness evidence only; profile and performance claims
are unchanged.

## A7.2c VPTEST slice (2026-12-20)

VPTEST is decoded as `VEX.128/256.66.0F38.WIG 17 /r`. ModRM.reg is src1,
ModRM.r/m is src2, and VEX.vvvv must be 1111b. It computes
`ZF = (src1 & src2) == 0` and `CF = (src2 & !src1) == 0`; OF, SF, AF and PF
are cleared, while all unrelated RFLAGS bits are preserved. It changes neither
the vector registers nor MXCSR.

Tests cover all four CF/ZF combinations at VEX.128 and VEX.256 with W=0/1,
ModRM.r/m aliasing ModRM.reg, and exact WIG flag behavior. Unaligned m128/m256
tests verify reads and flags; page faults preserve the whole prior CPU state.
Wrong VEX.vvvv produces #UD before operand access, and public-runner checks
verify both OSXSAVE and XCR0 faults before memory access. This is interpreter
correctness evidence; CPUID and performance claims remain unchanged.

The `Instruction::flag_effects` metadata marks arithmetic flags defined for
VPTEST, and the tracked dispatcher applies it only after a successful retire.
There is no supported tracked AVX execution profile to exercise that propagation
with an initially undefined RFLAGS mask: the tracked CPUID runner rejects this
VEX operation as `Unsupported`. Therefore current direct-step tests verify
architectural RFLAGS values and fault/#UD preservation, but tracked
`rflags_defined` propagation remains untested until an AVX tracked profile is
admitted. No handler-only test is used as a substitute.

Source: Intel SDM rev. 090 Vol. 2, `VPTEST` entry in the [official combined
SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).

## A7.2c VTESTPS/VTESTPD slice (2026-12-20)

VTESTPS and VTESTPD decode from `VEX.128/256.66.0F38.W0 0E /r` and
`VEX.128/256.66.0F38.W0 0F /r`, respectively. L=0 and L=1 are defined; W=1
and VEX.vvvv other than 1111b are invalid encodings and produce #UD before an
operand access. ModRM.reg is vector A and ModRM.r/m is B. The operation
examines only each dword sign bit for PS and each qword sign bit for PD:
`ZF=(A.sign & B.sign)==0` and `CF=(B.sign & !A.sign)==0` across every lane.
OF, SF, AF and PF are cleared; unrelated RFLAGS and all vector/MXCSR state are
preserved.

Tests exercise all four CF/ZF combinations for both data types and widths,
while varying non-sign bits independently; they also cover register aliasing,
unaligned exact-width m128/m256 reads, second-half #PF with state unchanged,
bad-vvvv/W #UD before access and OSXSAVE/XCR0 gating before memory access.
CPUID and performance claims remain unchanged.

Source: Intel SDM rev. 090 Vol. 2, `VTESTPS`/`VTESTPD` entries in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf), Vol. 2C5-771.

## A7.2c VLDDQU slice (2026-12-20)

VLDDQU supports `VEX.128/256.F2.0F.WIG F0 /r`: ModRM.reg is the destination,
ModRM.r/m is memory, VEX.vvvv must be 1111b, and W is ignored. L selects the
16- or 32-byte architectural operand. The operation is unaligned; the 128-bit
form zeroes upper YMM state. Register ModRM forms and invalid vvvv/pp forms
produce #UD before a data read.

Tests use aligned and unaligned data at CPL0, distinguishable bytes at both
widths, W=0/1, and verify result/upper-zero and unchanged RFLAGS/MXCSR. A fault
inside the architectural operand preserves destination and RIP. OSXSAVE and
XCR0 failures are checked before data access. The traced guest-memory API calls
exercise the operand range; they do not make a physical-bus-width claim because
the SDM permits implementation-dependent wider fetches for VLDDQU.

Source: Intel SDM rev. 090 Vol. 2A, `LDDQU` entry (Vol. 2A 3-538) in the
[official combined SDM, PDF p. 1238](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1238).

## A7.2c variable VBLENDVPS/PD slice (2026-12-20)

The A7 worksheet and implementation use the Intel SDM encoding: VBLENDVPS is
`VEX.128/256.66.0F3A.W0 4A /r /is4` and VBLENDVPD is
`VEX.128/256.66.0F3A.W0 4B /r /is4`. ModRM.reg is destination, VEX.vvvv is
src1, ModRM.r/m is src2, and immediate[7:4] selects the mask vector register;
immediate[3:0] is ignored. A lane selects src2 when the sign bit of the
corresponding mask dword (PS) or qword (PD) is set, otherwise src1. W must be
zero. VEX.128 clears upper YMM state; these bitwise selection instructions do
not change MXCSR or RFLAGS.

Exact-byte tests cover all 16 mask register selectors and all 16 ignored low
nibbles for PS/PD at both vector lengths, source/destination aliases, and
distinct lane values. Unaligned m128/m256 memory tests verify staged exact
16-byte reads, selected lanes, and #PF without destination or RIP commit.
Invalid pp and W forms are rejected, and an invalid XCR0 state faults before
memory access. The earlier documentation audit found no stale 0F38 opcode
claim: the A7 row already had the correct 0F3A 4A/4B mapping. VPTEST has the
adjacent correctness slice; tracked `rflags_defined` propagation remains
untested because no tracked AVX admission profile accepts it. AVX masked moves
remain open; CPUID and performance claims are unchanged.

Source: Intel SDM rev. 090 Vol. 2, entries `VBLENDVPS` and `VBLENDVPD` in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).


## A7.2d SSE2 arithmetic coverage checkpoint (2026-12-20)

The audit now distinguishes directed per-form coverage from the randomized
`od-machine` VEX differential subset. Direct evidence already present before
this batch was narrow: `vex256_paddq_and_pshufd` exercises VEX.256 register
VPADDQ and VPSHUFD; immediate-shift tests cover selected VPSLLW, VPSRAD,
VPSRLDQ and boundary counts. A single VPADDD memory form in the state-gate
test proves XCR0 rejection ordering only, not its arithmetic result. The
randomized machine differential covers selected PADDD/PADDQ/PADDUSB/PAND,
PCMPGTD, PMULHW, PMADDWD, PMULUDQ and PSADBW cases; that is not per-form
directed proof.

The new wrapping-add/sub table test covers `VPADDB/W/D/Q` (`66.0F.WIG
FC/FD/FE/D4 /r`) and `VPSUBB/W/D/Q` (`F8/F9/FA/FB /r`). In each form
ModRM.reg is destination, VEX.vvvv is src1, and ModRM.r/m is src2. L=0 is
AVX-owned; the valid L=1 forms are AVX2-owned. W=0 and W=1 are exercised.
An independent byte oracle checks modulo-2^n addition/subtraction with carry
and borrow edges at each lane width, destination aliases, unaligned exact
m128/m256 reads, page-crossing source faults without state commit, L=0 upper
zeroing and unchanged RFLAGS/MXCSR. Reproduce with:

```sh
cargo test -p od-isa --test turbo_avx a7_2d_vex_sse2_wrapping_add_sub_forms_decode_execute_and_fault_atomically --offline
```

Wrapping and saturation add/sub forms now have separate directed tables. The
saturation vectors include positive and negative overflow for signed add/sub,
unsigned add overflow, and unsigned subtract underflow. Multiply, SAD and
remaining shifts/logical/min-max rows stay partial until their own
operation-specific edge matrices are recorded. Wrong-pp classification remains
unresolved for those rows and is not inferred from valid-form tests.


## A7.2d saturating SSE2 arithmetic coverage checkpoint (2026-12-20)

The bounded saturation slice covers signed add (`VPADDSB/W`, opcodes EC/ED),
unsigned add (`VPADDUSB/USW`, DC/DD), signed subtract (`VPSUBSB/W`, E8/E9),
and unsigned subtract (`VPSUBUSB/USW`, D8/D9). Intel SDM rev. 090 lists each
as `VEX.128.66.0F.WIG /r` for AVX and `VEX.256.66.0F.WIG /r` for AVX2;
ModRM.reg is destination, VEX.vvvv is src1, and ModRM.r/m is src2 or m128/m256.
Signed operations clamp to the signed element range, unsigned addition clamps
to the unsigned maximum, and unsigned subtraction clamps at zero. W is ignored;
VEX.128 zeros YMM upper state.

The table-driven test covers all eight exact opcodes at both widths and W=0/1,
with distinct signed and unsigned clamp endpoints, source aliases, unaligned
exact-width reads, page-crossing faults without destination/RIP commit, upper
zeroing and unchanged RFLAGS/MXCSR. Reproduce with:

```sh
cargo test -p od-isa --test turbo_avx a7_2d_vex_sse2_saturating_add_sub_forms_decode_execute_and_fault_atomically --offline
```

The same patch adds an early decoder guard for map 0F opcode 60: only pp=66 is
valid for VEX `VPUNPCKLBW`; pp=00 would denote a legacy MMX form that cannot be
encoded with VEX. Tests confirm pp=00/F3/F2 produce #UD without guest data
reads or architectural state changes. Other unresolved wrong-pp classifications
remain separate and fail-closed.

Source: Intel SDM rev. 090, `VPADDSB/W`, `VPADDUSB/USW`, `VPSUBSB/W`,
`VPSUBUSB/USW` entries in the [official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1494); opcode 60 invalid-pp rule follows Vol. 2A §§2.3.6.3 and 2.3.7.


## A7.2d unsigned SSE2 average coverage checkpoint (2026-12-20)

The test `a7_2d_vex_unsigned_averages_decode_execute_and_fault_atomically`
covers `VPAVGB` (`66.0F.WIG E0 /r`) and `VPAVGW` (`66.0F.WIG E3 /r`). The
Intel SDM rev. 090 lists VEX.128 XMM/XMM-or-m128 forms as AVX and VEX.256
YMM/YMM-or-m256 forms as AVX2. ModRM.reg is destination, VEX.vvvv is src1,
and ModRM.r/m is src2. Each unsigned byte or word lane computes
`(src1 + src2 + 1) >> 1`, so odd sums round upward. W is ignored and VEX.128
zeros the upper YMM half.

The directed matrix exercises both opcodes at L=0/1 and W=0/1, including
zero, odd-sum rounding, maximum values, both destination aliases, exact
unaligned memory widths, page-crossing fault atomicity, unchanged flags and
MXCSR. Reproduce with:

```sh
cargo test -p od-isa --test turbo_avx a7_2d_vex_unsigned_averages_decode_execute_and_fault_atomically --offline
```

Source: Intel SDM rev. 090, `VPAVGB`/`VPAVGW` entries in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1514).


## A7.2e kernel-first static inventory (2026-12-20)

### Artifact and dispatch boundary

The local Geekbench ELF used for this inventory is
`work/debian-bench/geekbench/geekbench_x86_64`, SHA-256
`b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.
Graphify has no symbol node for the foreign ELF, so Graphify was used
to locate the project-side report and AVX tests, then `nm`/`objdump` supplied
the bounded binary evidence below.

The relevant path is `convolution_2d_prepare`
(`0x4f6390`, size `0x1247`) → feature selection →
`AVXVNNI_WeightsHandler::execute_gemmlp_on_weights`
(`0x4fbd00`, size `0x39a`) → `gemmNT_lowp_avxvnni`
(`0x5445e0`, size `0x1775`). The handler directly calls the kernel at
`0x4fbf9c`. The preparation branch checks AMX INT8, AVX-512 VNNI, AVX-VNNI,
then AVX2 (`0x4f6e7c`, `0x4f6ecc`, `0x4f6f1c`, `0x4f6f69` respectively); a
true AVX-VNNI check constructs the handler, while false falls through to AVX2.
No separate hot numeric helper callee was found in the kernel body. Reachable
allocation/copy/cleanup and error paths call the usual allocator, memory and
exception runtime functions; those are not additional SIMD kernels.

The ELF's `CPUFeatures::get_avxvnni()` is at `0x5e85e0` (size `0x39`). It
first calls `xcr0_bitcheck(0x6)` at `0x5e85e6`, then checks the maximum basic
leaf at `0x5e85f3` and CPUID(7,1).EAX[4] at `0x5e8607`. The helper at
`0x61a0c0` checks CPUID.1:ECX.OSXSAVE[27] before XGETBV and requires XCR0 mask
`0x6`. The predicate does not check CPUID(7,0).EBX[5] (AVX2). Thus this
handler predicate can select a body that contains AVX2 instructions without
first requiring the AVX2 feature bit. The repository's guest profile must
remain fail-closed until
the complete advertised AVX2 and VNNI contracts are truthful; this static
finding is not authorization to change either bit.

### YMM forms present in the selected kernel

The table records unique YMM VEX instruction forms present in the kernel's
disassembly. `WIG` means both W values are accepted; `W0` means W=1 is not a
valid form. Vector-vector forms also accept the listed ModRM.r/m memory form
where the SDM specifies it; memory rows call out narrower scalar/widening
operands. “Static only” means the ELF contains the form, not that a workload
counter proved the instruction retired on the completed guest path.

| Mnemonic | VEX form / opcode | Owner | Static operand facts | Existing directed evidence / gap |
| --- | --- | --- | --- | --- |
| `VMOVDQU` | VEX.256.F3.0F.WIG `6F/7F /r` | AVX | YMM load/store, memory width 32B | AVX move tests exist; this target's dynamic retirement is not isolated. |
| `VSHUFPS` | VEX.256.0F.WIG `C6 /r ib` | AVX | two YMM sources, 32B r/m | The named `a7_2c_vshufps_vshufpd_exhaust_immediates_and_memory_contract` directly tests all immediates at both widths and exact memory/fault behavior; target retirement remains unobserved. |
| `VEXTRACTI128` | VEX.256.66.0F3A.W0 `39 /r ib` | AVX2 | ModRM.reg is YMM source; ModRM.r/m is XMM or m128 destination; imm[0] selects half and high bits are ignored | `a7_2e_vextracti128_decodes_selects_and_stores_exactly` covers all 256 immediates, extended R/B registers, aliasing, upper-zero, exact unaligned write-only m128, store fault, and invalid pp/L/W/vvvv. Static target presence still lacks per-opcode retirement proof. |
| `VINSERTI128` | VEX.256.66.0F3A.W0 `38 /r ib` | AVX2 | L=1 only; ModRM.reg=YMM destination, vvvv=YMM merge source, ModRM.r/m=XMM or exact m128; imm[0] selects replaced half and imm[7:1] are ignored | `a7_2e_vinserti128_memory_selector_and_fault_contract` sweeps all 256 immediates, checks source/destination aliases and extended R/B registers, exact unaligned m128 read/no guest write, second-half #PF no-commit, and L/W/pp/XCR0 no-read gates. Target retirement remains unobserved. |
| `VPADDD` | VEX.256.66.0F.WIG `FE /r` | AVX2 | YMM/YMM-or-m256, wrapping dword add | New directed wrapping table covers L=1 for all widths. |
| `VPADDQ` | VEX.256.66.0F.WIG `D4 /r` | AVX2 | YMM/YMM-or-m256, wrapping qword add | Directed wrapping table covers L=1. |
| `VPSUBD` | VEX.256.66.0F.WIG `FA /r` | AVX2 | YMM/YMM-or-m256, wrapping dword subtract | Directed wrapping table covers L=1. |
| `VPAND` | VEX.256.66.0F.WIG `DB /r` | AVX2 | L=1; dst=ModRM.reg, src1=vvvv, src2=ModRM.r/m YMM/m256; pp=66, WIG | `a7_2e_vex256_integer_logicals_cover_order_aliases_and_exact_memory`: register and unaligned m256 source, high half, aliases, W=0/1, flags/MXCSR unchanged, exact two-half read trace, second-half #PF no-commit, wrong pp and missing XCR0 no-read. |
| `VPANDN` | VEX.256.66.0F.WIG `DF /r` | AVX2 | Same fields; `~src1 & src2` | Same test uses asymmetric operands to pin ANDN source order. `vvvv` is a live src1 field for all three forms; there is no invalid/reserved-vvvv encoding. |
| `VPXOR` | VEX.256.66.0F.WIG `EF /r` | AVX2 | Same fields | Same test includes extended YMM8–10 register indices and confirms both YMM halves. |
| `VPCMPEQD` | VEX.256.66.0F.WIG `76 /r` | AVX2 | YMM/YMM-or-m256, all-ones/zero dword lanes | Directed compare batch covers `PCMPEQB/W/D` and `PCMPGTB/W/D` at L=0/1. |
| `VPCMPGTD` | VEX.256.66.0F.WIG `66 /r` | AVX2 | YMM/YMM-or-m256, signed dword compare | Directed compare batch covers both widths and signed edge cases. |
| `VPBROADCASTD` | VEX.256.66.0F38.W0 `58 /r` | AVX2 | broadcast XMM or m32 scalar to YMM | Existing cross-form test covers L=1 XMM-register source; `a7_2e_vpbroadcastd_m32_reads_exactly_and_rejects_bad_forms` covers unaligned exact m32 reads at L=0/1, lane replication, fault atomicity, XCR0 and invalid-field no-access. Static target presence still lacks per-opcode retirement proof. |
| `VPBROADCASTQ` | VEX.256.66.0F38.W0 `59 /r` | AVX2 | broadcast XMM or m64 scalar to YMM | `vex_pbroadcastq_register_and_memory_forms` covers 128/256 register and m64 forms; no kernel-retirement evidence. |
| `VPDPBUSDS` | VEX.128/256.66.0F38.W0 `51 /r` | AVX-VNNI | ModRM.reg is the dword accumulator/destination; vvvv is unsigned-byte src1; r/m is signed-byte src2 (XMM/YMM or m128/m256). Four byte products are added to each accumulator and signed-saturated; W=1 and non-66 pp are #UD. | `vex256_vpdpbusds_saturates_dword_accumulators_and_obeys_xcr0` covers YMM register arithmetic. `vex_vpdpbusds_128_256_memory_forms_saturate_atomically` covers XMM/YMM m128/m256 exact reads, asymmetric source roles, saturation at both signed dword endpoints, dst=src1 alias, R/X/B extensions, second-chunk #PF no-commit, invalid map/pp/W no-read, and XCR0 no-read. Runtime handler/retirement evidence remains open. |
| `VPERM2I128` | VEX.256.66.0F3A.W0 `46 /r ib` | AVX2 | ModRM.reg=YMM destination, vvvv=src1 YMM, ModRM.r/m=src2 YMM/m256; imm[1:0]/[5:4] select each half and imm[3]/[7] zero the corresponding half | `a7_2e_vperm2i128_exhausts_selectors_memory_width_and_faults_atomically` covers all 256 immediates, vvvv and r/m aliases, extended R/B registers, exact unaligned two-chunk m256 reads, second-chunk #PF no-commit, and L/W/pp/XCR0 no-read gates. Target retirement remains unobserved. |
| `VPMOVSXBD` | VEX.128/256.66.0F38.WIG `21 /r` | AVX for L=0; AVX2 for L=1 | XMM/m32→4 dwords at L=0; XMM/m64→8 dwords at L=1 | `avx2_memory_widen_reads_exact_source_before_commit_and_rejects_reserved_encodings` now checks exact unaligned 4/8-byte reads, eight-lane sign extension, WIG, alias/high R/B register forms, second-half m64 #PF no-commit, reserved-vvvv #UD no-read, and missing-XCR0 #UD no-read. |
| `VPMOVSXDQ` | VEX.256.66.0F38.WIG `25 /r` | AVX2 | XMM or m128 source; sign-extend exactly 4 dwords to 4 qwords | `a7_2e_vpmovsxdq_ymm_m128_reads_exactly_and_faults_before_commit` covers W=0/1, unaligned exact-16-byte m128 reads, four input dwords including INT32_MIN/MAX, XMM alias and extended R/B register forms, second-half #PF no-commit, reserved-vvvv #UD before data access, and missing-XCR0 #UD before data access. |
| `VPMULDQ` | VEX.128/256.66.0F38.WIG `28 /r` | AVX for L=0; AVX2 for L=1 | signed dword products from even lanes only; L0 emits two qwords, L1 emits four | `a7_2e_vpmulld_pmuldq_cover_l1_memory_faults_aliases_and_fields` covers L0/L1 m128/m256, W=0/1, even-lane signed extrema, exact chunk reads, second-chunk #PF no-commit, both destination aliases, high R/B registers, X-extended SIB index, wrong pp and XCR0 no-read. |
| `VPMULLD` | VEX.128/256.66.0F38.WIG `40 /r` | AVX for L=0; AVX2 for L=1 | low 32 bits of each dword product modulo 2^32 | `a7_2e_vpmulld_pmuldq_cover_l1_memory_faults_aliases_and_fields` covers L0/L1 m128/m256, W=0/1, signed-boundary bit patterns, exact chunk reads, second-chunk #PF no-commit, both destination aliases, high R/B registers, X-extended SIB index, wrong pp and XCR0 no-read. |
| `VPSLLVD` | VEX.128/256.66.0F38.W0 `47 /r` | AVX2 | destination=ModRM.reg, data=vvvv, per-dword counts from XMM/m128 or YMM/m256; counts ≥32 produce zero | `a7_2e_vpsllvd_reads_exact_count_width_and_faults_atomically` covers exact unaligned 16/32-byte reads, second-half m256 #PF no-commit, aliases/high registers, lane counts 31/32/33, flags/MXCSR, and XCR0. W1 is the valid VPSLLVQ sibling and remains Unsupported; non-66 pp is Invalid/#UD before data access. |
| `VPSRAD` | VEX.128/256.66.0F.WIG `72 /4 ib` | AVX for L=0; AVX2 for L=1 | NDD; vvvv is destination, ModRM.reg is `/4`, ModRM.r/m is a register source; unsigned imm8 counts ≥32 sign-fill each dword | `a7_2e_vpsrld_vpsrad_immediate_widths_counts_and_encoding` checks L0/L1, W=0/1, counts 0/1/31/32/33/63/255, negative/positive lanes, alias/high-register coverage, flags/MXCSR, and malformed fields including memory-form #UD/no-read. |
| `VPSRLD` | VEX.128/256.66.0F.WIG `72 /2 ib` | AVX for L=0; AVX2 for L=1 | NDD; vvvv is destination, ModRM.reg is `/2`, ModRM.r/m is a register source; unsigned imm8 counts ≥32 zero each dword | Same directed test checks logical shifts and the register-only encoding contract. |
| `VPSRLQ` | VEX.NDD.256.66.0F.WIG `73 /2 ib` | AVX2 | L=1; vvvv=destination, ModRM.reg fixed /2, ModRM.r/m=YMM source register only; counts ≥64 produce zero. L=0 is the AVX sibling; W is ignored. | `a7_2e_vpsrlq_immediate_width_counts_aliases_and_gates` covers both W values and widths, imm8 0/1/63/64/65/255, four distinct qword lanes, aliases and extended destination/source registers, flags/MXCSR, XCR0. The same test verifies pp, ModRM.mod and opcode-extension `#UD` before data access. Memory is not a valid source form. |
| `VPSRAVD` | VEX.256.66.0F38.W0 `46 /r` | AVX2 | ModRM.reg destination; VEX.vvvv signed dword data; r/m count vector or exact m256 | Static ELF emits only YMM forms at `0x54595b` and `0x545b3e`. The directed test covers both widths, per-lane counts including >=32 sign fill, aliases, exact unaligned m128/m256 reads, #PF no-commit, invalid W/pp no-access, and XCR0 gate. |

The same function also contains these XMM-width forms. Shared families are
listed separately here to make AVX versus AVX2 ownership explicit:

| XMM form | Encoding key | Owner | Operand form |
| --- | --- | --- | --- |
| `VPADDD` | `66.0F.WIG FE /r` | AVX | XMM/XMM-or-m128 wrapping dword add. |
| `VPBROADCASTD` | `66.0F38.W0 58 /r` | AVX2 | XMM register or m32 scalar source. |
| `VPSLLVD` | `66.0F38.W0 47 /r` | AVX2 | XMM data plus XMM/m128 counts. |
| `VPXOR` | `66.0F.WIG EF /r` | AVX | XMM/XMM-or-m128 bitwise XOR. |
| `VMOVD` | `66.0F.W0 6E/7E /r` | AVX | XMM↔r/m32 transfer; vvvv reserved. |
| `VMOVQ` | `66.0F.W1 6E/7E /r`; `66.0F.WIG D6 /r` | AVX | XMM↔r64 transfer; vvvv reserved for all forms; D6 stores XMM low qword to m64. |
| `VMOVDQA` | `66.0F.WIG 6F/7F /r` | AVX | XMM↔XMM/m128 aligned move. |
| `VPEXTRD` | `66.0F3A.W0 16 /r ib`; L=0 only | AVX | `VexPextrd` / `step_vex_pextrd`; XMM lane to r32/m32, reserved vvvv. `vpextrd_captured_register_form_selects_lane_and_zero_extends`, `vpextrd_memory_is_exact_write_and_fault_does_not_commit`, and `vpextrd_rejects_invalid_fields_and_gates_before_memory_write` cover captured bytes, all four selectors, zero-extension/high registers, exact unaligned m32 write, #PF no-commit, invalid L/pp/vvvv, W=1 sibling refusal and XCR0-before-write. |
| `VPINSRD` | `66.0F3A.W0 22 /r ib` | AVX | XMM merge source plus r32/m32; vvvv is source1. |
| `VPSHUFD` | `66.0F.WIG 70 /r ib` | AVX | XMM or m128 data plus immediate; vvvv reserved. |
| `VPACKSSWB` | `66.0F.WIG 63 /r` | AVX | XMM/XMM-or-m128 signed saturating pack. |
| `VPACKSSDW` | `66.0F.WIG 6B /r` | AVX | XMM/XMM-or-m128 signed saturating pack. |

This table intentionally excludes XMM forms from the YMM count above. `VPINSRD`
has its own directed AVX test. The current target-oriented tests directly
exercise VPADDD/VPSHUFD and several AVX2 forms; they do not establish that all
of these helper forms retired on the selected guest branch.

### Feature sibling boundary and triage

The target contains `VPDPBUSDS` (opcode 51), not `VPDPBUSD` (opcode 50).
Opcode 50 is a separate sibling contract; opcodes 52/53 are the separate
word-dot-product `VPDPWSSD/VPDPWSSDS` forms. Newer byte-dot-product forms
also have their own feature assignments. Keep each exact pp/opcode and
feature-owner pair separate instead of assigning a feature from mnemonic
similarity.
For A7.3 the advertised AVX2 bit must cover the full AVX2-owned surface, not
just the rows above, and AVX-VNNI must cover its complete feature-owned opcode
surface. The handler's missing AVX2 predicate makes this especially important.

### Remaining evidence and contract closure triage

This table describes the original inventory. For changes to the AVX2-only
families, see [the 26 December follow-up](#a72e-20261226).

The kernel table above separates direct instruction semantics from static ELF
presence. This table records the remaining gaps without treating missing
retirement data as a semantic defect.

| Scope / forms | Owner and current local evidence | Remaining gap | Next closure action |
| --- | --- | --- | --- |
| Kernel `VPMULDQ` (`VEX.128/256.66.0F38.WIG 28 /r`) | L0 is AVX; L1 is AVX2. Direct L0/L1 register/memory results, even-lane signed products, WIG, aliases, extended registers, exact reads and source-fault no-commit evidence are present | Runtime handler selection/retirement is unobserved | Keep runtime proof separate from interpreter contract coverage. |
| Kernel `VPMULLD` (`VEX.128/256.66.0F38.WIG 40 /r`) | L0 is AVX; L1 is AVX2. Direct L0/L1 register/memory results, low-product modulo semantics, WIG, aliases, extended registers, exact reads and source-fault no-commit evidence are present | Runtime handler selection/retirement is unobserved | Keep runtime proof separate from interpreter contract coverage. |
| Kernel `VPDPBUSDS` (`VEX.128/256.66.0F38.W0 51 /r`) | AVX-VNNI; direct register arithmetic, XCR0, exact m128/m256 source reads, saturation, alias, extended R/X/B, malformed map/pp/W no-read and source-fault no-commit tests are present | Runtime handler selection/retirement is unobserved; opcodes 50 and 52/53 still need independent contracts under the shared AVX-VNNI owner | Keep runtime proof separate; close opcodes 50, 52 and 53 independently. |
| Other static target forms | AVX base or AVX2 according to the kernel table; the remaining rows have direct evidence recorded there, including cross-lane and shift slices | No row has target-specific opcode retirement or handler-selection evidence | After truthful feature contracts are complete, collect controlled guest branch/retirement evidence for the selected handler and exact workload. |
| AVX-base static dependencies `VMOVDQU` and `VSHUFPS` | AVX; general interpreter tests exist | Target-specific retirement is unobserved; the wider advertised AVX-base contract is not yet certified | Finish Tables 14-1–14-7 and CPUID.1 AVX/XSAVE/OSXSAVE/XCR0 closure before any extension-bit proposal. |
| Table 14-18 SSE2 promotions: `PMINUB`, `PMAXUB`, `PMINSW`, `PMAXSW`, `PAND`, `PANDN`, `POR`, `PXOR`, `PSRAW/D`, `PSLLW/D/Q`, `PSRLW/D/Q`, `PMULHUW`, `PMULHW`, `PMULLW`, `PMULUDQ`, `PMADDWD`, `PSADBW`, `PSHUFD`, `PSHUFHW`, `PSHUFLW` | AVX for L=0; AVX2 for L=1; shared `Sse2IntKind`/VEX step route for a subset | Several related forms have direct slices, but the family row remains partial and the shared route/randomized differential corpus is not per-form proof of each L=1 memory/edge contract | Reconcile each listed mnemonic's opcode/prefix/W/L/vvvv, source and memory widths, faults, and directed AVX2 evidence; classify unsupported legal siblings explicitly. |
| Table 14-18 SSSE3/SSE4.1 promotions: `PHADDW/SW/D`, `PHSUBW/SW/D`, `PMADDUBSW`, `PALIGNR`, `PSHUFB`, `PMULHRSW`, `PSIGNB/W/D`, `PABSB/W/D`, `MPSADBW`, `PBLENDVB/W` | AVX for L=0; AVX2 for valid L=1 siblings, per exact row | VPHADDW/D/SW, VPHSUBW/D/SW, VPSHUFB, VPALIGNR, PMADDUBSW, PSIGNB/W/D, VPABSB/W/D, VPBLENDW and VPBLENDVB L1 routes have direct lane, alias, memory/fault, malformed-field and XCR0 tests. PABS, including the previously uncovered L0 VPABSW, is exercised by `a7_2e_vpabs_byte_word_dword_widths_memory_and_gates`. VPBLENDVB's selected YMM mask halves are independently exercised by `a7_2e_vpblendvb_vex256_uses_selected_ymm_mask_with_memory_and_gates`; related test anchors are the named `a7_2e_vphadd_*`, `a7_2e_vphsub_*`, `a7_2e_vpshufb_*`, `a7_2e_vpalignr_*`, `a7_2e_vpmaddubsw_*`, `a7_2e_vpsign_*` and VPBLENDW tests | Other listed rows remain independently partial or unverified; keep per-form L1 closure open for those without the named direct evidence. |
| Table 14-18 SSE4.1 pack: `PACKUSDW` | AVX for L=0; valid AVX2 promotion for L=1 | VEX.128 direct semantics and VEX.256 lane-local saturation/order, alias, memory and gate tests are present in the named `a7_2d_*` and `a7_2e_*` tests | L0 and L1 result and operand-fault evidence is present; no runtime retirement or performance claim. |
| Table 14-18 SSE4.1 compare/min-max: `PMINSB/SD/UW/UD`, `PMAXSB/SD/UW/UD`, `PCMPGTQ`, plus `PCMPEQQ` | AVX for L=0; AVX2 for valid L=1 siblings | VEX.128 and VEX.256 min/max routes/tests exist; VEX.256 qword compare routes and directed tests are covered by `a7_2e_vex256_qword_compares_cover_signed_lanes_memory_aliases_and_gates` | Compare result, alias, exact m256, #PF and gate evidence is present for both valid widths; dynamic retirement remains separate. |
| Table 14-18 widening: `PMOVSXBW/BD/BQ/WD/WQ/DQ` and `PMOVZXBW/BD/BQ/WD/WQ/DQ` | AVX for L=0; AVX2 for each legal L=1 promotion | BW L1 route and direct sign/zero, 16-byte source, alias/high-register, #PF and XCR0 tests are covered by `a7_2e_vex256_pmovsxzx_bw_extend_m128_with_aliases_faults_and_gates`; the shared L0 m64 memory path also checks CPL3 #AC/no-read and AC-clear exact-width success in `a7_2d_pmovsxzx_bw_l0_alignment_check_faults_before_m64_read`. Other L1 source widths remain per-form questions. | Reconcile every source/destination element-width pair, including each AVX2 L1 narrower source width, against direct register/memory tests. |
| Table 14-18 non-temporal move promotion: VEX.256 `VMOVNTDQA ymm,m256` | AVX2; VEX.128 sibling is AVX-owned | `VexMove128`; `vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit` covers the aligned m256 read, second-lane fault, reserved-vvvv rejection and XCR0 gate | Direct interpreter coverage exists; keep its AVX2 ownership separate from the VEX.128 AVX base form. |
| Tables 14-19/14-20 AVX2-only: `VPMASKMOVD/Q`, `VGATHER*`/`VPGATHER*`, `VPERMQ`, `VPBLENDD`, `VPSLLVQ`, `VPSRLVD/Q`; partial broadcast/permute groups | AVX2 plus AVX/XCR0 prerequisites | Reported missing routes include VPMASKMOVD/Q, gathers, VPERMQ and VPBLENDD; remaining qword/variable shifts and B/W broadcasts or permutation variants are partial or absent. Masked moves suppress inactive-element accesses under their own contract; gathers have a separate restart contract with destination/mask partial-state updates | Enumerate exact forms; add masked-move element-suppression tests separately from gather restart/partial destination+mask tests. |
| AVX-VNNI dot-product forms | Kernel uses opcode 51; VEX opcodes 50–53 all belong to AVX-VNNI `CPUID.07H:1:EAX[4]`, plus AVX/XCR0 prerequisites | Four VEX opcode contracts/routes are audited independently; VEX-to-EVEX route concerns remain for 52/53. AVX-VNNI-INT8/INT16 forms have distinct feature owners | Close VEX opcodes 50–53 under the shared AVX-VNNI owner; keep newer INT8/INT16 forms separate and do not infer ownership from mnemonic similarity. |
| Runtime retirement / dispatch | Static ELF and interpreter tests document available forms, not execution on the guest path | The bounded Geekbench guest run has no per-opcode retirement or handler-selection trace; it cannot establish which handler branch or static forms executed | Keep runtime proof pending a controlled run with a truthful candidate profile and explicit branch/retirement evidence. |

The AVX2 and AVX-VNNI guest feature bits remain clear. This is a
coverage/status record only: it changes no profile bits, makes no performance
claim, and does not convert static instruction presence into runtime evidence.

Evidence commands: `shasum -a 256 work/debian-bench/geekbench/geekbench_x86_64`,
`nm -S -C work/debian-bench/geekbench/geekbench_x86_64`, and
`objdump -d -M intel work/debian-bench/geekbench/geekbench_x86_64`. Graphify
query for the foreign ELF symbol returned no symbol node; code discovery was
limited to project-side test/report nodes before inspecting this saved binary.

### Table-scope audit summary (read-only, 2026-12-20)

The row counts below are worksheet row groups, not mnemonic counts. They make
the present audit boundary explicit; the exact forms and encoding contracts
remain in the cited worksheet sections above. “Direct evidence” means named
real-byte decode/step tests, not legacy SSE tests or randomized Turbo parity.

| SDM table / worksheet row groups | Current decoder and step owners | Direct evidence anchors | Remaining closure category |
| --- | --- | --- | --- |
| 14-1 / 21 groups (L83) | `decode_vex_after_first`; `VexMove128/Reg`, `VexMoveScalar`, `VexMovePartial/Store`, `VexSse3Duplicate`, `VexLogicPermute` | `turbo_avx.rs`: `vex_partial_moves_preserve_lanes_use_exact_width_and_zero_ymm_upper`, `vex_partial_move_fault_gate_and_invalid_forms_are_side_effect_free`, `vex_scalar_memory_moves_use_scalar_width_and_clear_upper_xmm_on_load`, `vex_fp_unpacks_decode_and_interleave_each_128_bit_lane`, `a7_2c_vmov_sldup_shdup_duplicate_dwords_by_128_bit_lane`, `a7_2c_vmovddup_uses_m64_for_l0_and_m256_for_l1` | Direct tests cover the staged scalar/partial/unpack, SLDUP/SHDUP and VMOVDDUP slices. Ordinary/aligned moves still lack complete per-form alignment and fault matrices. |
| 14-2 / 21 groups (L125, L152) | `VexFpArith`, `VexFpMisc`; `step_vex_fp` | Named conversion, ROUND, VCMP, COMI, packed/scalar reciprocal and arithmetic tests in `turbo_avx.rs` (worksheet rows cite each); `execute.rs` contains configured exception tests | Packed and scalar VRCP/Rsqrt now have direct coverage. VADDSUB and VDPPS routes remain open. VHADD/VHSUB now have direct VEX tests. Existing ADD/SUB/MUL/DIV/MIN/MAX coverage is selective; complete pp/width/MXCSR/NaN/memory contracts remain open. |
| 14-3 / 13 groups (L300) | `VexMove128/Reg`, `VexCross`, `VexLogicPermute`, `step_vex_cross` | `vex256_moves_and_logic`, immediate/variable VBLEND tests, `vex_vptest_*`, `vex_vtest*`, `vex_permute_oracle_cases`, `a7_2c_vmovmskps_pd_extract_lane_signs_for_both_widths_and_wig_values`, `vex_movntps_pd_store_width_alignment_fault_and_admission_contract`, `a7_2c_vshufps_vshufpd_exhaust_immediates_and_memory_contract` | VMOVMSKPS/PD have direct PS/PD × L0/L1 × WIG register evidence; VMOVNTPS/PD now route through `VexMove128` and have direct exact-width/fault/admission tests. VSHUFPS/PD now have exhaustive immediate and width tests plus memory/fault/field checks. VMOVDQA/DQU remain without complete per-form alignment/fault proof. VMOVNTDQ has direct L0/L1 and alignment tests in its named test row above. |
| 14-4/14-6 / 9 groups (L318) | `VexCross`, `step_vex_cross`; VMASKMOVPS/PD now have the VEX cross route | `vex_broadcastss_unaligned_memory_executes`, `vex_permute_oracle_cases`, `vex_cross_lane_forms`; `a7_2c_vmaskmov_ps_pd_load_store_matrix_is_sparse_and_lane_exact`, `a7_2c_vmaskmov_zero_and_inactive_page_lanes_do_not_access_memory`, `a7_2c_vmaskmov_active_faults_preserve_load_destination_and_store_offlanes`; `vex_pbroadcastq_register_and_memory_forms` is AVX2 evidence only | Masked PS/PD forms now have direct interpreter coverage for sparse accesses and faults. AVX memory broadcasts and permutation/cross-lane forms retain partial per-form gaps. |
| 14-5 / 17 groups (L343) | `Sse2IntKind`, `VexShiftImmKind`, `VexCrossKind`, `VexAvx2Kind`; `step_vex_sse2_int/shift_imm/cross/avx2` | Direct A7 tests cover PUNPCK/PACK, compares, wrapping and saturating add/sub, averages, qword compare, selected widening/multiply and shift forms | Other SSE2 multiply/SAD/min-max/shift rows are partial; several SSSE3/SSE4.1 routes are VEX.128-only or lack direct proof. Every legal VEX.256 sibling must be checked separately as AVX2, not inferred from the VEX.128 test. |
| 14-7 / 19 groups (L383) | `Sse2IntKind`, `VexCrossKind`, `VexSse42String`; decoder `decode_vex_after_first` | `a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically`, string compare tests, `vpinsrd_*`, `a7_2c_vmaskmovdqu_*`, `a7_2d_vpblendvb_exhausts_mask_selector_and_ignored_nibble`, and `a7_2d_vpblendw_exhausts_imm8_and_uses_src1_src2_word_order` | Missing/unverified: VPINSRW, VPEXTRW/PS and VINSERTPS; VMOVD/Q direction/prefix coverage and MXCSR transfers need closure. VMASKMOVDQU and VBLENDVB/W now have named direct VEX tests. PACK/PUNPCK and string slices also have named direct evidence. |

Table 14-18 is a promotion/ownership reconciliation, not an additional copy of
the Table 14-5 or 14-7 form inventory (L568). Its current matrix separates
AVX-owned VEX.128 from AVX2-owned VEX.256 and marks valid L=1 siblings that are
still fail-closed. The remaining Table 14-18 gaps are grouped at L1206 onward:
SSE2 promotions without per-form L=1 evidence; SSSE3/SSE4.1 promotions whose
L=1 contracts are partial and per-form widening is incomplete. The SSE4.1
qword-compare and VPACKUSDW L=1 routes and direct semantic/fault tests are now
covered. None is
certified by an adjacent mnemonic or shared legacy handler.

The VNNI rows at L643 have distinct owners and must not be merged. Opcodes
50/51 `VPDPBUSD/VPDPBUSDS` are AVX-VNNI (`CPUID.07H:1:EAX[4]`); opcodes 52/53
`VPDPWSSD/VPDPWSSDS` have that same owner but currently decode into an
`Operation::Evex` variant and execute through `step_evex`, so their VEX
encoding, gate and semantics still need independent proof. The `F2/F3/NP`
byte-dot siblings at 50/51 belong to AVX-VNNI-INT8
(`CPUID.07H:1:EDX[4]`), while D2/D3 word-dot variants belong to AVX-VNNI-INT16
(`CPUID.07H:1:EDX[10]`). Those newer owners cannot be inferred from opcodes
50–53 or from AVX-VNNI coverage.

The cross-cutting state contract remains a separate gate: CPUID.1 XSAVE,
OSXSAVE and AVX, dynamic OSXSAVE reporting from CR4, and XCR0 SSE/YMM state
must be truthful before any extension bit is exposed. Static ELF presence and
interpreter tests provide no guest retirement or handler-selection evidence;
the runtime gap remains explicit in the triage table above.

## A7.2b packed VRCPPS/VRSQRTPS slice (2026-12-20)

This slice adds the packed AVX forms `VEX.128/256.0F.WIG 53 /r` (`VRCPPS`)
and `VEX.128/256.0F.WIG 52 /r` (`VRSQRTPS`). ModRM.reg is the destination,
ModRM.r/m is an XMM/YMM register or exact m128/m256 memory source, and
VEX.vvvv is reserved=1111b. Both widths are AVX-owned; VEX.128 zeroes the
destination's upper YMM half. The decoder maps these to `VexFpMisc` and
`step_vex_fp` reuses `sse_fp::reciprocal`.

`a7_2b_vex_reciprocal_packed_forms_decode_and_match_documented_bound` exercises
both opcodes at L=0/1 and W=0/1 with normal values and the SDM relative-error
bound of 1.5·2^-12; it also checks EFLAGS/MXCSR preservation and VEX.128 upper
zeroing. `a7_2b_vex_reciprocal_packed_special_values_are_flagless` covers signed
zero/infinity, denormals, quiet/signaling NaNs, and the helper's documented tiny
reciprocal flush policy. `a7_2b_vex_reciprocal_packed_memory_width_fault_and_admission`
checks unaligned exact-width reads (two 16-byte lane reads for m256), second-lane
#PF with no state commit, invalid pp/vvvv before data access, and XCR0 gating.
This test uses a deterministic reference with the documented error tolerance;
it does not claim bit equality with Intel's approximation table. The VEX fixtures
use MXCSR.RC=00; RC independence is covered
by the shared helper and legacy `s2_37_cvt_rcp::reciprocal_normals_meet_the_sdm_error_bound`,
not by a VEX four-mode matrix. CPUID and Turbo templates are unchanged.

## A7.2b scalar VRCPSS/VRSQRTSS slice (2026-12-21)

This slice adds `VEX.LIG.F3.0F.WIG 53 /r` (`VRCPSS`) and `52 /r`
(`VRSQRTSS`). L=0 and L=1 decode to the same scalar operation; W is ignored.
ModRM.reg is the destination, VEX.vvvv is the live merge source, and
ModRM.r/m is an XMM register or exactly m32. The scalar result replaces only
the low dword, preserves destination bits 127:32 from vvvv, and zeros the upper
YMM half. The decoder records a 128-bit scalar state write for either L bit,
so both forms require the modeled XCR0 SSE+YMM state before a memory read.

The new `a7_2b_vex_reciprocal_scalar_*` tests cover L=0/1 and W=0/1, merge
lanes, destination/source aliasing, extended XMM registers, exact unaligned m32
reads and #PF no-commit, malformed pp/map and XCR0 no-read, signed zero/infinity,
denormal, negative rsqrt indefinite, NaN, and unchanged EFLAGS/MXCSR. Normal
values use the same documented `1.5 * 2^-12` relative-error bound as the packed
forms. The shared helper remains a deterministic reference rather than a claim
of bit equality with Intel's approximation table. Source: Intel SDM rev. 090
Vol. 2B `VRCPSS` and `VRSQRTSS` entries in the [official combined SDM, rev. 090](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates are unchanged.

## A7.2c VMOVMSKPS/PD slice (2026-12-20)

This slice adds the Table 14-3 `VMOVMSKPS` and `VMOVMSKPD` VEX forms. Both
use opcode `0F 50 /r`, are WIG, and accept L=0/1 under AVX. `VMOVMSKPS` uses
pp=00 and extracts four/eight dword sign bits; `VMOVMSKPD` uses pp=66 and
extracts two/four qword sign bits. ModRM.reg names the 32-bit GPR destination,
ModRM.r/m names an XMM/YMM register, and VEX.vvvv is reserved=1111b. The
executor zero-extends the mask into the GPR and leaves vector state, MXCSR and
RFLAGS unchanged.

The directed test covers PS/PD at both widths and both W values with different
sign patterns in the low and high 128-bit halves, REX-extended GPR and vector
registers, and state preservation. Invalid vvvv, F2/F3 pp and ModRM memory
forms decode as #UD; the memory-form step test confirms no guest data read or
state commit. Missing XCR0 is rejected before execution. The common public
OSXSAVE/CR4 gate remains covered by the A7.2b VEX gate test. Intel SDM rev. 090
lists these as `VEX.128/256.0F.WIG 50 /r` and
`VEX.128/256.66.0F.WIG 50 /r` (official
[combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf),
Vol. 2B, `MOVMSKPS`/`MOVMSKPD` entries). CPUID is unchanged; this is
interpreter correctness coverage, not AVX-profile certification or a
performance/retirement claim.

## A7.2c VMOVSLDUP/VMOVSHDUP slice (2026-12-21)

This slice adds `VMOVSLDUP` (`VEX.128/256.F3.0F.WIG 12 /r`) and `VMOVSHDUP`
(`VEX.128/256.F3.0F.WIG 16 /r`). ModRM.reg is the destination and ModRM.r/m is
an XMM/YMM register or an exact m128/m256 source. VEX.vvvv is reserved=1111b.
Each 128-bit lane is processed independently: SLDUP selects dwords
`[0,0,2,2]`, while SHDUP selects `[1,1,3,3]`. L=0 clears destination YMM-high;
the operations do not change MXCSR or RFLAGS. VMOVDDUP is covered in the
separate m64/m256 memory-width slice below.

`a7_2c_vmov_sldup_shdup_duplicate_dwords_by_128_bit_lane` checks both opcodes
at L=0/1 and W=0/1 with distinct values in each lane, source/destination
aliasing, and extended VEX.R/B registers. Its unaligned memory cases assert one
or two exact 16-byte reads. Page-crossing #PF cases preserve the complete state
and RIP, including a fault in L=1's second 16-byte chunk. Invalid pp and
reserved-vvvv encodings fault before data access; a valid L=1 encoding with
XCR0.YMM disabled also faults before reading its source. The wide reader checks
the complete 32-byte address range before reading either lane. Tests verify a
low canonical-hole #GP before any data read. A range crossing the upper u64
boundary remains the existing `MemoryOperand` diagnostic `AddressOverflow`
contract: it does not wrap and does not access memory; this slice does not
reclassify it as guest #GP/#SS. The implementation
does not change CPUID or Turbo templates. Encoding and lane behavior follow the
Intel SDM rev. 090 Vol. 2B `MOVSLDUP`/`MOVSHDUP` entries in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
The test invokes the bare `execute::step` path for the XCR0 gate; the
CPUID-profile runner is not a tracked AVX instruction-admission profile, so
this slice does not establish CPUID-runner admission or target retirement.
There is no broad wrong-map guard: map2/op16 and map3/op16 have distinct valid
VEX instructions, while these duplicate forms are specifically map1/F3.

## A7.2c VMOVDDUP (2026-12-21)

`VMOVDDUP` is `VEX.128/256.F2.0F.WIG 12 /r`. ModRM.reg is the XMM/YMM
destination and ModRM.r/m is an XMM/YMM register or memory source. VEX.vvvv is
reserved=1111b. For L=0 the memory operand is exactly m64; for L=1 it is
exactly m256. The low qword of each 128-bit lane is copied to both qword
positions. L=0 clears YMM-high. MXCSR and RFLAGS are unchanged.

`a7_2c_vmovddup_uses_m64_for_l0_and_m256_for_l1` checks both L values and WIG
values, register and unaligned memory sources, distinct lane data, aliases and
extended registers. Trace assertions prove the L=0 read is 8 bytes (including
an m64 ending at a page boundary) and L=1 reads 32 bytes in two chunks. Faults
in m64 or the second m256 chunk preserve destination and RIP. The L=0/m64 path
also raises #AC(0) without reading or committing state for an unaligned
operand at CPL3 with RFLAGS.AC set and CR0.AM modeled enabled (CR0 is absent
in this bare-step test); the AC-clear control performs its exact 8-byte read.
A reserved-vvvv encoding and a valid L=1 encoding without XCR0.YMM both fault
before a guest data read. Opcode 12 also has valid
NP/66/F3 neighbors for VMOVLPS, VMOVLPD, VMOVHLPS and VMOVSLDUP; this route
therefore does not add a wrong-pp guard.
The encoding follows the Intel SDM rev. 090 Vol. 2B `MOVDDUP` entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates are unchanged. This slice does not establish tracked
CPUID-runner admission, target retirement or performance.

## A7.2c VSHUFPS/VSHUFPD contract-closure tests (2026-12-21)

No new decoder or executor route was needed. `VSHUFPS` uses
`VEX.NDS.128/256.0F.WIG C6 /r ib`; `VSHUFPD` uses
`VEX.NDS.128/256.66.0F.WIG C6 /r ib`. ModRM.reg is destination, VEX.vvvv is
the live SRC1, and ModRM.r/m is SRC2 as XMM/YMM or exact m128/m256. Register
and memory r/m forms are both legal; vvvv is not reserved. PS immediate fields
select dwords independently per 128-bit lane; PD uses imm[1:0] for the low lane
and imm[3:2] for the high lane. Both widths and W0/W1 are accepted, L=0 clears
YMM-high, and the operations leave MXCSR/RFLAGS unchanged.

`a7_2c_vshufps_vshufpd_exhaust_immediates_and_memory_contract` exercises every
imm8 for both mnemonics, L0/L1 and W0/W1 with distinct inputs in each lane. It
also executes destination/source aliases and high VEX register indices, checks
unaligned exact m128/m256 read chunks and page-fault no-commit, and verifies
wrong F2/F3 pp, reserved map 0, and missing XCR0.YMM fail before source reads.
The shared logic-permute reader validates the full m256 range before either
chunk; low-canonical-hole #GP and upper-u64 `AddressOverflow` are both tested
without reads or state commit.
The relevant fault field is live `vvvv=SRC1`; there is no reserved-vvvv case
for these instructions. All ModRM register and memory modes are valid. The
contract follows the `VSHUFPS`/`VSHUFPD` entries in Intel SDM rev. 090 Vol. 2B
([official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf)).
CPUID and Turbo templates are unchanged; this test does not establish target
retirement or performance.

## Opt-in guest RIP hit diagnostic (2026-12-21)

The unified firmware runner accepts `--rip-hit-spec <json>` with its parallel
Turbo loop. The spec identifies an ELF64 x86-64 image by SHA-256, records an
explicit guest load bias and sidecar path, and carries at most 16 exact
instruction candidates (`elf_vaddr`, bytes, form tag, optional symbol). Here
`elf_vaddr` is the address in the ELF virtual-address coordinate described by
the executable `PT_LOAD.p_vaddr`; runtime guest RIP is `load_bias + elf_vaddr`.
Input validation checks ET_EXEC/ET_DYN bias rules, executable file-backed segment
membership, file bytes, canonical guest RIPs and output-path aliasing. Candidate
byte spans that cross a 4 KiB page are rejected because crossing blocks do not
retain this exact per-instruction metadata. Reset/reboot modes are also refused
because the sidecar currently has one create-new output path. At a runtime
candidate, the slow path checks the guest bytes and decoded length before
counting; a mismatch is reported instead of attributed to the requested form.

The sidecar records per-vCPU native-retired-prefix and one-instruction
general-step counts, candidate metadata, overflow and capture status. While
enabled, both direct block links and the inline lookup probe return control to
the host at each generated-block boundary, so one entry cannot span several
blocks before accounting. The native path increments only after a block
returns, from that block's contiguous retired prefix. The general-step path
counts only a result with exactly one retired instruction whose decoded length
and runtime bytes both match the candidate. The sidecar uses create-new and
rejects aliases with run inputs/outputs or the framebuffer directory. No-spec
execution creates no diagnostic runtime or candidate metadata. The mode is
diagnostic-only and its timings are not score data.

Tests: `rip_hit_spec_is_bounded_and_reports_per_vcpu_modes`,
`counts_only_candidates_in_the_retired_prefix_and_saturates`,
`opt_in_rip_hit_counts_only_retired_native_prefix_candidates`,
`rip_hit_diagnostic_disables_direct_and_inline_block_links`,
`opt_in_rip_hit_counts_vmovddup_general_step_retirement`,
`rip_hit_slow_step_rejects_a_truncated_candidate_prefix`, and runner tests
`rip_hit_spec_checks_hash_bias_elf_bytes_and_candidate_bound` and
`rip_hit_hex_parser_rejects_unicode_without_panicking`. The VMOVDDUP
case executes through the existing `OdX8664V2Windows` CPUID member, with
CR4.OSXSAVE and XCR0=0x6, and observes one general-step retirement. No firmware
benchmark was launched; the diagnostic supplies no Geekbench execution or
performance claim. AVX-VNNI remains outside this evidence until its separate
feature gate and handler are proven.

The build/runner diagnostic mode `geekbench-map` has also been added. It uses
the same firmware route, starts `/opt/geekbench/geekbench6 --cpu`, emits the
offset-zero executable `/proc/<pid>/maps` line for
`/opt/geekbench/geekbench_x86_64`, and terminates the process after a bounded
lookup. Build it into `work/debian-bench/out-geekbench-map` and pass that path
with `--artifacts-dir`; the regular `out/` image is not overwritten. For the
current payload, the offset-zero executable `PT_LOAD` has `p_vaddr=0`, so the
mapping start is the process load bias. ASLR remains active and this observed
bias is not reusable for a later run without checking that run's mapping. This
mode captures mapping data only; no VM or Geekbench process was launched for
this implementation, and it produces no score or performance evidence.
The safe build uses this separate output directory:

```sh
python3 tools/build/make_debian_bench.py --out work/debian-bench/out-geekbench-map
python3 tools/bench/debian_bench.py --artifacts-dir work/debian-bench/out-geekbench-map \
  --vcpus 4 --mode geekbench-map
```

This never rebuilds over the existing default artifact directory.

An opt-in `geekbench-rip-hit` wrapper mode now passes an exact `--rip-hit-spec`
through the same four-vCPU firmware/unified route. It uses the confirmed
`setarch --addr-no-randomize` launch, finds the exact target ELF process, and
checks its personality and `ELF_MAP` start address against the spec bias. It
launches Geekbench `--multi-core` inside an isolated network namespace and
stops only after the exact
`Multi-Core` → `Running Object Detection` → `Running Background Blur` sequence;
the earlier Single-Core marker is ignored. The namespace prevents upload even
if the marker is absent; namespace setup failure is fail-closed. The wrapper
default budget is `1e12`; the documented diagnostic command explicitly uses
`6e12` to allow more time for the Multi-Core boundary. That larger budget is
not guaranteed to stop before suite completion; network isolation prevents
upload either way. The report records whether the marker was reached and
whether this run's mapping matched the spec. No host timeout or
`--stop-on-sigterm` is used because the
latter conflicts with the Debian-required `--msr-unknown gp` runner mode.

The candidate spec is bounded to 15 exact fallback GEMM PCs (runner limit 16),
covering AVXVNNI/AVX2 predicate branches, row-major handler dispatch, virtual
handler and GEMM wrapper calls, and the six `gemmNT_lowp_naive` loop sites.
It excludes the two static Asset Compression DIVPS candidates, which are a
different call path and have no dynamic reachability evidence. The selected
ELF hash, no-ASLR load bias `0x555555400000`, exact bytes, spec construction
command, and one-run command are recorded in
[DEBIAN_BENCH.md](../testing/DEBIAN_BENCH.md). The wrapper and guest recipe have
unit coverage for exact spec forwarding, no host signal hook, bounded marker
stop, no-ASLR launch, and fresh sidecar output. A subsequent run with
the 15-point fallback spec was stopped after 14:44:22. The local
`geekbench-rip-hit-multicore-r3-20261221-140537/censored-run.json`
records no final COM1 output or hit counts. This provides no evidence
about either branch. The [16-point AVX-VNNI spec](#avx-vnni-dispatch-diagnostic)
targets the other branch.

<a id="a72e-20261226"></a>
## A7.2e. AVX2 interpreter additions and MOVBE (2026-12-26)

The baseline is `d6d50b5`. The decoder and interpreter changes are in
[long_decode.rs](../../crates/od-isa/src/long_decode.rs) and
[execute.rs](../../crates/od-isa/src/execute.rs).
The [AVX tests](../../crates/od-isa/tests/turbo_avx.rs) use instruction bytes,
register snapshots and traced guest memory. The encoding reference is the
[SDM baseline](#pinned-sources-and-feature-ownership), supplemented by the
[Intel instruction reference, 325383-080US](https://cdrdv2-public.intel.com/782156/325383-sdm-vol-2abcd.pdf).

| Forms | Scope of the general step |
| --- | --- |
| VPSRLVD/Q and VPSLLVQ | Map 0F38, pp=66, opcodes 45 and 47. W selects dwords or qwords. XMM and YMM counts come from a register or a full-width memory operand. Counts at least as large as the element width produce zero. |
| VPERMQ and VPBLENDD | Map 0F3A, pp=66. Opcode 00 W1 selects four qwords across the entire YMM with imm8. Opcode 02 W0 uses one immediate bit per dword in XMM or YMM. |
| VPBROADCASTB/W | Map 0F38, pp=66, W0, opcodes 78 and 79. Replicate the low byte or word from XMM or read precisely one or two bytes from memory. |
| VPMOVSX and VPMOVZX | Added the YMM forms of SXBQ, SXWD, SXWQ, ZXBD, ZXBQ, ZXWD, ZXWQ and ZXDQ. BQ consumes four bytes. BD and WQ consume eight bytes. WD and DQ consume sixteen bytes. |
| VPMULHRSW and VMPSADBW | The wide forms use the existing 128-bit integer operations on each half. VMPSADBW selects the low half with imm8[2:0] and the high half with imm8[5:3]. |
| VPMASKMOVD/Q | Map 0F38, pp=66, opcodes 8C and 8E. W selects 4 or 8 bytes per active element. The mask comes from vvvv. A masked-off element produces zero on load and leaves memory unchanged on store. A zero mask requires no operand access. |
| VBROADCASTI128 and VPBROADCASTD/Q | Reject W=1 on these VEX forms. VBROADCASTI128 requires L=1 and m128. The dword and qword forms accept an XMM register or exactly m32 or m64. See also [Intel SDM changes, broadcast table](https://cdrdv2-public.intel.com/835748/252046-sdm-change-document.pdf#page=1246). |
| MOVBE | Legacy 0F 38 F0 and F1 transfer 16, 32 or 64 bits between memory and a GPR with byte reversal. F2 still selects CRC32. The [MOVBE tests](../../crates/od-isa/tests/s2_56_movbe.rs) exercise loads and stores at CPL0 and CPL3. |

### Current coverage of the AVX2 tables

The 26 December review found decoder and general-step routes in all
instruction families in tables 14-18 through 14-20. These include the
promoted SSE2, SSSE3 and SSE4 integer instructions, all twelve widening
operations, broadcasts, integer lane insertion and extraction, permutations,
shifts, masked memory operations and all eight gather forms. Earlier rows
that describe missing routes record the state at the date of each review.

The review was by instruction family. A7.3 still requires the individual
encoding fields, invalid encodings, exact operand widths, fault behavior
and [addressing modes](../KNOWN_ISSUES.md#issue-904) to be checked. The
AVX prerequisites are a separate gate. Neither the presence of a decoder
route nor a Turbo test establishes which kernel an application chooses.

### Promoted integer forms

The [integer tests](../../crates/od-isa/tests/turbo_avx.rs) exercise VPOR
alongside VPAND, VPANDN and VPXOR. They check the byte results, source order,
aliases, memory accesses and upper-zero behavior. The VEX form of opcode EB
requires pp=66. A different pp now raises #UD before any operand read.

These matrices cover XMM and YMM forms from Table 14-18.

| Test | Register or memory contract |
| --- | --- |
| `a7_2e_promoted_sse2_integer_ymm_matches_sse2_lane_primitive` | VPMULHUW, VPMULHW, VPMULLW, VPMULUDQ, VPMADDWD, VPSADBW, VPMINUB, VPMAXUB, VPMINSW, VPMAXSW and VPSHUFD/HW/LW use separate 128-bit lanes. The test calculates results with scalar operations. Two pairs of signed −32768 inputs exercise VPMADDWD wrap to 0x80000000. |
| `a7_2e_promoted_sse2_variable_shifts_use_lane_local_scalar_counts` | VPSLLW/D/Q, VPSRLW/D/Q and VPSRAW/D use the low qword of one XMM or m128 count for both halves. Each form has independent expectations for 0, 1, width minus one, width, width plus one, 2^32 and 2^64−1. The test covers aliases, a nonzero upper count qword, a 16-byte read and a fault before commit. |

Two additional checks expand the first row.
`a7_2e_promoted_sse2_shuffles_cover_all_immediates_and_lengths`
exercises all 256 controls for VPSHUFD, VPSHUFHW and VPSHUFLW.
`a7_2e_promoted_sse2_integer_wig_and_high_register_aliases` checks both
W values in the decoded instruction, high registers, aliases, m128
and m256 for all 13 forms. An injected fault on the second read
of each m256 operand must preserve both halves of the destination.
Both halves start with sentinels distinct from the expected results.

### AVX element transfers

The [element tests](../../crates/od-isa/tests/turbo_avx_elements.rs) exercise
VEX.128 with pp=66 and imm8. The insert forms use vvvv for the merge source.
Extract forms require the reserved vvvv field and zero-extend narrow results
in a GPR. Unless specified otherwise, the XMM operand is in ModRM.reg.

| Form | Map and opcode | Operands and selection |
| --- | --- | --- |
| VPINSRB/W/D/Q | 0F3A 20, 0F C4, 0F3A 22 W0/W1 | Insert the low byte, word, dword or qword from the GPR or exact-width memory operand. Only the low bits of imm8 needed to index XMM select the lane. |
| VPEXTRB/W/D/Q | 0F3A 14, 15, 16 W0/W1 | Extract to the GPR or memory operand in r/m. Only opcode 16 uses W to select the width. |
| VPEXTRW | 0F C5 | Register only. ModRM.reg is the destination GPR and r/m is the XMM source. Both the short and extended VEX encodings are checked separately from 0F3A 15. |
| VINSERTPS | 0F3A 21 | Bits 7–6 select a register source lane and are ignored for m32. Bits 5–4 select the destination lane. Bits 3–0 zero the selected lanes after insertion. |
| VEXTRACTPS | 0F3A 17 | Copy the selected dword to a GPR or m32. No floating-point conversion occurs. |

### AVX scalar moves between XMM, GPR and memory

The [VMOVD/Q tests](../../crates/od-isa/tests/turbo_avx_movdq.rs) distinguish
the two register files even when the register numbers are equal. The
VEX.128 forms reserve vvvv. Writes to XMM clear the remainder of XMM and
the upper YMM half. A dword write to a GPR clears its high dword.

| Prefix and opcode | Direction |
| --- | --- |
| 66 0F 6E / 7E | W=0 transfers a dword and W=1 a qword. 6E loads XMM from a GPR or memory. 7E writes a GPR or memory from XMM. |
| F3 0F 7E | WIG. Load XMM from XMM or m64. |
| 66 0F D6 | WIG. Write the low qword of the ModRM.reg XMM to XMM or m64 in r/m. This direction was absent from the VEX integer dispatch. |

### Packed moves and page boundaries

The [packed move matrix](../../crates/od-isa/tests/turbo_avx_packed_moves.rs)
uses VEX.128 and VEX.256 with both W values, the reserved vvvv field,
extended register numbers, memory and register operands. Within each
opcode pair the first opcode writes ModRM.reg and the second writes r/m.

| Forms | Map 0F opcodes | Memory alignment |
| --- | --- | --- |
| VMOVUPS / VMOVUPD | NP / 66, 10 and 11 | Unaligned access permitted. F3 and F2 select the separate scalar moves. |
| VMOVAPS / VMOVAPD | NP / 66, 28 and 29 | 16 or 32 bytes according to L. A misaligned operand raises #GP. |
| VMOVDQU / VMOVDQA | F3 / 66, 6F and 7F | DQU permits unaligned access. DQA requires 16 or 32 bytes according to L. |

Previously an unaligned 256-bit store could issue its low half before
discovering that the high half was inaccessible. The general step now
submits one operand to the [paged adapter](../../crates/od-machine/src/paged_memory_adapter.rs).
The [RAM walk](../../crates/od-machine/src/page_walk.rs) retains the
translations for both spans before copying any operand data. It uses
the same page-generation checks for 16- and 32-byte writes.

The adapter tests use an unaligned address within a page and a write at
offset 0xff0 across two nonadjacent physical frames. With a supervisor-only
second page, a CPL3 write faults at the next page and the first page's
sentinel bytes survive. This checks the instruction's fault behavior in
paged RAM. It makes no guarantee of 32-byte atomic visibility to another
vCPU and does not model device-memory writes.

### Address-size override for vector logic

The [Intel rule for VEX prefix conflicts](https://intel.github.io/SDM/definition/Check_Extended_Prefix_Conflicts.html)
(checked 26 December 2026) permits segment and address-size overrides.
LOCK, REX, operand-size and repeat prefixes before VEX are invalid.
The pp field inside VEX is separate from a preceding legacy prefix.

In Long64 the 67 prefix selects a 32-bit effective address. The processor
truncates the starting offset once. A 32-byte operand starting at
0xfffffff0 continues at 0x1_00000000. Truncating the address of the upper
half separately would read the wrong page.

The [ISA tests](../../crates/od-isa/tests/turbo_avx.rs) cover this boundary
for `VexLogicPermute`, including the fault address for #PF and preservation
of the destination on failure. They also check extended SIB registers,
VSHUFPD and invalid prefix combinations. The [Turbo comparison](../../crates/od-machine/src/turbo/tests_stage4.rs)
requires VXORPS to match the general step with nonzero upper bits in
the base register and zero fallback steps in both Relaxed and TSO.

The next four groups, `VexSse3Duplicate`, `VexSsse3Int`,
`VexSse41Binary` and `VexAvx2`, use readers that already handle
the two halves as one address range. The ISA matrix exercises 67 with
VMOVSLDUP, VPSHUFB, VPMINSD, VPMOVSXBD and VPMULLD. It checks m32,
m128 and m256 accesses, XCR0 rejection before reading the operand and
the fault at 4 GiB for the second half of a 32-byte read. For each group
the tested YMM memory form takes one general step in both memory orders.
Other addressing restrictions are tracked in [ISSUE-904](../KNOWN_ISSUES.md#issue-904).

### Packed integer and floating-point loads at the address boundary

The [integer tests](../../crates/od-isa/tests/turbo_avx_addr32_int.rs)
distinguish a full-width VPADDD source from the 128-bit count operand
of a variable packed shift. In particular, VPSLLW with a YMM destination
and a memory count reads 16 bytes. VPADDD with a YMM destination reads
32. In both cases the start is truncated only once.

The [floating-point tests](../../crates/od-isa/tests/turbo_avx_addr32_fp.rs)
cover address-size override on arithmetic, floating-point dot products
and fused multiply-adds. Full YMM operands use one range check before
the two chunks are read. Conversions that widen m128 into YMM still
read 16 bytes. Narrowing a YMM source to XMM reads all 32. The test
compares the traced addresses with the expected addresses at 4 GiB,
including a fault in the second half and state rejection before access.

The immediate word shifts at VEX 0F 71 require a register source.
The [Intel SDM, VPSLLW entry](https://cdrdv2-public.intel.com/774492/325383-sdm-vol-2abcd.pdf#page=1172)
distinguishes the VEX register form with imm8 from the form that reads
a variable count. Previously the decoder allowed memory for 71 while
rejecting it for 72 and 73. The new test requires #UD before any data
read for `67 C5 ED 71 32 03`. The register form `67 C5 F9 71 F1 03`
still executes with no data access. A separate CPL3 case checks #AC
before an unaligned VMOVD data read with AC set and a 32-bit address.
The [Turbo generator](../../crates/od-machine/src/turbo/tests.rs)
now uses low and high registers for the immediate forms. It retains
all 40 combinations of shift kind, register group and vector length.
The existing mandatory-prefix check for 71–73 precedes ModRM decoding.
The negative tests exercise all three other pp values with an otherwise
valid register source. The redundant later check for 72 was removed.

### Address-size override for transfers and masked accesses

The [packed transfer tests](../../crates/od-isa/tests/turbo_avx_packed_moves.rs)
cover VMOVUPS across 4 GiB and across a second page at 0x3000.
Both faults leave the entire YMM destination unchanged. They also
check a 32-byte store, #GP for a misaligned aligned move and #UD for
a disabled YMM state. The [scalar and partial transfer tests](../../crates/od-isa/tests/turbo_avx_movdq.rs)
exercise 4-byte VMOVSS, 8-byte VMOVSD and the 8-byte VMOVLPS forms in
both directions. The operand starts at the low 32 bits of the effective
offset, independently of the high bits of the base register.

The [masked memory cases](../../crates/od-isa/tests/turbo_avx_addr32_mask.rs)
exercise VMASKMOVPS/PD and VPMASKMOVD/Q on XMM and YMM, in both
directions. The decoder previously refused these forms with 67.
Recomputing the effective offset per element would have wrapped
the high half of a vector starting at 0xfffffff0 to zero. The executor
now resolves the offset at the first active element, applies the
address-size mask once, then checks each active element separately.
It keeps the original base register and segment for exception delivery.
A zero mask needs no data access. A fault in an active load leaves
the destination and RIP unchanged. A store can have written earlier
active elements by the time another element faults.

Two 64-bit address tests check a lane starting at address zero after
wraparound and a noncanonical RSP reference that must raise #SS.
The [address helper test](../../crates/od-isa/src/long_decode.rs)
uses distinct DS and SS bases in compatibility mode. With the same
precomputed offset of 0x30, EAX gives 0x1030 and EBP and ESP give
0x2030. This checks the segment selection in the range helper only.
The test does not run compatibility-mode vector instructions.
The [Turbo test](../../crates/od-machine/src/turbo/tests_stage4.rs)
checks a masked dword load with alternating active elements in low
RAM in both Relaxed and TSO. It uses the general step. The 4 GiB
boundary cases run in the interpreter with a traced memory backend.

### Segment overrides on broadcasts

The [ISA address tests](../../crates/od-isa/tests/turbo_avx.rs) exercise
VBROADCASTSS m32, VBROADCASTSD m64 and VBROADCASTF128 m128 with nonzero
segment bases and a 32-bit address. The decoder now passes those memory
operands to the existing segment handler. The tests check the exact read
width, #PF before either destination half changes and XCR0 rejection
before data access.

The [Turbo regression](../../crates/od-machine/src/turbo/tests.rs) executes
`64 C4 E2 7D 18 03` with FS.base=0x1000 in both Relaxed and TSO.
One general step retires the instruction and broadcasts the dword to
both halves of YMM0. This resolves [ISSUE-865](../KNOWN_ISSUES.md#issue-865).
Other cross-lane and sparse memory operations need separate checks.

### MXCSR and zeroing

The [control tests](../../crates/od-isa/tests/turbo_avx_control.rs) run
against the CPL0 profile with an FP state cell and XCR0=7. VLDMXCSR and
VSTMXCSR use VEX.128 with no mandatory prefix. Both W values are accepted.
Opcode 0F AE selects /2 for loading m32 and /3 for storing m32.
The tests check the extended base and a scaled index with displacement,
reserved fields, memory faults and #GP when loading a reserved MXCSR bit.
Other 0F AE groups keep separate decoding rules.

VZEROUPPER and VZEROALL share opcode 0F 77 without a ModRM byte.
The former clears the upper halves and preserves XMM. The latter clears
both halves of all sixteen vector registers. Both reserve vvvv and
require the no-prefix encoding.

### Packed alternating arithmetic and floating-point dot products

The VEX arithmetic table now recognizes VADDSUBPS and VADDSUBPD
(map 0F, D0, F2 and 66 respectively). Both subtract on even elements
and add on odd elements. VDPPS uses map 0F3A, 66, opcode 40 and an
immediate. All three forms support both 128 and 256 bits. VDPPD at
opcode 41 remains restricted to 128 bits.

The [dot-product arithmetic](../../crates/od-isa/src/sse_fp.rs) applies
the same MXCSR rule to every operation at a given stage. For VDPPS.256
the products in both halves belong to the same stage. The two sets of
pairwise sums form the next stage. No sum crosses a 128-bit boundary.
An unmasked exception stops subsequent stages and preserves the destination.

The [instruction tests](../../crates/od-isa/tests/a7_2c_vaddsub_dpps.rs)
exercise all 256 immediate values at both VDPPS widths, high registers,
source aliases, upper-half clearing, invalid prefixes and a second-page
memory fault. The CPL0 case combines a signaling NaN in the high half
with a product that would overflow in the low half. With both exceptions
unmasked it reports #XM with only the invalid flag set, retires zero
instructions and leaves both halves of the destination unchanged.

### Four VEX dot products

The [VNNI tests](../../crates/od-isa/tests/turbo_avx_vnni.rs) cover the
four VEX.128/256.66.0F38.W0 encodings. In all four forms ModRM.reg
identifies both the input accumulator and the output. The first source
is vvvv. The second is r/m with a register or m128/m256 operand.

| Opcodes | Products per output dword | Accumulation |
| --- | --- | --- |
| 50 VPDPBUSD and 51 VPDPBUSDS | Four unsigned bytes from source 1 times signed bytes from source 2 | 50 wraps and 51 saturates to signed dword range after adding all products. |
| 52 VPDPWSSD and 53 VPDPWSSDS | Two pairs of signed words | 52 wraps and 53 saturates after the full sum. Two products of −32768 by −32768 exercise the intermediate value 2³¹ before adding the accumulator. |

Opcodes 52 and 53 now have distinct VEX operations. They share arithmetic
with the unmasked word-dot helper, bypassing the EVEX-only state check.
The VEX operations require SSE and YMM state at both widths. Only the
EVEX path requires the extra XCR0 components. The separate INT8/INT16
extensions remain outside this change. For the encoding constraints see
[Intel SDM revision 090, VPDPBUSD](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2525).

The `vex_without_osxsave_is_ud` matrix in the [main AVX suite](../../crates/od-isa/tests/turbo_avx.rs)
executes the new forms with CR4.OSXSAVE clear via the configured Windows
profile. It checks #UD, zero retirement, no operand access and unchanged state.

All four memory forms check the full linear range before the first data
read. With a 32-byte operand at `0x00007fff_ffff_fff0`, a page fault
injected on the first read must never fire. The operand crosses the
canonical boundary, so the expected outcome is #GP with zero data reads.
The address-size test separately starts at `0xfffffff0` with a 32-bit SIB.
The second read continues at 4 GiB. A failure at that address leaves
the accumulator unchanged. The VNNI memory matrix also injects page
faults and checks the reported address for each width.

The split into VEX operations initially removed the existing Turbo route
for opcode 52. The [admission code](../../crates/od-machine/src/turbo/jit.rs)
now reuses its word-dot template with the VEX state check.
`vex_vpdpwssd_uses_native_template_at_both_widths_and_memory_orders` in the
[Turbo suite](../../crates/od-machine/src/turbo/tests_stage4.rs) checks the
result against the general step at 128 and 256 bits in Relaxed and TSO.
Each register case retires one generated instruction with zero general
steps. This preserves an existing path. Opcode 53 and the nine forms in
`geekbench_avx2_vnni_kernel_forms_fall_back_to_general_step` still use the
interpreter. The kernel in the static inventory uses opcode 51.

### Comparing the CPL0 regression data

The two C1 tests passed on a clean checkout of the baseline. The main
sweep had 160,820 encodings, two fewer than its historical header. C1
already accounts for the change in the C5 group. MOVBE adds 594
encodings across nine prefix sets. Each set adds two members to the
0F 38 group and 32 members to each of 0F38 F0 and 0F38 F1. The extra
sweep adds two members to each of the FS and GS qword groups.
The [main](../../crates/od-isa/tests/data/c1_cpl0_baseline.txt) and
[extra](../../crates/od-isa/tests/data/c1_cpl0_baseline_extra.txt)
snapshots initially changed in those 27 and two groups. Both tests
passed again. No exclusions were added. The static filter corpus
gained 28 decodes with unchanged admission count and hash.

Enabling 67 on packed transfers later added the group `P C5 [67]`.
The main total went from 161,414 to 161,416, with 3,493 intentional
encodings unchanged. With `OD_DUMP_C1_GROUP='P C5 [67]'`, the only
two new entries were `67 C5 F8 11 11` and `67 C5 F9 11 11`, the
VMOVUPS and VMOVUPD stores from XMM2 to [ECX]. All four IOPL/CR4
variants have OSXSAVE clear. Both instructions now decode and raise
#UD with zero retirement. The group digest is `892edc051847ac65`.
In the [positive store test](../../crates/od-isa/tests/turbo_avx_packed_moves.rs)
the very same bytes write 16 bytes from XMM2 at the low 32 bits of
RCX and leave both neighboring ranges intact. Clearing XCR0.YMM
instead leaves all memory and architectural state unchanged on #UD.

The larger [CPL0 profile suite](../../crates/od-isa/tests/cpl0_profile_set.rs)
had two baseline failures for the same nine-byte instruction
`66 65 4C 8B 25 34 12 00 00`. The clean baseline executed the load,
while both tests expected an unsupported opcode. REX.W selects a qword
despite 66. The positive regression checks the value of R12 and the
address computed from GS, the end of the instruction and the displacement.
This correction does not change the MOV execution path.

An initial lookahead for FS/GS before VEX consumed bytes from ordinary
legacy instructions. The CPL0 and CPL3 suites caught the regression.
Segment-prefixed gathers now use the existing segment-override decoder.
The original prefix reader is unchanged. The VSIB index is held separately
from the base operand so scalar address computation cannot use it as a GPR.

### Comparing the CPL3 regression data

The old CPL3 sweep failed on an unmodified `git archive d6d50b5`.
Its `P C5 []` group recorded five encodings and the decoder accepted three.
Commit `b7c1637` had stopped executing scalar VMOVSD loads and stores
with L=1. The two omitted sweep candidates use `C5 7F 10 11` and
`C5 FF 11 11`. The scalar-move tests preserve the distinction between
an unpredictable L=1 form and an invalid instruction.

The ignored `write_legacy_golden` generator in
[c2a_cpl3_legacy_forms.rs](../../crates/od-isa/tests/c2a_cpl3_legacy_forms.rs)
was run in separate baseline and candidate trees with `OD_WRITE_C2A_GOLDEN`
set. The initial MOVBE changes affected only the `0F 38` and
`0F38 F0/F1` groups. The sweep grew from 3,758 to 3,778 groups.
Regenerating the data in an isolated copy after enabling 67 on packed
transfers added just `P C5 [67]|ff4dc0c18e5d2145|fc0*2`, bringing
the total to 3,779. The standalone corpus folds, masks and decision-2
rows are identical. Only the [sweep data](../../crates/od-isa/tests/data/c2a_cpl3_legacy_sweep_golden.txt)
changed. All three active legacy tests passed after the update.

The [neutral differential tests](../../crates/od-isa/tests/c2a_cpl3_neutral_differential.rs)
now supply explicit L=0 VMOVSD memory encodings. Both unpredictable L=1
encodings still fail closed. The old suite had lost its only encoding of
`VexMoveScalarStore`. That failure was reproduced independently on the
baseline, as was the stale S2-58 expectation that OSXSAVE would be set
while CR4.OSXSAVE was clear.

### VSIB loads and restart

[The gather tests](../../crates/od-isa/tests/turbo_avx_gather.rs) use literal
VEX.128 and VEX.256 instructions. Map 0F38 with pp=66 selects VPGATHERDD/DQ
(90), VPGATHERQD/QQ (91), VGATHERDPS/DPD (92) and VGATHERQPS/QPD (93).
W selects 32- or 64-bit data. The opcode selects 32- or 64-bit signed indices.
The number of elements is the vector width divided by the larger of the two
element widths. The vector index is distinct from the base GPR, including
when the SIB index field is four. Destination, index and mask must be distinct.

The common step visits active elements from low to high. It clears the
completed mask elements, retains earlier values after a later fault and
leaves RIP on the gather instruction. Re-execution reads only outstanding
active elements. A successful instruction clears the mask and zeros the
unused destination tail. This differs from the all-or-nothing destination
commit of a masked load. See the Intel [VPGATHER reference](https://cdrdv2-public.intel.com/782156/325383-sdm-vol-2abcd.pdf#page=1991)
and [VPMASKMOV reference](https://cdrdv2-public.intel.com/782156/325383-sdm-vol-2abcd.pdf#page=2010).

The 27 December [VSIB checks](../../crates/od-isa/tests/turbo_avx_gather.rs)
add negative indices at scales 2, 4 and 8 for VGATHERDPS, VPGATHERDD,
VGATHERQPD and VPGATHERQQ. With 64-bit addressing a compensating base
gives the same target for a signed dword index of −1 and a qword index
of −4,294,967,297. Truncating the latter to a signed dword would miss the
target by 2³² times the scale. Each case checks one exact read, the
result and inactive destination lanes. With `67`, base 4 and index −1
at scale 8 give the effective address `0xfffffffc`. The four-byte
element ends at `0xffffffff`. The eight-byte element crosses 4 GiB in
one read. The [Intel SDM rev. 090, VGATHERDPS/QPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2414)
describes signed indices and the address-size rule.

### Firmware guest probe and XSAVE size

A Debian kernel boots the [freestanding init](data/avx-a72e-init.c.txt)
as PID 1 through the project firmware. It reads the profile from CPL3,
checks the state actually enabled by the kernel and executes MOVBE
load and store instructions for each width only when bit 22 is present.
A skipped MOVBE check cannot produce a passing result for the candidate.
The same init and ESP contents are used for all runs.

On `d6d50b5`, CPUID.0D:0 reported a maximum size of 576 bytes even
though the active state required 832 bytes. The first build with MOVBE
still reported the inconsistent sizes. It passed the six MOVBE operations
and failed the profile check. See [ISSUE-903](../KNOWN_ISSUES.md#issue-903)
and [Intel 319433-059, Table 1-3](https://cdrdv2-public.intel.com/865891/319433-059-architecture-instruction-set-extensions-programming-reference_2025-0930.pdf#page=30).

The corrected profile reports the maximum in ECX. Both CPUID execution
paths use the XSAVE executor's size calculation for EBX. With XCR0=1 or 3
the standard area occupies 576 bytes. With XCR0=7 it occupies 832 bytes,
including 256 bytes of upper YMM state at offset 576. Subleaf 1 reports
zero because the profile exposes neither XSAVEC nor XSAVES. The template
and executed tests are in [S2-57](../../crates/od-isa/tests/s2_57_cpuid_windows.rs)
and [S2-58](../../crates/od-isa/tests/s2_58_cpuid_windows.rs). The latter
also checks that an unrelated profile with no leaf D continues to return
zeros and that a configured CPL0 guest executes MOVBE with OSXSAVE clear.

The [boot records](data/avx-a72e-profile.json) include input and runner
hashes and the guest's eleven serial records per run. The runners were built
from separate copies of `d6d50b5` with the relevant changes in B3, C and D.
All runs reached Shutdown with four vCPUs. Each runner executed as
UID 501 with nice −5. XCR0 was 7 throughout.

| Build | CPUID.1 ECX | CPUID.D.0 EBX / ECX (bytes) | MOVBE | Profile check | Overall |
| --- | --- | --- | --- | --- | --- |
| A2, original | 0x3E983203 | 832 / 576 | SKIP | FAIL | FAIL |
| B3, MOVBE added | 0x3ED83203 | 832 / 576 | PASS | FAIL | FAIL |
| C, XSAVE sizes corrected | 0x3ED83203 | 832 / 832 | PASS | PASS | PASS |
| D, element moves, VMOVQ and VNNI integrated | 0x3ED83203 | 832 / 832 | PASS | PASS | PASS |

All guests reported CPUID.7.0 EBX=0x20000108 and CPUID.7.1 EAX=0.
The probe checks that AVX2 and AVX-VNNI remain hidden at this stage.
Run D includes the opcode 52 Turbo admission repair. The guest init
only executes the six MOVBE operations and the feature checks shown
above. It does not execute the new VNNI test vectors.

#### Reproducing the profile probe

Use the project firmware, Debian kernel and VM4 preparation tools described
in [the VM4 report](TURBO_DEBIAN_SCALAR_LOADS_VM4_2026-12-26.md).
Build each runner in a separate tree with `cargo build --release --offline -p od-runner`.
Use a fresh directory on the same APFS volume for every repetition.
The preparation script also creates a private clone of the root disk.
Only the ESP containing the kernel and initramfs is attached. This works
with the default single-controller build. Run from the project root with
`RUNNER` set to the absolute path of the selected binary.

```sh
set -eu
p=$(mktemp -d "$PWD/work/tmp/avx-a72e-XXXXXXXX")
cp docs/reports/data/avx-a72e-init.c.txt "$p/init.c"
cp docs/reports/data/geekbench-bg64-longpages-prepare.py.txt "$p/prepare.py"
python3 -B "$p/prepare.py"
cp -c "$p/esp.raw" "$p/boot.raw"
sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" /bin/sh -ec '
  test "$(id -u)" != 0
  test "$(ps -p $$ -o nice= | tr -d " ")" = -5
  p=$1
  exec env OD_WINDOWS_2P_QUANTUM=65536 "$2" boot-firmware \
    --image work/debian-bench/firmware.bin --disk "$p/boot.raw" --nvme-pci \
    --nvram-in "$p/seed.nv" --nvram-out "$p/nvram-out" \
    --com1-out "$p/com1" --com1-live "$p/live" --budget 20000000000 \
    --ram-mib 2048 --cpu-loop unified --guest windows --msr-unknown gp \
    --parallel --vcpus 4
' sh "$p" "$RUNNER" >"$p/stdout" 2>"$p/stderr"
grep -a 'OD-AVX ' "$p/live"
```

Require an intact record for every field and check `status=completed`,
`stop_reason=Shutdown` and the four vCPU entries in the JSON report.
An interleaved kernel message invalidates that run's record. See
[ISSUE-902](../KNOWN_ISSUES.md#issue-902). The boot is a functional test.
It does not measure application performance or prove Geekbench dispatch.

### Guest vector check

Build E used the same firmware and a second initramfs. The guest inserted
a 64-bit value with VPINSRQ and read both qwords and two words back.
It then moved 32 distinct bytes through offset 0xff0 in a two-page buffer
with VMOVDQU, verified both adjacent sentinels and compared all 32 output
bytes. Finally it executed `67 C5 FC 57 02` with bit 32 set in RDX and
checked every byte of the XOR result. VZEROUPPER ran after the YMM
sequences. The separate control tests check the upper register contents.

The [twelve guest records per build](data/avx-a72e-vector.json) include
`FEATURE-CHECK PASS`, `VECTOR PASS`, `MOVBE SELFTEST PASS` and
`RESULT PASS`. The four-vCPU Debian guest shut down normally after
3,381,683,155 retired instructions in E. Build F added the direct MOVBE
template to E and repeated the check on identical inputs. It produced
the same records and shut down after 3,208,585,746 retired instructions.
The profile still hides AVX2 and
AVX-VNNI. This test exercises the advertised AVX instructions at CPL3.

The runners are isolated release builds based on `d6d50b5`. E includes
the initial AVX2, MOVBE and XSAVE changes, packed transfers and the
first 32-bit address changes. F adds direct MOVBE generation. G adds
the shared TLB check. The runs exclude concurrent workspace changes
and the later work on VADDSUB, VDPPS, FS/GS broadcasts, additional
32-bit address forms and VEX 0F 71. The results below apply to these
snapshots. The Rust tests also exercise the subsequent changes.

To reconstruct the measured production sources, use separate clean
copies of `d6d50b5` and apply the patches in the order below with
`git apply`. Each patch is relative to the preceding build. Their
forward and reverse application was checked against the original
snapshots. Starting with seven production files from `d6d50b5`, applying
the patches in sequence reproduced all seven files byte for byte in
each build. Build each runner with the release settings below.

| Runner | Last change included | SHA-256 prefix of the measured binary |
| --- | --- | --- |
| Original | `d6d50b5` | `d60180d46987` |
| E | [ISA, CPU profile, RAM transfers and the initial JIT changes](data/avx-a72e-vector.patch) | `ad2aad2dd0a2` |
| F | [Direct MOVBE](data/avx-a72e-rev3.patch) | `fc13b19dce6d` |
| G | [Shared TLB checks](data/avx-a72e-rev4.patch) | `492a5898ad30` |

For the later [four-vCPU XSAVE check](#four-vcpu-guest-check-of-the-standard-xsave-area),
H adds [the state and addressing changes](data/avx-a73-state.patch) to
G. Its binary digest starts with `d8848ffc2e10`. All four patches were
applied to the eleven affected files from `d6d50b5`. The resulting
files matched the G and H sources at each corresponding step, and
reversing the patches reproduced the original files byte for byte.

To reproduce E use a fresh directory and the preceding shell commands.
Insert the following step before invoking `prepare.py`. It combines the
[profile init](data/avx-a72e-init.c.txt) and [vector checks](data/avx-a72e-vector.c.txt).

```sh
python3 -B - "$p" <<'PY'
from pathlib import Path
import sys
data=Path('docs/reports/data')
src=(data/'avx-a72e-init.c.txt').read_text()
v=(data/'avx-a72e-vector.c.txt').read_text()
assert src.count('__asm__(".global _start') == src.count(' int movbe_ok=1;') == 1
src=src.replace('__asm__(".global _start',v+'\n__asm__(".global _start',1)
src=src.replace(' int movbe_ok=1;',r''' if(feature_ok) feature_ok=avx_vector_smoke();
 else text("OD-AVX VECTOR SKIP\n");
 int movbe_ok=1;''',1)
(Path(sys.argv[1])/'init.c').write_text(src)
PY
```

### MOVBE dispatch in a Debian guest

The [guest loop](data/avx-a72e-movbe.c.txt) reads two 32-bit words
and two 64-bit words on each iteration. It selects MOVBE or MOV plus
BSWAP once from CPUID.1:ECX[22]. A second timed phase always runs
MOV plus BSWAP on the same data. The guest checks all four sums and
the iteration count after each repetition. There are four repetitions,
alternating between N−1 and N+1 iterations. The control phase runs
second in each boot. The main comparison therefore uses the first
phase across interleaved builds. The control helps identify changes
in the rest of the VM.

The [recorded runs](data/avx-a72e-movbe.json) use a single CPL3 worker
in Debian with four vCPUs, 2 GiB of RAM, a 65,536-instruction quantum
and the Windows CPU profile. The host is an Apple M3 Max with 36 GiB,
macOS 26.7.4 and Rust 1.99.0. All runners use the default release
features, fat LTO and one codegen unit. The launcher verifies real and
effective UID 501 and nice −5 after exec. Each boot uses a fresh ESP
clone. Each result requires four online CPUs, matching serial records,
guest checksums, the expected CPUID test and a completed Shutdown.

The pilot used N=262,144 or 4,194,304 byte-reversed loads per phase.
Build A was `d6d50b5` and B was build E of the vector check above.
The same ELF ran in both builds. These builds differ in several ISA
changes. The control phase on B also isolates the behavior of the
previous instruction sequence with the new CPU profile.

| Pilot, four boots per build in ABBA and BAAB order | Selected phase, median (range), ms | Control median, ms | Full runner median, ms |
| --- | ---: | ---: | ---: |
| A, MOV and BSWAP | 3.04 (3.03–3.07) | 3.05 | 1,839 |
| B, MOVBE via the general step | 2,073 (1,994–2,131) | 3.04 | 3,964 |

The host reads COM1 every 2 ms. This resolves the delay in the general
step but cannot establish a precise ratio between millisecond-scale
loops. The test exercises repeated loads from a small RAM buffer. It
does not measure stores, cold-cache loads or an application benchmark.

#### Direct MOVBE and the same-profile comparison

The [Turbo template](../../crates/od-machine/src/turbo/jit.rs) computes
the address with the scalar helpers, including 32-bit truncation before
the FS or GS base is added. It uses REV16, REV W or REV X for the byte
reversal. A load commits its destination only after memory succeeds.
The template uses the existing RAM access checks. Device accesses are
left to the general step. It does not modify RFLAGS.

The [five differential tests](../../crates/od-machine/src/turbo/tests_stage4.rs)
exercise both memory orders. They require zero fallback steps on valid
RAM accesses, including register/address aliases and FS/GS plus 67.
They also compare invalid prefixes, a load fault and a store crossing into
a missing page. The [CPL3 alignment sweep](../../crates/od-isa/tests/s2_39_cpl3_sse.rs)
now accounts for the MOVBE width in 52,940 cases across the opcode space.
REX.W overrides 66 for MOVBE. The two new failures at addresses aligned
to four but not eight bytes were correct #AC exceptions for qword accesses.
The test's previous width classification assumed four bytes.

The second short series used E (`vector`) and F (`rev3`), both advertising
MOVBE. Only the Turbo admission and emitter for MOVBE changed. Clean
release builds excluded unrelated changes in the working tree. With
N=262,144 and four boots per build, the selected phase went from a
median of 1,996.82 ms (1,994.26–2,006.40) to 3.04 ms (3.03–6.13).
The complete runner medians were 3,799 and 1,808 ms. This comparison
measures the cost of executing MOVBE through the general step.

#### Longer comparison against the original guest path

The third series compared `d6d50b5` and F. Only the iteration count
changed in the C input. N=33,554,432 gives 536,870,912 loads per phase.
Two attempts at a 16-boot series lost the boot marker to an interleaved
ACPI message, at points 14 and 10 respectively. Both incomplete series
were excluded in full. See [ISSUE-902](../KNOWN_ISSUES.md#issue-902).
Two independent eight-boot series then completed in ABBA BAAB order.

| Eight boots per build | Selected median (range), ms | BSWAP control median, ms | Full runner median (range), ms | Median peak RSS, MiB |
| --- | ---: | ---: | ---: | ---: |
| Original MOV and BSWAP | 414.50 (412.64–417.49) | 398.37 | 2,591 (2,576–2,654) | 2,383 |
| Direct MOVBE | 389.66 (387.58–395.89) | 400.49 | 2,582 (2,570–2,636) | 2,394 |

The selected phase took **5.99% less time** across the two builds.
All eight adjacent pairs favored F, by 4.28–7.13%. The two series
separately showed reductions of 5.92% and 6.09%. The second phase
occupies a different position in the ELF and always runs after the
selected loop. Within F, the selected median was 2.71% below that
control. CPU 0 retired 3.490 billion CPL3 instructions per boot in F
compared with 4.027 billion in the original. The difference agrees with
eliminating one BSWAP per load. Full runner medians differed by only
0.34% and ranges overlapped. No general VM or application speedup
follows from this experiment.

#### Sharing the TLB check between adjacent loads

Build G (`rev4`) extends the [VM4 scalar-load path](TURBO_DEBIAN_SCALAR_LOADS_VM4_2026-12-26.md)
to MOVBE loads of 4 and 8 bytes. A group may contain MOV and MOVBE.
The addresses must be adjacent and use the same base and width. An
indexed or segmented operand, a 32-bit address, or a write to the
address base disqualifies the operand. A tag check covers the first
and last bytes on one page. Under TSO, misaligned groups take the
individual access paths. Each instruction still performs its own load,
reverses its bytes if required and writes its own register. Stores and
word loads stay on the individual path.

The [code-generation tests](../../crates/od-machine/src/turbo/tests.rs)
inspect four load offsets in the emitted code for mixed dword and qword
sequences in both memory orders. A second pass on the same engine
changes the input data and checks all four results. The cold pass
requires a helper read and a TLB fill. Both counters must stay
unchanged during the warm pass. The [differential tests](../../crates/od-machine/src/turbo/tests_stage4.rs)
check the address-base alias and a fault on the second page. The
first MOV retires before the faulting MOVBE. Build G also passed the
[same twelve guest checks as F](data/avx-a72e-vector.json).

Each comparison below uses two fresh ABBA BAAB series, eight boots per
build, with N=33,554,432. The [full results](data/avx-a72e-movbe.json)
include each individual interval, CPL3 and total instruction counts,
process wall and CPU times, peak RSS and hashes. The two comparisons
share no boot samples.

| Comparison | A, selected median (range), ms | B, selected median (range), ms | Change | Range of paired reductions |
| --- | ---: | ---: | ---: | ---: |
| F to G, identical CPUID and ELF | 390.54 (388.09–402.60) | 346.20 (344.31–355.93) | −11.35% | 11.00–12.29% |
| Original to G, CPUID selects guest branch | 418.46 (416.05–429.64) | 348.70 (344.78–389.43) | **−16.67%** | 9.36–18.96% |

The final comparison measured the original and new binaries directly.
The two medians for the fixed MOV and BSWAP control were 403.60 and
403.71 ms. Median runner wall time fell from 2,635 to 2,571 ms
(−2.43%) with overlapping ranges. Median peak RSS was 2,383 and
2,374 MiB. The speed result applies to the CPUID-selected loop on
this host. It does not establish a Geekbench result or the effect on
programs that spend little time on these loads.

#### Regression checks on ordinary scalar loads

Two [VM4 loops](TURBO_DEBIAN_SCALAR_LOADS_VM4_2026-12-26.md)
exercise the shared load path without MOVBE. The GPR loop uses MOV.
The SSE loop uses MOVSS, MOVSD and MOVQ. The comparisons below use
one worker, four online vCPUs, the same kernel and firmware, a fresh
ESP clone for each boot, and the same two runners as the F/G comparison.
The interval begins at the warm marker and ends at the last D record.
The [48 original boots and 32 longer repeats](data/avx-a72e-control.json)
passed the guest checks and ended with Shutdown. The longer tests
increased the count from 16,777,216 to 134,217,728 iterations per
repetition. Each loop ran four times.

| Control | Pairs | F, median (range), ms | G, median (range), ms | Change | Pairs slower in G |
| --- | ---: | ---: | ---: | ---: | ---: |
| GPR | 8 | 240.09 (238.45–259.17) | 240.50 (237.91–264.03) | +0.17% | 5 |
| GPR repeat | 8 | 236.37 (234.81–256.37) | 243.03 (234.14–256.97) | +2.82% | 6 |
| GPR combined | 16 | 238.98 (234.81–259.17) | 241.80 (234.14–264.03) | +1.18% | 11 |
| SSE | 8 | 239.54 (234.09–254.40) | 241.73 (236.51–247.86) | +0.91% | 6 |
| GPR, 8× iterations | 8 | 1,890.70 (1,863.07–1,974.58) | 1,892.66 (1,862.31–1,951.97) | +0.10% | 5 |
| SSE, 8× iterations | 8 | 1,842.45 (1,836.79–1,866.12) | 1,863.96 (1,834.96–1,875.84) | +1.17% | 5 |

The first GPR series included a +10.73% pair and a −8.08% pair.
Both are retained. The repeat ranged from −4.93% to +6.27%.
Longer GPR pairs ranged from −4.36% to +2.71%. The longer SSE pairs
ranged from −0.81% to +2.07%. A small slowdown, particularly for
SSE, remains possible. See [ISSUE-907](../KNOWN_ISSUES.md#issue-907).
The MOVBE result concerns only its selected loop. These runs do not
test the A7.4 application gate.

The GPR control also ran with four workers at the original iteration
count. Boot five in `gprp1` joined the PASS record to an ACPI message.
The [rejected attempt](data/avx-a72e-control.json) was excluded in full
and repeated as `gprp1b`. The two complete series used opposite starting
orders. All 16 accepted boots met the CPL3 instruction threshold on all
four vCPUs. The median across eight boots per build was 282.45 ms
(274.98–301.88) in F and 286.94 ms (280.44–301.66) in G, a 1.59%
increase. Six pairs were slower in G. The changes ranged from −4.94%
to +6.22%. These measurements are separate from the single-worker rows.

Source inspection of the [emitter](../../crates/od-machine/src/turbo/jit.rs)
found no change to the ARM64 instruction selection for these two loops.
Both ordinary MOV and SSE pass `reverse=false`. The dword write still
uses a zero-extended source, and the qword path ignores the extension
flag. The SSE path has no GPR destination. The span kind has exactly
two values, so the revised condition for ending a GPR group is equivalent.
This check does not compare the generated machine code or its alignment
in the two running processes.

To reproduce, prepare the [VM4 inputs](TURBO_DEBIAN_SCALAR_LOADS_VM4_2026-12-26.md#воспроизведение)
and set `REV3` and `REV4` as below. The [control recipe](data/avx-a72e-prepare-control.py.txt)
uses the VM4 driver with one NVMe disk and verifies the running process
after exec. Run each series once in a fresh directory.

```sh
set -eu
python3 -B docs/reports/data/avx-a72e-prepare-control.py.txt
d="$PWD/work/tmp/avx-a72e-vm4-control-20261226"
measure_control() {
  sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" \
    /opt/homebrew/bin/python3 -B "$d/bench.py" --a "$REV3" --b "$REV4" \
    --workload "$1" --guest-root "$PWD/work/tmp/vm4-tlb-20261226/$1" \
    --results "$d/$2" --sequence "$3"
}
first="AS BS BS AS BS AS AS BS"
second="BS AS AS BS AS BS BS AS"
measure_control GPR gpr1 "$first"
measure_control GPR gpr2 "$second"
measure_control SSE sse1 "$first"
measure_control SSE sse2 "$second"
measure_control GPR gpr3 "$first"
measure_control GPR gpr4 "$second"
measure_control GPR gprp1b "AP BP BP AP BP AP AP BP"
measure_control GPR gprp2 "BP AP AP BP AP BP BP AP"
```

To repeat the longer controls, reuse the same shell and change the
guest iteration count together with the validation threshold. The
driver checks both image directories but starts only the single-worker
image. The unused work disk is a local clone of the VM4 input.

```sh
old="$PWD/work/tmp/vm4-tlb-20261226"
d="$PWD/work/tmp/avx-a72e-vm4-control-20261226"
long="$PWD/work/tmp/avx-a72e-vm4-long-control-20261226"
mkdir "$long"
sed -e 's/16_777_216/134_217_728/g' -e 's/16777216UL/134217728UL/g' "$d/bench.py" > "$long/bench.py"
for w in GPR SSE; do
  for mode in longonepage longpages; do
    dest="$long/$w/$mode"
    mkdir -p "$dest"
    sed 's/16777216UL/134217728UL/g' "$old/$w/$mode/init.c" > "$dest/init.c"
    sed '/^target=HERE.*working.raw/,$d' "$old/$w/$mode/prepare.py" > "$dest/prepare.py"
    python3 -B "$dest/prepare.py"
    cp -c "$old/$w/$mode/working.raw" "$dest/working.raw"
  done
done
measure_long_control() {
  sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" \
    /opt/homebrew/bin/python3 -B "$long/bench.py" --a "$REV3" --b "$REV4" \
    --workload "$1" --guest-root "$long/$1" --results "$long/$2" --sequence "$3"
}
measure_long_control GPR longgpr1 "$first"
measure_long_control GPR longgpr2 "$second"
measure_long_control SSE longsse1 "$first"
measure_long_control SSE longsse2 "$second"
```

#### Reproducing the MOVBE measurement

Use the same inputs as the profile probe and the [preparation recipe](data/avx-a72e-prepare-movbe.py.txt).
It combines the [single-worker init](data/geekbench-bg64-longonepage-init.c.txt)
with the loop above and adapts the [VM1 launcher](data/vm1-bench.py.txt).
Use a fresh output directory for each series. The short recipe and
`--long` are separate, and each refuses to replace existing inputs.
Both images use the same C source except for N. Build the binaries in
separate trees with `cargo build --release --offline -p od-runner`.
Set `BASE`, `VECTOR`, `REV3` and `REV4` to absolute runner paths for
`d6d50b5`, E, F and G respectively. The commands assume the
measurement host's UID 501 and Python 3 installation.

```sh
set -eu
recipe=docs/reports/data/avx-a72e-prepare-movbe.py.txt
python3 -B "$recipe"
python3 -B "$recipe" --long
short="$PWD/work/tmp/avx-a72e-movbe-20261226"
long="$PWD/work/tmp/avx-a72e-movbe-long-20261226"
measure_movbe() {
  dir=$1
  series=$2
  sequence=$3
  shift 3
  sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" \
    /opt/homebrew/bin/python3 -B "$dir/bench.py" --a "$A" --b "$B" \
    --guest-root "$dir/MOVBE" --workload MOVBE --results "$dir/$series" \
    --sequence "$sequence" "$@"
}
A=$BASE
B=$VECTOR
measure_movbe "$short" abba "AS BS BS AS"
measure_movbe "$short" baab "BS AS AS BS"
A=$VECTOR
B=$REV3
measure_movbe "$short" samecpuid "AS BS BS AS BS AS AS BS" --allow-same-cpuid
A=$BASE
measure_movbe "$long" long1 "AS BS BS AS BS AS AS BS"
measure_movbe "$long" long2 "AS BS BS AS BS AS AS BS"
A=$REV3
B=$REV4
measure_movbe "$long" span1 "AS BS BS AS BS AS AS BS" --allow-same-cpuid
measure_movbe "$long" span2 "AS BS BS AS BS AS AS BS" --allow-same-cpuid
A=$BASE
measure_movbe "$long" final1 "AS BS BS AS BS AS AS BS"
measure_movbe "$long" final2 "AS BS BS AS BS AS AS BS"
```

The default pair must report ECX[22] clear on A and set on B.
When comparing two builds that both expose MOVBE, pass
`--allow-same-cpuid` after the sequence. This requires ECX[22] set
in both builds. The input hashes, identity of the running process and
both intervals are in `results.jsonl`.

### A7.2e verification on 26 December

The default test configuration passed 5,431 tests in 37 ISA targets
and 808 tests in the selected machine suites. Eight ISA tests and 17
machine tests were marked ignored. These counts exclude the separate
golden-data generator in the isolated checkout. Two additional builds
passed the same 19 targeted Turbo tests each. They cover the weak
memory order and frame-pointer configurations separately. The release
measurements above were built with the default features.

The workspace passed formatting, the offline all-targets check and
the layout check. Compiler warnings remain. Independent review covered
the decoder, execution, address and fault paths, code generation, C1/C2
changes and measurement recipes. The review identified errors in the
immediate shifts, masked address calculation and test cases. Those
changes were reviewed again after correction. Remaining address coverage
and the interpretation of the scalar controls are tracked in
[ISSUE-904](../KNOWN_ISSUES.md#issue-904) and [ISSUE-907](../KNOWN_ISSUES.md#issue-907).

To reproduce the test selection from the project root, run in Bash
or Zsh with the debug information settings used for these tests.

```sh
set -eu
export CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
python3 tools/check_layout.py
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline
targets=(
  turbo_avx turbo_avx_gather turbo_avx_elements turbo_avx_movdq
  turbo_avx_vnni s2_56_movbe s2_56_sse42_popcnt s2_57_cpuid_windows
  s2_58_cpuid_windows c1_alignment_check c1_cpl0_baseline
  c1_cpl0_baseline_extra c2a_cpl3_legacy_forms c2a_cpl3_page_rights
  c2a_cpl3_neutral_differential cpl0_profile_set cpl3_profile_set
  turbo_avx_packed_moves turbo_avx_control a7_2c_vaddsub_dpps
  s2_34_sse_moves_memory s2_37_fp_arith s2_38_misc_fp s2_39_cpl0_sse
  s2_39_cpl0_sse_set s2_39_cpl3_sse s2_39_int_sse2 s2_54_fp_hadd
  s2_54_sse3_permute s2_54_ssse3_int s2_55_fp s2_55_sse41_int
  turbo_avx_addr32_int turbo_avx_addr32_fp turbo_avx_addr32_mask
  s7_32_exception_delivery
)
set -- --lib
for target in "${targets[@]}"; do
  set -- "$@" --test "$target"
done
cargo test --offline -p od-isa --no-fail-fast "$@"
cargo test --offline -p od-machine --lib -- \
  turbo::tests:: turbo::tests_stage4:: turbo::tests_cpl3:: \
  paged_memory_adapter::tests:: cpl3_vector_
for feature in turbo-weak-order turbo-frame-pointer; do
  cargo test --offline -p od-machine --lib --features "$feature" -- \
    movbe_ scalar_load_series vex_addr32_ addr32_vex_fp_ \
    vex_logic_permute_addr32_ vex_wide_groups_addr32_
done
```

<a id="a73-state-and-addressing"></a>
## A7.3. State and addressing in the Windows profile

The [address-size suite](../../crates/od-isa/tests/turbo_avx_addr32_remaining.rs)
extends the [earlier checks](#address-size-override-for-vector-logic).
For an ordinary vector load, `67` truncates the effective offset once.
A 32-byte operand starting at 0xfffffff0 extends through 0x10000000f.
The second half must come from the next page above 4 GiB. The suite
uses VTESTPS, VTESTPD, VPTEST and VPERM2I128 to check that range and
the fault address when the second page is inaccessible. VINSERTI128
reads 16 bytes and VEXTRACTI128 writes exactly 16 bytes without a
destination read. The scalar tests distinguish 1-, 4-, 8- and 16-byte
accesses for insertion, extraction, conversion, widening and comparison.
Register-only forms ignore the address size. The immediate shifts at
VEX.0F 71–73 still require a register source.

### Segment overrides and malformed VEX encodings

The [segment suite](../../crates/od-isa/tests/turbo_avx_segments.rs)
sets distinct FS and GS bases and verifies the linear address seen by
guest memory. A single FS or GS prefix adds its base after address-size
truncation. A register-only VMOVUPS ignores that base. The decoder still
refuses repeated FS/GS overrides. Tests include failures on the second
page and checks for #UD before a data access. The
[Turbo case](../../crates/od-machine/src/turbo/tests_stage4.rs)
`vex_segmented_addr32_load_store_and_gpr_conversion_use_fs_gs_bases`
compares a load, a store and a conversion with the general step in
Relaxed and TSO. It makes no claim about direct ARM64 generation.

The [MASKMOVDQU entry](https://intel.github.io/SDM/instruction/MASKMOVDQU.html)
permits a segment override on the implicit destination. ModRM names two
registers, yet the VEX form still writes through RDI or EDI. The segment
suite checks a partial mask with FS and GS, address-size truncation before
adding the base, a page fault without a destination write, and #UD before
memory access when XCR0.YMM is disabled. The shared legacy operation keeps
its earlier restriction. This change preserves the full-span page-walk
model of the existing VEX executor.

In Long64 the decoder rejects LOCK, F2, F3, 66 and REX before C4 or
C5. The malformed-field cases cover map 0F with F2 on 5B, no mandatory
prefix on E6, F2/F3 on 2E and 2F, and reserved vvvv on packed square
root and conversions. The scalar square root uses vvvv as its merge
source. `C5 F2 51 C2` is therefore legal. The
[arithmetic suite](../../crates/od-isa/tests/turbo_avx.rs) checks both
the low result and the preserved lanes.

### Promoted integer prefixes

For VEX map 0F the integer operations at 60–6D, 74–76, D1–D5, D7–E5,
E8–EF, F1–F6 and F8–FE require pp=66. The decoder raises #UD before
reading a data operand for other values of pp. Opcode 70 differs.
It admits 66, F3 and F2 for VPSHUFD, VPSHUFHW and VPSHUFLW respectively.
The same mandatory 66 rule applies to the twelve widening operations
at 0F38 20–25 and 30–35.

The [prefix matrix](../../crates/od-isa/tests/turbo_avx.rs)
`promoted_integer_vex_opcodes_require_their_exact_pp_before_access`
covers 52 newly guarded opcodes in map 0F and all twelve widening
opcodes. Each C4 encoding runs with both W values, both vector lengths
and three invalid prefixes. All 768 combinations must decode as invalid,
raise #UD in the general step, leave the CPU unchanged and make no data
access. Separate checks cover valid encodings, the opcode 70 alternatives
and selected C5 forms.

Opcode D7 has a separate register-only check,
`a7_3_vpmovmskb_covers_xmm_ymm_wig_and_invalid_forms`. The input in
XMM9 gives 0x8109 and the input in YMM9 gives 0x80118109. Both W
values must produce the same zero-extended result in R8, initially
all ones. Invalid pp, a non-reserved vvvv value or a memory source
must raise #UD without reading or writing the data operand.

### Immediate shifts and narrow widening

The [integer suite](../../crates/od-isa/tests/turbo_avx.rs) checks
`a7_3_immediate_packed_shifts_cover_all_digits_widths_and_counts` with
every imm8, both W values and both vector lengths. The ten instruction
forms give 10,240 combinations before additional alias checks.
The expected bytes come from a separate calculation in the test.

| Map 0F opcode | ModRM.reg and operation |
| --- | --- |
| 71 | /2 VPSRLW, /4 VPSRAW, /6 VPSLLW |
| 72 | /2 VPSRLD, /4 VPSRAD, /6 VPSLLD |
| 73 | /2 VPSRLQ, /3 VPSRLDQ, /6 VPSLLQ, /7 VPSLLDQ |

For the byte shifts the two halves of YMM have separate 16-byte
boundaries. For arithmetic shifts, counts at or above the element
width give the sign fill. The XMM operations clear the upper half.
The test checks the decoded kind and operands as well as the result.

In `a7_3_vpmovsxdq_xmm_m64_reads_exactly_and_faults_before_commit`,
the XMM form sign-extends two dwords from one 8-byte load. The fault
case rejects the second dword and checks the address and the full
CPU state. The YMM form has a separate m128 test.

### Broadcasts and permutations

The [VBROADCAST instruction table](https://cdrdv2-public.intel.com/835748/252046-sdm-change-document.pdf#page=832)
distinguishes memory sources under AVX from register sources under
AVX2. The [register test](../../crates/od-isa/tests/turbo_avx.rs)
`a7_2c_float_broadcast_register_sources_use_xmm_and_ymm_forms`
checks VBROADCASTSS from XMM10 into XMM9 and YMM9 and VBROADCASTSD
with the same source and destination register number. The low source
element is replicated without a data read. Register-source SD needs
L=1. Both instructions require W=0. VBROADCASTI128 takes m128 only.
For map 0F38 opcodes 58–5A, pp other than 66 or W=1 raises #UD.
The control case `C4 E2 78 59 00` previously stopped in the decoder.

`a7_3_vpermd_ps_permpd_register_memory_contract` tests
[VPERMD](https://intel.github.io/SDM/instruction/VPERMD-VPERMW.html)
and [VPERMPS](https://intel.github.io/SDM/instruction/VPERMPS.html)
with masked indices selecting across the two halves in both directions.
The [VPERMPD](https://intel.github.io/SDM/instruction/VPERMPD.html)
test checks every imm8 twice, once with register data and once with m256.
It also verifies a fault on the second 16-byte read, unchanged state
and a disabled YMM component before the first read. The three instructions
require L=1. For VPERMD and VPERMPS W must be zero. VPERMPD requires
W=1 and an encoded vvvv of 1111. The W=1 VPERMPS case
`C4 E2 F5 16 00` previously returned Unsupported. It now raises #UD
before accessing the data operand.

### Changes to the frozen encoding sweeps

The C1 comparison identified five changed groups, comprising 23 new
encodings. Each ran in four CPL0 configurations with CR4.OSXSAVE
clear. All 92 runs stopped with #UD and zero retired instructions.
For each of the five groups, removing only the new encodings from the
`OD_DUMP_C1_GROUP` output and folding the remaining per-variant digests
gave the previous count and digest, or an empty set for a new group.

| Group | Additions |
| --- | --- |
| 0F AE [64] and [65] | XSAVE and XRSTOR, four memory encodings for each instruction per segment |
| P C5 [64] and [65] | VMOVUPS and VMOVUPD stores, VZEROALL |
| P C5 [67] | VZEROALL |

The main sweep grew from 161,416 to 161,439 encodings. The intentional
list stayed at 3,493. The extra C1 sweep also adds eight REX.W variants
of XSAVE64 and XRSTOR64 per segment. For C2a the ignored writer ran in
an isolated copy. The fixed corpus including decision-2 entries was
unchanged. Only the five groups shown above changed in the reduced
sweep, which now has 3,781 groups. The G0 writer was never run.

The [static fast-step filter](../../crates/od-isa/src/fast_step_static_filter_tests.rs)
has a separate generator. Relative to the original 153,952 decoded
encodings, MOVBE adds 28 and segmented XSAVE and XRSTOR add 20.
The latter are two instructions with FS or GS and five prefix
combinations each. All 20 now decode and have no fast-step handler.
The test passed at 154,000 decodes. The 33,186 admitted instructions
and their digest `2f46080a918962f2` stayed unchanged.

### Architectural checks for the standard XSAVE area

The reference for the standard layout is the [Intel SDM, Vol. 1,
§§13.6–13.8](https://cdrdv2-public.intel.com/671436/253665-sdm-vol-1.pdf).
The size in CPUID.0D.0:EBX describes the enabled state. The instruction
selects individual components using `XCR0 & EDX:EAX`. The two quantities
serve different purposes.

| Component | Standard-format rule |
| --- | --- |
| x87, bit 0 | The x87 environment and the eight logical ST values belong to this component. |
| SSE, bit 1 | Selects the XMM registers. In Long64 the 16 registers occupy bytes 160–415. |
| YMM, bit 2 | Selects the upper halves of the 16 registers in bytes 576–831. |
| MXCSR | XSAVE stores MXCSR and MXCSR_MASK if either bit 1 or 2 is requested. Standard XRSTOR loads MXCSR under the same condition even when the corresponding XSTATE_BV bits are clear. |
| Header | XSAVE merges selected state bits into XSTATE_BV at byte 512. It leaves the rest of the header intact. Standard XRSTOR rejects bits outside XCR0 and nonzero bytes 8–23 of the header. |

The INIT rule is separate from restoring a saved image. Intel's
[processor initialization table](https://kib.kiev.ua/x86docs/Intel/SDMs/252046-071.pdf#page=170)
specifies XCR0=1 at power-on and RESET and preservation of XCR0 at INIT.
At XCR0=1 the guest can set CR4.OSXSAVE and read XCR0 with XGETBV.
Executing VEX SIMD still requires both bits 1 and 2.

On selection of the Windows profile, [Vcpu::set_cpuid](../../crates/od-machine/src/vcpu.rs)
supplies 1 for an unset XCR0 on both the bootstrap processor and
secondary processors. The [AP startup test](../../crates/od-machine/src/ap_legacy_exec.rs)
carries a previously set 7 through INIT, SIPI and the switch to Long64.
The [entry tests](../../crates/od-isa/src/long_mode_entry.rs) also
exercise the opposite case. With the transferred XCR0 set to 1,
XGETBV reports 1 and VXORPS faults with #UD without changing state.
XSETBV enables the same VXORPS at XCR0=7. This isolated instruction
sequence uses a test CPU without a modeled CR4. The AP trampoline
checks CR4.OSXSAVE separately.

The [XSAVE tests](../../crates/od-isa/tests/turbo_xsave.rs) exercise
component selection, initialization and faults. Restoring an initial
x87 component clears FCS and FDS, which a later plain XSAVE verifies
against nonzero destination bytes. With partial CPU state in the
standalone step, only requested components are required. A missing
requested component stops the step before a data access.
The [Turbo tests](../../crates/od-machine/src/turbo/tests.rs) compare
the standard area and the restored CPU state with the general step
in both Relaxed and TSO.

### VEX and legacy SSE exception conditions

The [Intel SDM, Vol. 2A, Tables 2-18 onward](https://cdrdv2-public.intel.com/843847/253666-sdm-vol-2a-dec-24.pdf#page=56)
separates the checks for legacy SSE and VEX. With XCR0=7 and
CR4.OSXSAVE set, clearing CR4.OSFXSR or setting CR0.EM can disallow
legacy XORPS while VXORPS remains available. With CR0.TS set the
enabled VEX operation takes #NM. A disabled OSXSAVE or missing
XCR0.SSE or XCR0.YMM takes priority and produces #UD.

Against the H sources, the new
[control test](../../crates/od-isa/tests/turbo_avx_control.rs)
reproduced #UD on `C5 F8 77` (VZEROUPPER) with CR4.OSFXSR clear,
CR4.OSXSAVE set, CR0.EM clear and XCR0=7. The
[Turbo test](../../crates/od-machine/src/turbo/tests_stage4.rs)
`vex_and_legacy_sse_controls_follow_table_2_18_in_both_memory_orders`
installs separate handlers for #UD and #NM. In both memory orders it
checks the handler address, so agreement on a fault alone is insufficient.
The production Turbo fast-path conditions are unchanged. A case outside
those conditions can still use the general step.

The MXCSR instructions use the same internal operations as their
legacy equivalents. A separate test with address-size override uses
`64 67 C5 F8 AE 50 10` for VLDMXCSR and `65 67 C5 F8 AE 58 10` for
VSTMXCSR. Build H rejected the load at decode. With high bits set
in RAX, the fixed code uses the low 32 bits of the offset and adds
the FS or GS base. It reads or writes exactly four bytes.

During review, VSTMXCSR still reached a second legacy check after the
initial VEX checks. The corrected path keeps the shared store and skips
that second check for VEX. The two MXCSR instructions now have tests
with EM set and OSFXSR clear, and no-access tests for TS, OSXSAVE
and XCR0. The legacy STMXCSR controls still produce #UD. Other tests
exercise VZEROUPPER, VMOVDQU, VADDPS, VPADDD, VPDPBUSD and VPCMPISTRI.

### Four-vCPU guest check of the standard XSAVE area

The [guest probe](data/avx-a73-xsave.c.txt) runs as PID 1 at CPL3 in
the Debian initramfs on the Windows CPU profile. It requests one
logical CPU at a time with sched_setaffinity, checks getcpu, reads
CPUID.1 and CPUID.0D.0 and executes XGETBV. All four CPUs must report
XCR0=7 and both area sizes equal to 832 bytes. The test then uses
XSAVE64 and XRSTOR64 on a 64-byte-aligned stack buffer.

| Error bit in the guest record | Failed check |
| --- | --- |
| 0x01, 0x02 | Affinity request or actual CPU number |
| 0x04, 0x08 | CPUID state or XCR0 |
| 0x10, 0x20 | Save just XMM or just YMM_Hi. Check the other component, MXCSR and MXCSR_MASK, the old header bits and software-owned bytes. |
| 0x40 | Save with a zero mask. The old XSTATE_BV of 5 and the component data must survive. |
| 0x80 | Save both halves and restore the lower half, upper half and full register with XSTATE_BV=7. |
| 0x100, 0x200 | Restore with XSTATE_BV=0. The selected half must become zero and the other half must retain the second pattern. The SSE case also checks MXCSR. |

#### Rebuilding the initramfs

Start in the project root with the firmware and kernel used for the
[previous probe](#firmware-guest-probe-and-xsave-size). Use a new
directory. The ordinary C code uses general registers so the compiler
cannot allocate an XMM temporary across the assembly sequences.
Keep the AVX2 and AVX-VNNI feature bits clear for builds G, H and I.
The check of the selected CPU and the four separate vCPU entries in
the runner report are required even when kernel logging is reduced.

```sh
set -eu
p=$(mktemp -d "$PWD/work/tmp/avx-a73-XXXXXXXX")
python3 -B - "$p" <<'PY'
import sys,pathlib
p=pathlib.Path(sys.argv[1])
d=pathlib.Path('docs/reports/data')
src=(d/'avx-a72e-init.c.txt').read_text()
mark='__asm__(".global _start'
check=' int movbe_ok=1;'
assert src.count(mark)==1 and src.count(check)==1
src=src.replace(mark,(d/'avx-a73-xsave.c.txt').read_text()+'\n'+mark).replace(check," int xsave_ok=feature_ok?a73_xsave_all():0;"+'\n'+check)
src=src.replace('if(!feature_ok || ((leaf1_ecx','if(!feature_ok || !xsave_ok || ((leaf1_ecx')
assert src.count('!xsave_ok')==1
src=src.replace('poweroff:', ' a73_drain_console();\npoweroff:')
(p/'init.c').write_text(src)
recipe=(d/'geekbench-bg64-longpages-prepare.py.txt').read_text().split("target=HERE/'working.raw'")[0]
recipe=recipe.replace('rdinit=/init nokaslr','rdinit=/init nokaslr loglevel=3')
assert "loglevel=3" in recipe
flags="-mavx -mno-avx2 -mmovbe -mgeneral-regs-only"
if flags: recipe=recipe.replace("'-ffreestanding',","'-ffreestanding',"+''.join(repr(s)+',' for s in flags.split()))
(p/'prepare.py').write_text(recipe)
PY
python3 -B "$p/prepare.py"
```

Use the same ESP and seed for each build. Follow the earlier
[boot procedure](#firmware-guest-probe-and-xsave-size) from the
`cp -c` line onward with separate output directories, copying
`esp.raw` and `seed.nv` from the prepared directory. Verify both
real and effective user IDs and nice −5 on the running od-runner
process. Check the full set of 15 lines prefixed with `OD-AVX ` and
a normal shutdown. With the default kernel log level, shutdown
messages sometimes interrupted a CPUID or CPU record even after a
guest delay. Those boots were excluded under
[ISSUE-902](../KNOWN_ISSUES.md#issue-902). Both sides of the comparison
use `loglevel=3` and the same delay. The probe has no timing assertions.

#### Guest results

The [recorded runs](data/avx-a73-xsave.json) contain input and binary
digests, real and effective UID, nice, per-vCPU CPL3 retirement and the
15 serial records for each build. Build G is the MOVBE version above.
Apply the [G to H patch](data/avx-a73-state.patch) to its sources for
the second build. H predates the promoted integer prefix changes.
Build I adds the [H to I patch](data/avx-a73-controls.patch) covering
those encodings, the VEX exception checks, MXCSR addressing and the
additional broadcasts and permutations. Its release digest starts with
`2eb67dfa4f14`. All five patches from `d6d50b5` through I were checked
in both directions against the source snapshots. All three builds used the same
firmware and boot disk, UID 501 and nice −5. The live and final serial
logs were identical within each accepted run.

| Build | XCR0 on CPUs 0–3 | CPUID.0D.0 EBX / ECX | Error on each CPU | MOVBE | Exit |
| --- | --- | --- | --- | --- | --- |
| G | 7 | 832 / 832 | 0x3F0, all six data and restore checks failed | PASS | Shutdown |
| H | 7 | 832 / 832 | 0, all checks passed | PASS | Shutdown |
| I | 7 | 832 / 832 | 0, all checks passed | PASS | Shutdown |

An additional H run ended with a power-down message after the CPU 2
record. The final three records were missing. This run was excluded
even though the VM shut down normally. None of these builds exposed AVX2 or
AVX-VNNI. The test checks guest-visible correctness after Linux has
enabled AVX. It does not measure throughput or observe the value of
XCR0 before Linux starts.

### AVX-VNNI dispatch diagnostic

The [AVX-VNNI candidate spec](data/avx-a73-rip-hit.json) names 16
instructions in the [local Geekbench executable](#artifact-and-dispatch-boundary).
It uses the same ELF hash and no-ASLR load bias as the previous
15-point fallback diagnostic. These are alternative specs. The runner
accepts at most 16 addresses in a single capture.

| Evidence sought | ELF addresses |
| --- | --- |
| AVX-VNNI predicate, handler selection and alternate AVX2 predicate | 0x4f6f1c, 0x4f6f60, 0x4f6f69 |
| Call from the AVX-VNNI handler and entry to the kernel | 0x4fbf9c, 0x5445e0 |
| VPMOVSXBD, VPBROADCASTD and two VPMULLD sources | 0x544780, 0x544937, 0x544a5b, 0x544a6f |
| VPDPBUSDS in two loop bodies | 0x545453, 0x545765 |
| VPMOVSXDQ, VPMULDQ, VPERM2I128, VINSERTI128 and VPSLLVD | 0x5458f0, 0x545908, 0x545921, 0x54592c, 0x54593c |

GNU objdump 2.47.20260726 provided the instruction boundaries. All
16 byte strings were also checked against executable, file-backed
ELF segments. Each instruction fits in one 4 KiB page. The relative
call at 0x4fbf9c resolves to 0x5445e0. A hit on the predicate alone
cannot establish that the handler or either loop executed.

Copy the spec to a fresh run directory as below. Both the ELF path
and the new sidecar path resolve from the directory of that copy.

```sh
run=$(mktemp -d "$PWD/work/debian-bench/runs/a73-rip-check-XXXXXXXX")
cp docs/reports/data/avx-a73-rip-hit.json "$run/rip-hit-spec.json"
```

For the [negative control](data/avx-a73-rip-check.json), add
`--rip-hit-spec "$run/rip-hit-spec.json"` to the four-vCPU firmware
command for build H and the [XSAVE guest](#four-vcpu-guest-check-of-the-standard-xsave-area).
This initramfs does not run Geekbench. od-runner validated the ELF
and wrote all 64 address and vCPU pairs. Both retirement counters
were zero in every row. No counter overflowed. The CPU checks passed,
all 15 guest records were present and the VM shut down normally. An
earlier boot with incomplete console records was excluded.

The negative control checks the input and result format. It cannot
verify the actual load bias of a Geekbench process. For a target run,
use the [isolated network, no-ASLR procedure](../testing/DEBIAN_BENCH.md)
with this spec in place of the fallback list. Require a matching process
map and runtime instruction bytes. Keep any timing run separate because
the hit diagnostic disables block links.

### Paired AVX2 and AVX-VNNI probe

[The guest check](data/avx-a73-candidate.c.txt) pins the same process to
CPUs 0–3 in turn. Each iteration checks the actual CPU with getcpu,
reads the feature leaves and obtains XCR0 on that CPU. Mixed feature
bits, a failed affinity change or a mix of PASS and SKIP are errors.
The positive case uses explicit VEX bytes. In particular, the byte
dot products take unsigned bytes from the first multiplicand and signed
bytes from the second. The scalar checks distinguish low-32-bit wrap
from signed saturation for both byte and word products.

[Results and input digests](data/avx-a73-candidate.json) cover two isolated
release builds. I is the G → H → I snapshot above. J copied I without
build outputs. Comparing all 15,865 source tree files found only two
changed constants in `crates/od-isa/src/cpuid.rs`. J added bit 5 to
`WINDOWS_LEAF7_EBX` and set `WINDOWS_LEAF7_1_EAX` to `1 << 4`.
Build both with `cargo build --offline --release -p od-runner`.
No AVX-VNNI-INT8 bit is involved.

| Build | CPUID 7.0 EBX | CPUID 7.1 EAX | CPU 0–3 | Direct retirements | General step |
| --- | --- | --- | --- | ---: | ---: |
| I | 0x20000108 | 0 | 4 SKIP | 0 | 0 |
| J | 0x20000128 | 0x10 | 4 PASS | 8 | 44 |

Both boots reported XCR0=7, 832 bytes for the save area and four
successful XSAVE checks. Both passed the MOVBE self-test. Each VM
shut down cleanly with all 19 expected serial records and matching
live and final logs. The host recorded effective and real UID 501
and nice −5 on each runner. Earlier attempts with interrupted console
records were discarded. An initial test had the two byte sources
reversed at the call site. The first byte dot product failed on every
CPU and independent review confirmed the probe error. Both recorded
boots use the corrected test.

The RIP diagnostic checked 13 distinct instructions on each of the
four CPUs. J retired each exactly once with matching runtime bytes.
VPDPBUSD and VPDPWSSD used the direct path. Both saturating forms,
the XMM and YMM VPMOVSXBD, and the seven other YMM instructions
VPMOVSXDQ, VPMULLD, VPMULDQ, VPSLLVD, VPBROADCASTD, VPERM2I128
and VINSERTI128 used the general step. No counter overflowed.
All 52 pairs were unobserved in I. This is an instruction check.
The counts cannot rank application hotspots or quantify speedup.

#### Reproducing the paired probe

Use the firmware and kernel from the [XSAVE check](#four-vcpu-guest-check-of-the-standard-xsave-area).
The following changes to the initramfs recipe keep the check at a
fixed virtual address away from low addresses also visited during
boot. Using the original base of 2 MiB gave unrelated byte mismatches
on CPU 0, including in the control.

```sh
set -eu
p=$(mktemp -d "$PWD/work/tmp/avx-a73-pair-XXXXXXXX")
python3 -B - "$p" <<'PY'
import sys,pathlib
p=pathlib.Path(sys.argv[1])
d=pathlib.Path('docs/reports/data')
src=(d/'avx-a72e-init.c.txt').read_text()
mark='__asm__(".global _start'
check=' int movbe_ok=1;'
assert src.count(mark)==1 and src.count(check)==1
src=src.replace(mark,(d/'avx-a73-xsave.c.txt').read_text()+'\n'+(d/'avx-a73-candidate.c.txt').read_text()+'\n'+mark).replace(check," int xsave_ok=feature_ok?a73_xsave_all():0;\n int candidate_ok=xsave_ok?a73_candidate_all():0;"+'\n'+check)
src=src.replace('if(!feature_ok || ((leaf1_ecx','if(!feature_ok || !xsave_ok || !candidate_ok || ((leaf1_ecx')
off='!(leaf7_0_ebx&(1U<<5)) && !(leaf7_1_eax&(1U<<4))'
on='(leaf7_0_ebx&(1U<<5)) && (leaf7_1_eax&(1U<<4))'
assert src.count(off)==1 and src.count('!candidate_ok')==1
src=src.replace(off,'(('+off+') || ('+on+'))')
passed=r'else if(leaf1_ecx&(1U<<22)) text("OD-AVX RESULT PASS\n");'
assert src.count(passed)==1
src=src.replace(passed,'else if(candidate_ok==2) text("OD-AVX RESULT SKIP\\n");\n '+passed)
src=src.replace('poweroff:', ' for(int i=0;i<10;i++) a73_drain_console();\npoweroff:')
(p/'init.c').write_text(src)
recipe=(d/'geekbench-bg64-longpages-prepare.py.txt').read_text().split("target=HERE/'working.raw'")[0]
recipe=recipe.replace('rdinit=/init nokaslr','rdinit=/init nokaslr loglevel=3')
recipe=recipe.replace("'-static','-e'", "'-static','--image-base=0x38000000','-e'")
assert "loglevel=3" in recipe and "--image-base=0x38000000" in recipe
flags="-mavx -mno-avx2 -mmovbe -mgeneral-regs-only"
if flags: recipe=recipe.replace("'-ffreestanding',","'-ffreestanding',"+''.join(repr(s)+',' for s in flags.split()))
(p/'prepare.py').write_text(recipe)
PY
python3 -B "$p/prepare.py"
```

Disassemble `$p/init` with GNU objdump using `-d -M intel --insn-width=16`.
Create a fresh RIP spec for each boot. Use that executable's absolute
path, its SHA-256, zero load bias and a new output path. For each row
in `counts_per_vcpu_identical`, convert the hexadecimal ELF address to
an integer and use the recorded bytes, form tag and symbol
`a73_candidate_math`. Confirm the addresses in the new disassembly
if the compiler or linker differs. Run the same four-vCPU firmware
command as above with `--rip-hit-spec` pointing to the fresh spec.
Check the CPU affinity and all 52 pairs individually before accepting
the identical per-CPU counts.

### Executable selected by the launcher

On J, the kernel logged the start of `/opt/geekbench/geekbench_avx2`.
The old probe waited for `/opt/geekbench/geekbench_x86_64`.
Geekbench 6.3.0 also rejected `--multi-core` on this installation
because it requires Pro. The script reported launch failure and
status 2. That boot did not measure the kernel. The first list of
addresses in this report applies only to the x86_64 ELF.

The [AVX2 executable spec](data/avx-a73-rip-hit-avx2.json) pins SHA-256
`237d0a6de07971dbed166f8173070fefa14aefb19c02d1890c10673b594e4c0d`.
GNU objdump and an independent byte comparison against its executable
PT_LOAD segments verified every instruction boundary and byte sequence.
All addresses in the table are ELF virtual addresses.

| Evidence sought | ELF addresses in geekbench_avx2 |
| --- | --- |
| AVX-VNNI predicate call, then AVX-VNNI or AVX2 vtable selection | 0x503680, 0x5036c4, 0x503708 |
| Call from the AVX-VNNI handler and entry to gemmNT_lowp_avxvnni | 0x508878, 0x545900 |
| VPMOVSXBD m64, VPBROADCASTD register and VPMULLD register and m256 | 0x545aa0, 0x545c57, 0x545d7b, 0x545d8f |
| VPDPBUSDS in two loop bodies | 0x546773, 0x546a85 |
| VPMOVSXDQ m128, VPMULDQ, VPERM2I128, VINSERTI128 and VPSLLVD | 0x546c10, 0x546c28, 0x546c41, 0x546c4c, 0x546c5c |

The predicate at 0x5ed190 reads byte 10 of the feature object. Its
constructor checks XCR0 mask 6 at 0x5ed747 and, when leaf 7 is
available, selects bit 4 of subleaf 1 EAX at 0x5ed76e–0x5ed77e.
The false branch at 0x503687 leads to the AVX2 handler. The call at
0x508878 resolves to 0x545900. These addresses identify the alternative
paths statically. Observing the selected executable alone cannot
establish execution of either loop.

#### Bounded guest observations

The [startup evidence](data/avx-a73-elf-checks.json) separates an
[instruction list for program startup](data/avx-a73-entry-avx2.json)
from the 16 addresses selected for the kernel. All three boots ran the
stock `geekbench6 --cpu` launcher under `unshare --net` and
`setarch --addr-no-randomize`. The launcher chose the executable on its
own. In each boot the guest verified the SHA-256 of the expected file,
found the exact process and recorded an executable offset-zero mapping
with personality 0x40000 and start address 0x555555400000. Live COM1
and final COM1 matched. All runners used UID 501, nice −5, four vCPUs,
4096 MiB guest RAM and quantum 65536.

| Build | Executable selected | Instruction limit | Nonzero address and CPU pairs | Observation |
| --- | --- | ---: | ---: | --- |
| I | geekbench_x86_64 | 12,600,000,000 | 0/64 | No observed hits on the x86_64 kernel list |
| J | geekbench_avx2 | 12,600,000,000 | 6/52 | Entry and feature detection executed on CPU 2 |
| J | geekbench_avx2 | 28,000,000,000 | 0/64 | No observed hits on the AVX2 kernel list |

The six matching retirements were the executable entry, constructor
entry, AVX2 flag store, XCR0 check call, CPUID 7.1 call and AVX-VNNI
flag store. Each instruction retired once through Turbo with matching
runtime bytes. The counters establish execution of those instructions,
not the values returned by CPUID. The paired instruction probe above
checks those values independently.

All three runs exhausted their specified budgets. The runner returned 5
and the wrapper returned 1 as expected for an incomplete run. None
reached the Multi-Core stop sequence. The experiment confirms that the
launcher changes ELF. It gives no evidence that either GEMM loop ran.
No time comparison or decision to change the default profile follows.

To repeat the check, use the [RIP diagnostic procedure](../testing/DEBIAN_BENCH.md)
with the listed spec copied into a fresh run directory, the stated
instruction budget, the corresponding release runner and `--com1-live`.
Use a rebuilt diagnostic image. The local Docker daemon was unavailable
during this check. The test instead used an APFS clone of the
`out-geekbench-rip-hit-multicore-fullcpu2-20261222` firmware disk and
replaced only the project-owned `/bench/run.sh` file in that clone.
The source was a contiguous 13,083-byte script at offset 81,952,768,
SHA-256 `c599a5803a33d75e7d0585bf3161770b8619f29a3ce9abfb97b0f040a8c10ee3`.
The replacement used the preamble, rip-hit arm, default arm and
shutdown code from the [image builder](../../tools/build/make_debian_bench.py)
with space padding to the same file size. The recorded hash refers to
the version before progress reporting during the marker wait.
The original disk and all Geekbench files were unchanged.

### Single-Core dispatch and Ray Tracer

The [longer diagnostic run](data/avx-a73-dispatch.json) used J, the
[same AVX2 address list](data/avx-a73-rip-hit-avx2.json) and the
same image procedure as the bounded runs, with the progress-reporting
script. Set `OD_WINDOWS_2P_QUANTUM=65536`, four vCPUs, live COM1,
a 6,000,000,000,000 instruction budget and nice −5 as UID 501.
The launcher started `geekbench_avx2` with PID 252. The executable
hash, load bias and observed instruction bytes matched. Of the 64
address and vCPU pairs, 30 had hits, all on vCPUs 0 and 1. No counter
overflowed. The table sums the four counters at each listed ELF address.

| ELF address | Operation | Turbo | General step |
|---|---|---:|---:|
| 503680 | Call AVX-VNNI predicate | 52 | 0 |
| 5036c4 | Select AVX-VNNI handler | 52 | 0 |
| 503708 | Select alternate AVX2 handler | 0 | 0 |
| 508878, 545900 | GEMM call and entry, each | 4,160 | 0 |
| 545aa0 | VPMOVSXBD m64 | 0 | 16,153,920 |
| 545c57 | VPBROADCASTD register | 0 | 4,160 |
| 545d7b, 545d8f | VPMULLD register and m256, each | 0 | 22,863,600 |
| 546773 | VPDPBUSDS first loop | 0 | 405,766,080 |
| 546a85 | VPDPBUSDS second loop | 0 | 934,560 |
| 546c10, 546c28, 546c41, 546c4c, 546c5c | VPMOVSXDQ m128, VPMULDQ, VPERM2I128, VINSERTI128 and VPSLLVD, each | 0 | 91,574,480 |

These observations establish that the application selected the AVX-VNNI
handler. The first Turbo experiment targets VEX.256 register VPDPBUSDS,
with 406,700,640 retirements at these two sites. These counters span the
whole run. They do not measure time spent at a site, all occurrences of a
mnemonic or the contribution of a specific section.

The Single-Core log ends at the fifteenth start, Ray Tracer. Linux reported
a user write fault at address zero at ELF offset `0x43e90a`, error 6.
The guest script reported status 2 and the VM shut down normally after
749,594,206,541 instructions. The wrapper returned 1. The Multi-Core
sequence was absent. The run is ineligible for timing comparisons.

At `0x43e75a` the mesh handler calls `rtcSetNewGeometryBuffer` and at
`0x43e75f` saves RAX in RBX. The faulting instruction after `mov r8d,esi`
is `vmovss [rbx+r8*4],xmm4` (`c4 a1 7a 11 24 83`). The
[Turbo tests](../../crates/od-machine/src/turbo/tests_stage4.rs) compare the
indexed stores with the interpreter at zero and nonzero indices and check
the fault address and absence of a partial write across an unmapped page.
Both memory orders pass. The return value of the buffer call is unobserved.

The state constructor calls `getCPUFeatures` at `0x2376a4d` and stores
the result at offset `0x4cc`. The device constructor loads ISA mask
`0x06007fff` at `0x23717f0` and calls `hasISA` on this field.
Its error arm at `0x2371996` constructs an AVX2 support error using
the message at `0x3d6ec89`. This is the application's composite test.
It includes SSE through SSE4.2, POPCNT, AVX, F16C, RDRAND, AVX2,
FMA, LZCNT, BMI1, BMI2 and state availability for XMM and YMM.
The feature collector tests CPUID.1.ECX bit 30 at `0x236dd96` and
`0x236df09` and can set mask bit `0x200` at `0x236df16`. J reports
`0x3ed83203` in that CPUID register and lacks RDRAND. The predicted
masked result is `0x06007dff`. Testing that branch with a working
instruction and a separate candidate profile is the next check for
[ISSUE-914](../KNOWN_ISSUES.md#issue-914). The fault alone cannot
establish causality.

The [Ray Tracer address list](data/avx-a73-ray-rip-hit.json) distinguishes
the success and error arms of the ISA check, a null geometry argument,
the buffer data path, the exception handler returning zero and the first
two vertex stores. It retains the two VPDPBUSDS sites as controls. All 16
entries were checked against the ELF executable segment. Counts distinguish
paths across calls but do not record pointer values at individual calls.


### RDRAND experiment for the ISA check

Build K starts from J, independently of Jv. The
[diagnostic patch](data/avx-a73-rdrand-k.patch) changes six files out of
15,865 including one CPUID constant. It enables CPUID.1.ECX[30] in
that build only. It leaves the selected AVX2 and AVX-VNNI bits as in J.
The unmodified profile does not advertise RDRAND.

The Long64 register encoding is `0f c7 /6`. The default result is a
dword, `66` selects a word and REX.W selects a qword. REX.B extends
the destination register. LOCK is invalid. Other memory and opcode
extensions retain their own handling. The implementation follows
[Intel's DRNG guide, section 3.3.1](https://www.intel.com/content/www/us/en/developer/articles/guide/intel-digital-random-number-generator-drng-software-implementation-guide.htm)
and the Intel SDM revision 093, volume 2, RDRAND. CF reports success
independently of the generated value. A failed request returns zero
and clears CF. OF, SF, ZF, AF and PF are cleared in either case.
An absent source or a profile with the bit clear retains the engine's
unsupported-instruction result. This distinction matters when checking
the disabled profile.

The ISA step receives a callback. The experimental firmware-board
quantum opens `/dev/urandom` on first use and reads eight bytes per
request. No TPM data or reproducible test seed feeds guest entropy.
This experiment tests availability and instruction semantics only.
It does not emulate a physical entropy circuit. Both privileged code
and user programs use the general step, including Turbo fallback.

The first K boot stopped in the Linux kernel at opcode `0f c7`.
The per-step runtime lost the configured source when reborrowing the
execution context. The patch above preserves it with and without a TSC
callback. The corrected K and control J both reached ACPI shutdown.

The [guest program](data/avx-a73-rdrand.c.txt) pins PID 1 to each vCPU
in turn, checks the actual CPU and computes the feature mask from CPUID
and XGETBV. It checks CF and the remaining arithmetic flags, the preserved
high bits of R10 and the zero extension of R11D. It allows up to ten
attempts per width. A successful zero is valid. No sample values appear
in the [two boot records](data/avx-a73-rdrand-probe.json).

| Build | CPUID.1.ECX | Computed mask | Per-CPU result | Direct / general executions at the three sites |
|---|---|---|---|---:|
| J | 0x3ed83203 | 0x06007dff | 4 SKIP | 0 / 0 |
| K | 0x7ed83203 | 0x06007fff | 4 PASS | 0 / 12 |

Run the [preparation recipe](data/avx-a73-prepare-rdrand.py.txt)
from the repository root with an unused output directory. Use the
single-ESP four-vCPU boot protocol with 2 GiB, TSO, quantum 65,536,
budget 20 billion and nice −5 as UID 501. Select the three `rdrand`
instructions from `complete.asm` with explicit load bias zero.
The recorded ELF places R10W at `0x38001713`, R11D at `0x38001773`
and R12 at `0x380017d3`. The runtime verified the bytes in K.
Each instruction retired once per vCPU without a retry or counter overflow.

Earlier verbose controls had incomplete serial records. The accepted
pair uses compact records, a final drain and identical live and final
transcripts within each boot. [ISSUE-902](../KNOWN_ISSUES.md#issue-902)
remains relevant. The mask computed by the test supports the prediction
for the device constructor. Proving the application's branch choice
requires its own runtime counters.

### RDRAND source at the host boundary

The [Kh follow-up](data/avx-a73-rdrand-host.patch) moves the host file
out of the machine layer. The firmware runner opens `/dev/urandom`
once when the selected guest profile already advertises RDRAND. An
open failure stops the loader before guest execution. The board owns
the callback and borrows it for serial and parallel vCPU execution.
A missing callback still means unsupported. A read failure from an
installed callback represents an unsuccessful request and clears CF.
The default profile leaves the bit clear and installs no such source.

The seven ISA tests cover both states of the TSC callback, a disabled
CPUID bit with a source present, CPL3, width and flag effects, and
failure paths. The disabled case verifies zero samples and zero
retirements with RIP, registers, flags and activity unchanged. A success
test starts with the arithmetic flag definition mask clear. A test-only
profile selects RDRAND inside the ISA unit tests. The production profiles
do not use that test variant.

The first host integration looked at the initial board profile before
the unified loop selected its CPU model. That boot again stopped at
opcode `0f c7`. The runner now queries the profile selected by
`UnifiedGuest`, falling back to the board profile for a firmware-only
loop. The [corrected parallel run](data/avx-a73-rdrand-host-probe.json)
used the original probe ELF. It reached shutdown with four PASS
records and one retirement at each of the three sites per vCPU.
A second [interleaved boot](data/avx-a73-rdrand-interleaved.json)
omitted `--parallel` and the counter specification. The runner reported
a quantum of 4,096 instructions. All four pinned checks and the final
record passed before shutdown. The failed integration attempt and
these two checks carry no timing claim.

The reduced C1 sweep now recognizes exactly 18 RDRAND encodings.
The [shared list](../../crates/od-isa/tests/cpl3_sweep/mod.rs) combines
prefixes `[]`, `66`, `48`, `47`, `4f` and `66 48` with ModRM
`f0`, `f1` and `f7` after `0f c7`. The historical C1 and C2a
comparisons exclude only these exact new encodings. An independent
set equality check covers the decoder, destination register and operand
width. The disabled-profile unit test runs every encoding at CPL0 and
CPL3 and compares the complete CPU state. None retires or consumes a
sample. The three historical fixture files were byte-identical to the
snapshots before this change.

The separate static filter census grew from 154,000 to 154,005 decoded
cases. Five `0f c7 f1` forms with prefixes `[]`, `66`, `40`, `48`
and `66 48` now decode without a fast handler. The 32,208 straight
instructions, 978 transfers, 33,186 admitted cases and their hash are
unchanged.


### Basic AVX arithmetic

The [arithmetic suite](../../crates/od-isa/tests/turbo_avx_arithmetic.rs)
runs ADD, SUB, MUL, DIV, SQRT, MIN and MAX using real VEX encodings.
For each operation the six shapes are PS and PD with 128 and 256 bits
plus SS and SD at L=0. C5 exercises the ordinary register and memory
forms. C4 uses both W values and registers 9–11, including overlapping
sources and destinations. A scalar result check precedes checks of
the remaining XMM bytes inherited from the first source and the
zeroed upper half. Packed SQRT reserves vvvv. The memory tests check
4, 8, 16 and 32 bytes, a fault at the last byte and preservation of
the destination. The 32-byte operation reads two contiguous halves.

The MIN and MAX cases compare bit patterns for both orders of signed
zero and for a quiet or signaling NaN in either source. The tests check
the invalid flag when masked and #XM without destination writeback
when unmasked. A separate test places a denormal operand and a
signaling NaN in the same or opposite YMM halves.

The [VCVTDQ2PD test](../../crates/od-isa/tests/turbo_avx.rs)
`a7_3_vcvtdq2pd_exact_widening_width_wig_and_high_registers`
checks the narrower m64 and m128 reads, both W values, XMM10 as
register source and XMM9 or YMM9 as destination. A fault on the last
source byte leaves the state unchanged. Invalid vvvv raises #UD
before any operand read. These results address the open arithmetic
and widening cells in the early worksheets. They concern Long64.
They do not certify a separate feature family or Compatibility32.

### A7.3 verification on 26 December

The final ISA run passed 5,473 tests in 41 targets, with eight ignored.
Use the [A7.2e selection](#a72e-verification-on-26-december) and append
`turbo_avx_addr32_remaining`, `turbo_avx_segments`, `turbo_xsave` and
`turbo_avx_arithmetic` to `targets`. Formatting, workspace all-targets
checking offline and the layout check passed. Existing compiler warnings
remain. All machine tests below ran with the same environment settings
as the ISA tests.

The selected machine suites passed 940 tests with 19 ignored. Both
feature configurations passed the same 26 focused tests each.
The Debian bench wrapper passed 51 tests, including execution of the
guest marker parser against a fixed log, additional markers and a
read error. The commands for this selection follow.

```sh
cargo test --offline -p od-machine --lib --quiet -- \
  'turbo::tests::' 'turbo::tests_stage4::' 'turbo::tests_cpl3::' 'paged_memory_adapter::tests::' 'cpl3_vector_' \
  'vcpu::tests::' 'ap_legacy_exec::tests::' \
  'restart_after_a_guest_reset_returns_the_processors_to_the_entry_state' 'platform_reset_' 'cold_reset_zeroes_ram'
for feature in turbo-weak-order turbo-frame-pointer; do
  cargo test --offline -p od-machine --lib --quiet --features "$feature" -- \
    movbe_ scalar_load_series vex_addr32_ addr32_vex_fp_ \
    vex_logic_permute_addr32_ vex_wide_groups_addr32_ \
    privileged_fxsave_xsave_match_the_general_step xsave_component_masks \
    xrstor_component_masks vex_segmented_addr32 windows_v2_profile_initializes_xcr0 \
    m1b2_ap_trampoline_sets_cr4_osxsave windows_v2_ vex_and_legacy_sse_controls_follow_table_2_18
done
python3 -B -m unittest discover -s tools/bench -p test_debian_bench.py
```

Independent review caught a signed/unsigned source swap in the guest
probe, initially zero upper halves in some zeroing tests and an unchecked
low scalar result in the C4 alias test. All three corrections passed
repeat review. The two feature bits remain off by default pending the
workload check. Candidate J chooses a different executable and 11 of
the 13 instructions in the standalone probe still use the general step.
A performance decision requires the [A7.4 measurement](../plans/TURBO_AVX.md#a73-проверка-состояния-и-префиксов).

### A7.4 measurement preparation

The [section-window wrapper](../../tools/bench/debian_bench.py) stores
the Multi-Core Asset Compression start and the time from that receipt
to Object Detection. Its original elapsed time still covers Object
Detection to Background Blur. The guest starts the normal launcher.
`--section-window-elf` specifies the expected outcome. For each run
[verify the executable and receipt sequence](../testing/DEBIAN_BENCH.md#чистое-окно-object-detection--background-blur).
A missing manifest on an older x86_64 setup leaves the executable
unverified. Exclude such runs from A7.4 even if both lists of markers
are complete. An expected hash without an observed hash fails verification.

The expanded [wrapper suite](../../tools/bench/test_debian_bench.py)
passed 54 tests. Two distinct synthetic intervals check that the new
field cannot silently reproduce the previous field. Missing, duplicate
and reordered entries, decreasing receipt times, conflicting ELF maps,
wrong hashes and PID zero have negative cases. Independent review found
the PID check was missing in the initial implementation. Repeat review
confirmed its correction. This verifies the measurement code. None of
these synthetic or budget-limited runs qualifies as a timing sample.

### VEX VPDPBUSDS register prototype

Build Jv applies [one routing change](data/avx-a74-vpdpbusds.patch) to
J. A comparison of all 15,865 input files found only that change.
The new match in [Turbo](../../crates/od-machine/src/turbo/jit.rs) covers
VEX.256 register sources. It selects the existing unmasked template
with `evex_encoding: false`, so VEX admission still applies. The dot
product of four byte pairs fits in a signed dword. On each 128-bit half
the template computes the full dot product, then does a single signed
saturating add to the destination. VEX.128 and memory forms retain the
general step. The production profile still leaves both feature bits clear.

The [differential tests](../../crates/od-machine/src/turbo/tests_stage4.rs)
cover `c4 42 1d 51 ce` and `c4 42 15 51 cf`, both saturation limits,
a partial sum above the limit followed by a negative contribution,
unequal values across the halves and overlaps with either source.
Both memory orders check #NM on CR0.TS and #UD priority on invalid XCR0.
Independent review confirmed the admission boundary and arithmetic.

The two memory orders also cover the separate XMM and m256 fallbacks.
One test places the saturating instruction between two ADDPS instructions
that can defer restoration of the ARM floating-point status register.
With QC initially clear or set, both the cold and cached block return
with QC set, no leaked IXC, an empty deferred slot and the same guest
state as the interpreter. This follows the existing saturation contract
for PACKSSWB. Review prompted this test and explicit checks for the
two fallback shapes. All four VPDPBUSDS tests and both indexed VMOVSS
tests passed.

The [Debian probe](data/avx-a74-vpdpbusds-probe.json) repeats the
[13-instruction experiment](#paired-avx2-and-avx-vnni-probe) using
the same guest, firmware, instruction addresses and CPUID on J and Jv.
All 19 guest records matched. Each of the four vCPUs retired the
VPDPBUSDS site once via the general step on J and once directly on Jv.
Totals changed from 8 direct and 44 general to 12 direct and 40 general.
No other site changed path. This verifies routing independently of
timing and does not show an application speedup.

### Measuring the VPDPBUSDS loop

The [one-worker program](data/avx-a74-vnni.c.txt) runs as Debian PID 1
at CPL3. It checks AVX, OSXSAVE, XCR0, AVX2 and AVX-VNNI, pins the worker
to CPU 0 and calls the same function twice. Each call reloads five YMM
registers, executes 4,194,304 iterations and stores eight dwords.
Two pairs of the observed encodings share a dependency on YMM9.
The four instruction addresses in this build are `0x2013e9`, `0x2013ee`,
`0x2013f3` and `0x2013f8`. Both calls check all lanes against scalar
expectations, including positive and negative saturation. The test uses
its own inputs. It does not replicate the mix of operations in GEMM.

Each point starts a new VM with one ESP, four vCPUs, TSO, 2 GiB of RAM
and a 65,536-instruction quantum. The first call includes initial entry
and compilation as well as many warm iterations. The second reuses
the same loop. Neither interval isolates compilation time. The host
polls live COM1 with a requested 0.5 ms sleep and records one monotonic
timestamp per read. Delivery and scheduling affect both endpoints.
A pair of boundaries in the same read invalidates the interval. Live
and final console transcripts must match. The driver checks UID and
real UID 501, nice −5 and the runner process name after exec.

Use the [preparation recipe](data/avx-a74-prepare-vnni.py.txt) from the
repository root. Set `J` and `JV` to the absolute release runner paths
from the routing check. Use a fresh directory for each preparation.
The [VM1 harness](data/vm1-bench.py.txt) supplies the common boot code.

```sh
set -eu
dir="$PWD/work/tmp/avx-a74-vnni-v3-20261227"
python3 -B docs/reports/data/avx-a74-prepare-vnni.py.txt "$dir"
measure_vnni() {
  sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" \
    /opt/homebrew/bin/python3 -B "$dir/bench.py" --a "$J" --b "$JV" \
    --guest-root "$dir/VNNI" --workload VNNI --results "$dir/$1" --sequence "$2"
}
measure_vnni control3 'AS AS AS'
measure_vnni abba1 'AS BS BS AS'
measure_vnni baab1 'BS AS AS BS'
measure_vnni abba2 'AS BS BS AS'
measure_vnni baab2 'BS AS AS BS'
```

The [19 boots](data/avx-a74-vpdpbusds-timing.json) ran on an Apple M3 Max
with 36 GiB of RAM, macOS 26.7.4 and Rust 1.99.0. The separate three-boot
J control ranged from 6,991 to 7,157 ms on first calls and 6,990 to
7,239 ms on warm calls. The table covers the 16 balanced boots.
Each phase contains 16,777,216 VPDPBUSDS operations. Values in brackets
are the minimum and maximum in milliseconds.

| Call | J median [range], ms | Jv median [range], ms | Jv below fastest J | Paired wins |
|---|---:|---:|---:|---:|
| First | 6,988.41 [6,952.34–7,094.16] | 67.03 [65.85–68.37] | 8/8 | 8/8 |
| Warm | 6,976.27 [6,925.08–7,051.79] | 63.90 [62.60–65.29] | 8/8 | 8/8 |

The warm-loop median fell by 99.08% (about 109×). Median host peak RSS
over the full boots was 2,382 MiB for J and 2,372 MiB for Jv with
overlapping ranges. Every phase returned the same eight expected dwords.
The earlier shorter screen was excluded. Review found that its driver
could assign distinct timestamps to lines from one read. The revised
driver uses one timestamp, rejects zero intervals and accepts only AS
and BS. It also removes an inherited saved-run mode that expected a
different directory layout. Repeat review confirmed these changes.

These data support direct execution of this register form in a tight
dependent loop. They cannot establish a speedup for Geekbench, a full
VM or a new CPUID profile. The Multi-Core application comparison still
requires completed runs through the A7.4 markers.

### Five packed AVX2 forms in Turbo

The [Jp change](data/avx-a74-packed.patch) is relative to Jv. The two
release trees had the same 15,865 input files, with changes confined
to `crates/od-machine/src/turbo/jit.rs`. They advertise the same guest
features. The new forms use VEX.256 and the existing AVX state gate.

| Instruction | Newly admitted source | Behavior checked against the general step |
|---|---|---|
| VPMOVSXDQ | m128 | Four signed dwords widen to four qwords. The memory access is exactly 16 bytes. |
| VPMULDQ | YMM | Signed products of the even dwords produce four qwords. |
| VPERM2I128 | YMM | The two selectors and their independent zero bits select the output halves before committing the destination. |
| VINSERTI128 | XMM | Bit 0 selects the half to replace. The other half comes from the first source. |
| VPSLLVD | YMM | The count is an unsigned dword. All counts of at least 32 produce zero. |

The memory form permits an unaligned address. The first draft used
the single-page TLB lookup without first proving the entire span fits
on the page. Review identified the missing check before any timed run.
Jp tests bit 12 of `(linear_address & 0xfff) + 15` before translation.
A crossing goes to the general step before any architectural write.
The same-page load uses the existing 128-bit memory helper and the
TSO load barrier. The [differential tests](../../crates/od-machine/src/turbo/tests_stage4.rs)
also exercise the nine exact encodings observed at `0x546c10` through
`0x546c5c`, register aliases, high registers, zero selectors and count
limits. One observed site per form does not count other sites in the
same loop.

Two independent guest checks used the same Jv and Jp runners.

* In the [four-vCPU probe](data/avx-a74-packed-probe.json), both builds
  returned all 19 expected records. Of 52 checked instructions, direct
  execution rose from 12 to 28 and general steps fell from 40 to 24.
  VPMOVSXDQ uses a register source in this probe and stays general.
  Two Jp boots with truncated serial records were excluded.
* The [short loop](data/avx-a74-packed-rip.json) exercised the memory
  form four times per iteration, VPMULDQ twice and each remaining form
  once. Each of two calls ran two iterations on CPU 0. All nine sites
  had verified bytes, with four retirements each. Jv used 36 general
  steps and Jp used 36 direct executions. All other vCPU counters were
  zero. The aggregate output hash was `0x5e4da10ed4828a06` in both
  calls on both builds.

The initial address layout produced a byte mismatch at `0x20147b`
in both short runs. These runs are excluded. Linking both test variants
at `0x38000000` yielded the recorded set of nine verified addresses
from `0x3800147b` through `0x380014a8` in the short test. The guest
and host expected values were also corrected after changing the source
of VINSERTI128. Dword 4 is 33 with shift count zero.

### Measuring the packed AVX2 loop

The [test program](data/avx-a74-packed.c.txt) keeps the nine operations
inside a loop and stores all nine YMM results once per call after the
loop. It checks all 288 result bytes against constants, then emits a
hash for the host to compare. Both calls execute the same loop on
vCPU 0. Each long call contains 1,300,000 iterations and 11,700,000
packed instructions. Its mix and register dependencies are specific
to this test. As in the VPDPBUSDS experiment, the first call includes
entry and many warm iterations. The second call reuses the translation.

Use the [preparation recipe](data/avx-a74-prepare-packed.py.txt) with
the same host, machine and compiler settings as the VPDPBUSDS experiment.
Set `JV` and `JP` to the absolute release runner paths. The diagnostic
uses two iterations per call and a separate copy of the nine-address
specification for each point. The timing runs have no RIP counters.

```sh
set -eu
dir="$PWD/work/tmp/avx-a74-packed-20261227-v3"
recipe=docs/reports/data/avx-a74-prepare-packed.py.txt
python3 -B "$recipe" "$dir" full
python3 -B "$recipe" "$dir-mini" mini
measure_packed() {
  root="$1"
  run="$2"
  sequence="$3"
  shift 3
  sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" \
    /opt/homebrew/bin/python3 -B "$root/bench.py" --a "$JV" --b "$JP" \
    --guest-root "$root/PACKED" --workload PACKED --results "$root/$run" \
    --sequence "$sequence" "$@"
}
measure_packed "$dir-mini" check1 'AS BS' --rip-hit-spec "$dir-mini/rip-hit-spec.json"
measure_packed "$dir" control3 'AS AS AS'
measure_packed "$dir" abba1 'AS BS BS AS'
measure_packed "$dir" baab1 'BS AS AS BS'
measure_packed "$dir" abba2 'AS BS BS AS'
measure_packed "$dir" baab2 'BS AS AS BS'
```

The [19 boots](data/avx-a74-packed-timing.json) used the same M3 Max
host and 0.5 ms COM1 polling interval as the VPDPBUSDS screen. Three
separate Jv controls ranged from 5,139 to 5,311 ms on the first call
and from 5,111 to 5,231 ms on the second. The table covers the 16
balanced boots. Values in brackets are the minimum and maximum.

| Call | Jv median [range], ms | Jp median [range], ms | Jp below fastest Jv | Paired wins |
|---|---:|---:|---:|---:|
| First | 5,262.08 [5,161.09–5,437.41] | 18.62 [17.41–19.53] | 8/8 | 8/8 |
| Warm | 5,239.01 [5,199.00–5,462.12] | 17.87 [16.71–18.72] | 8/8 | 8/8 |

The median warm duration fell by 99.66% (about 293× for this loop).
Both sides returned all expected results. Median peak RSS across the
whole boots was 2,382 MiB for Jv and 2,374 MiB for Jp. Ranges overlap.
The development host was shared with other work, including test builds
during part of the series. Scheduling and serial delivery limit how
precisely the short intervals can be interpreted. This screen supports
the direct paths for the five forms together. It cannot allocate the
gain to individual operations or predict an application-wide ratio.

### NEON comparison on the same five forms

The [Jn change](data/avx-a74-neon.patch) is relative to Jp. Of 15,865
input files, the ARM64 encoder and Turbo emitter differ. The patch
leaves the memory guard, admission, 128-bit permutations and insertions
unchanged. The [assembler fixture](../../crates/od-jit/src/arm64/a64.rs)
checks the four new encodings against the local assembler.

* VPMOVSXDQ uses SSHLL and SSHLL2 on the two pairs of dwords.
* VPMULDQ extracts even dwords with UZP1, then applies signed SMULL.
* VPSLLVD builds the limit 32 in a vector register and uses unsigned
  UMIN before USHL. This makes every count of at least 32 produce zero,
  including high-bit values whose low byte alone could imply a small or
  negative shift. No instruction in this sequence updates NZCV.

Two initial implementation errors were caught before measurement.
The byte-sized multiply and shift opcodes needed the dword size bits.
The clamp value in a general-purpose register also needed a transfer
to a vector register before DUP. The corrected encodings and six
directed machine tests passed. The [short guest check](data/avx-a74-neon-rip.json)
counted 36 direct executions in both builds and verified all nine
sites and the same output hash.

The first timing attempt with 1,300,000 iterations was discarded.
The driver rejected coincident COM1 endpoints on the third boot of
the first ABBA series. The replacement experiment multiplies the
iteration count by ten on both sides. Each call now contains 117,000,000
packed instructions. The timer, result checks, host and machine
settings are unchanged. To reproduce, use the same `measure_packed`
function with `JV` set to the Jp executable and `JP` to the Jn
executable. Prepare the input and run the following sequences.

```sh
dir="$PWD/work/tmp/avx-a74-neon-20261227"
sed 's/else 1_300_000$/else 13_000_000/' docs/reports/data/avx-a74-prepare-packed.py.txt |
  python3 -B - "$dir" full
measure_packed "$dir" n-control3 'AS AS AS'
measure_packed "$dir" n-abba1 'AS BS BS AS'
measure_packed "$dir" n-baab1 'BS AS AS BS'
measure_packed "$dir" n-abba2 'AS BS BS AS'
measure_packed "$dir" n-baab2 'BS AS AS BS'
```

The [19 replacement boots](data/avx-a74-neon-timing.json) returned the
same 288 result bytes in every phase. The three separate Jp controls
ranged from 172.49 to 177.35 ms on first calls and 169.40 to 172.37 ms
on warm calls. The other 16 boots gave the following results.

| Call | Jp median [range], ms | Jn median [range], ms | Jn below fastest Jp | Paired wins |
|---|---:|---:|---:|---:|
| First | 173.66 [171.78–181.33] | 101.72 [98.33–104.31] | 8/8 | 8/8 |
| Warm | 170.60 [168.77–173.28] | 97.10 [95.90–102.07] | 8/8 | 8/8 |

The NEON implementation reduced median warm time by 43.09% relative
to the first direct implementation. Median peak RSS across the boots
was 2,379 MiB for Jp and 2,383 MiB for Jn with overlapping ranges.
This result supports keeping the NEON version. The test length differs
from the preceding Jv versus Jp comparison. Their absolute times cannot
be combined into a measured application speedup.

### AVX2 products and byte widening

[Jm](data/avx-a74-products.patch) adds four VEX.256 forms to Jn. The
isolated release inputs differ in the ARM64 encoder and Turbo emitter
only. The [application counters](#single-core-dispatch-and-ray-tracer)
identified 22,863,600 general steps at each of two VPMULLD addresses
and 16,153,920 at a VPMOVSXBD address. VPBROADCASTD ran 4,160 times
at the sampled setup site. It is included in the setup of this test.
There is no separate timing claim for the broadcast.

* VPMULLD uses a pair of NEON MUL operations on four dwords each.
  For m256, the emitter checks the page offset plus 31 before using a
  single host translation for two 16-byte reads. It retains the TSO
  load barriers. A crossing leaves the block before either load.
* VPMOVSXBD reads exactly eight bytes through the scalar load path.
  SSHLL first expands signed bytes to halfwords, then SSHLL and
  SSHLL2 produce the two vectors of four signed dwords.
* VPBROADCASTD duplicates XMM lane zero into both halves. The source
  may be the low half of the destination.

The [guest body](data/avx-a74-products.c.txt) uses one broadcast per
call. Each iteration contains four byte extensions and eight multiplies,
four with register and four with memory sources. The m256 reads start
at offsets 1, 34, 67 and 100 from an aligned table. One register chain
uses the broadcast multiplier `0x81234567`. The other seven chains
multiply by −3. Results wrap modulo 2³². The guest checks 416 bytes
and the [preparation recipe](data/avx-a74-prepare-products.py.txt)
independently computes the expected hash using modular exponentiation.

Use `measure_packed` from the earlier comparison, with `JV` set to the
Jn release runner and `JP` to Jm. The recipe specializes the shared
packed guest and driver in a new directory.

```sh
dir="$PWD/work/tmp/avx-a74-products-20261227-v3"
recipe=docs/reports/data/avx-a74-prepare-products.py.txt
python3 -B "$recipe" "$dir" full
python3 -B "$recipe" "$dir-mini" mini
measure_packed "$dir-mini" routing 'AS BS' --rip-hit-spec "$dir-mini/rip-hit-spec.json"
measure_packed "$dir" control3 'AS AS AS'
measure_packed "$dir" abba1 'AS BS BS AS'
measure_packed "$dir" baab1 'BS AS AS BS'
measure_packed "$dir" abba2 'AS BS BS AS'
measure_packed "$dir" baab2 'BS AS AS BS'
```

The short [routing check](data/avx-a74-products-rip.json) executed the
same 13 instruction addresses on vCPU 0 twice with two iterations per
call. Each load or multiply retired four times and the broadcast twice.
Jn recorded 50 general steps. Jm recorded 50 direct executions and
zero general steps at these addresses. No other vCPU recorded a hit.
Both calls in both guests produced `0xb1ad213c5dca7a5d`. The timing
runs omit all address counters. Each phase includes 12,000,001 target
instructions for 1,000,000 iterations.

All [19 boots](data/avx-a74-products-timing.json) reached shutdown
and returned `0x58727805bea22d1a` for both calls. The three separate
Jn controls took 5,778.29–5,894.25 ms on first calls and
5,779.27–5,874.05 ms on warm calls. On the same M3 Max, with the
same settings and 0.5 ms COM1 polling as the preceding packed tests,
the 16 balanced boots gave the following measurements.

| Call | Jn median [range], ms | Jm median [range], ms | Jm below fastest Jn | Paired wins |
|---|---:|---:|---:|---:|
| First | 5,808.42 [5,775.84–5,900.74] | 12.45 [12.41–13.20] | 8/8 | 8/8 |
| Warm | 5,780.69 [5,729.62–5,870.65] | 12.41 [11.64–13.00] | 8/8 | 8/8 |

Warm time fell by 99.79% for this loop. The short duration of Jm
relative to the serial polling interval limits precision. Median peak
RSS for the full boots was 2,391 MiB for Jn and 2,370 MiB for Jm.
The ranges overlap. This supports keeping the four direct forms
together. The measurements cannot establish how much time they save
in any individual application or separate their contributions.

### Coverage of the sampled instruction sites

The [Turbo tests](../../crates/od-machine/src/turbo/tests_stage4.rs)
now exercise all 11 packed arithmetic, move and shuffle addresses
sampled by the [J diagnostic](data/avx-a73-dispatch.json). The other
five addresses identify dispatch and kernel entry. The tests use
the bytes captured from the ELF and compare the generated code with
the general step under both Relaxed and TSO memory ordering.

| ELF addresses | Forms | Directed test |
|---|---|---|
| 546773, 546a85 | Two VEX.256 VPDPBUSDS register encodings | `vex256_vpdpbusds_register_prototype_saturates_and_matches_step` |
| 546c10, 546c28, 546c41, 546c4c, 546c5c | VPMOVSXDQ m128, VPMULDQ, VPERM2I128, VINSERTI128, VPSLLVD | `measured_gemm_avx2_bytes_execute_directly_at_the_observed_kernel_sites` |
| 545aa0, 545c57, 545d7b, 545d8f | VPMOVSXBD m64, VPBROADCASTD register, VPMULLD register and m256 | `selected_observed_avx2_sites_execute_exact_bytes_in_one_block` |

The final test places four nonadjacent instructions in one block.
The first reads eight bytes at `R10 + R11 − 24`. The second produces
YMM12. The last uses that value and reads 32 bytes at `RBX + RCX × 4`.
All four retire directly and advance RIP by 23 bytes. Separate checks
exercise a dirty multiply source that also names the destination and
a `67` form with nonzero upper bits in RDX. Updating the latter test
required changing the expected route only for VPMULLD. Its three
neighbors retain their original general-step checks.

For a warm first-page TLB entry and a nonadjacent physical second
page, m256 takes one general step. The split reads 8 and 24 bytes.
The m64 form runs through the existing split scalar helper without
a general step. It reads 4 bytes on each page. With an unmapped
second page, both checks require a page fault at the second page
and no modification of either half of the destination. The 11
addresses describe only the sampled forms and access patterns.
They do not establish how often the full application will enter
the generated code on a later build.

### Integrated candidate checks

The isolated build Km combines the host RDRAND source in Kh with
all four Turbo changes. Start with Kh and apply the patches for
[VPDPBUSDS](data/avx-a74-vpdpbusds.patch), [packed AVX2](data/avx-a74-packed.patch),
[NEON](data/avx-a74-neon.patch) and [products](data/avx-a74-products.patch)
in that order. Use the release command above. Of 15,865 release
inputs, only the ARM64 encoder and Turbo emitter differ from Kh.
Both files match Jm byte for byte. The two builds use the same
experimental CPUID profile, which includes RDRAND, AVX2 and AVX-VNNI.

Repeat the [paired instruction probe](#paired-avx2-and-avx-vnni-probe)
and the [RDRAND probe](#rdrand-experiment-for-the-isa-check) without
changing either init binary. The [19 records per accepted boot](data/avx-a74-integrated-probe.json)
include four XSAVE and four vector PASS records, MOVBE and the final
result. Both live transcripts matched the final serial output. Two
earlier Kh boots and one Km boot with truncated console records were
excluded under [ISSUE-902](../KNOWN_ISSUES.md#issue-902).

| Build | CPUID.1 ECX | CPUID.7.0 EBX | CPUID.7.1 EAX | Direct / general for 13 addresses × 4 vCPUs |
|---|---|---|---|---:|
| Kh | 7ed83203 | 20000128 | 00000010 | 8 / 44 |
| Km | 7ed83203 | 20000128 | 00000010 | 36 / 16 |

The four general steps per vCPU on Km are the register forms of
VPMOVSXBD at both vector lengths, VPMOVSXDQ with a register source
and VPDPWSSDS. The measured widening paths use memory sources.
A [separate Km boot](data/avx-a74-integrated-rdrand.json) completed
all 12 RDRAND checks with mask `0x06007fff` on CPUs 0–3. No sample
values are recorded. These boots check compatibility on the VM.
They carry no timing or native x86 claim.

### Admission evidence on 27 December

The following table updates the early [gap ledger](#per-form-ud-fault-and-test-gap-ledger).
Earlier reports of absent instruction families describe the original
inventory. This checkpoint distinguishes implementation, machine
coverage and application evidence.

| Scope | Current evidence | Boundary |
|---|---|---|
| Long64 AVX data movement and arithmetic | [Moves and page boundaries](#packed-moves-and-page-boundaries), [arithmetic](#basic-avx-arithmetic), [MXCSR and exception conditions](#vex-and-legacy-sse-exception-conditions) | Directed encodings and explicit exceptions. The full cross-product of forms and exception priority remains unaudited. |
| AVX2 tables 14-18 to 14-20 | [Family coverage](#current-coverage-of-the-avx2-tables), [widening](#immediate-shifts-and-narrow-widening), [permutations](#broadcasts-and-permutations), [VSIB sign, scale and restart](#vsib-loads-and-restart) | All listed families have a route. Making a route reachable does not certify every encoding or mode. |
| AVX-VNNI | [Four VEX dot products](#four-vex-dot-products) and [application dispatch](#single-core-dispatch-and-ray-tracer) | CPUID.7.1 EAX[4] only. AVX-VNNI-INT8 and AVX-VNNI-INT16 have separate feature owners. |
| Direct ARM64 execution | [11 sampled sites](#coverage-of-the-sampled-instruction-sites) with both memory orders and separate Debian loops | The full-app diagnostic uses a different build. The loops provide no Multi Asset Compression latency or VM-wide estimate. |

The [documented physical x86 stand](../testing/STAND.md) uses an Intel
Core i5-3210M. [Intel's specification](https://www.intel.com/content/www/us/en/products/sku/67355/intel-core-i53210m-processor-3m-cache-up-to-3-10-ghz-rpga/specifications.html)
lists AVX. The processor does not provide the AVX2 and AVX-VNNI
features needed for an independent hardware comparison of those
forms. The [architecture](../ARCHITECTURE.md) calls for physical x86
verification. A suitable AVX2 and AVX-VNNI host and a way to compare
the complete upper YMM state are still needed. At this checkpoint the
regular Windows profile still hid AVX2, AVX-VNNI and RDRAND. The
[development build](#windows-development-build) changes the first two bits.

### Verification on 27 December

Using the same [test selection and environment](#a73-verification-on-26-december),
41 ISA targets passed 5,483 tests with eight ignored. The selected
machine suites passed 956 with 19 ignored. Each of `turbo-weak-order`
and `turbo-frame-pointer` passed 43 focused machine tests. Append these
filters to the earlier feature command.

```text
vpdpbusds vmovss_addr64_scaled_r8 measured_vex256_avx2 measured_gemm_avx2
vpmovsxdq_m128 geekbench_avx2_vnni_kernel_forms vpmulld_m256 vpmovsxbd_m64
vpmulld_memory_destination_aliases_dirty_src1
selected_observed_avx2_sites_execute_exact_bytes_in_one_block
```

The ARM64 assembler fixture, runner profile-selection test and 54
Debian wrapper tests passed. The workspace also passed formatting,
offline all-targets checking and the layout check. Existing compiler
warnings remain.

Independent review identified incorrect high-half and sign-extension
expectations, incomplete second-page data in a split-access test and
an instruction budget that allowed execution beyond the test body.
The corrected tests compare complete vectors and use an exact budget
for successful split reads. The wider regression run caught a stale
fallback expectation for the address-size override. The revised test
keeps the other three cases on the general step and checks both halves
of the direct multiply. The signed VSIB test now distinguishes a true
qword index from a truncated dword.

### Windows development build

On 27 December we enabled AVX2 and AVX-VNNI together in
[OdX8664V2Windows](../decisions/ADR-0013-windows-cpu-profile.md#a74-windows).
This also affects Debian boots with `--guest windows`. RDRAND, AVX-VNNI-INT8
and AVX-VNNI-INT16 remain off. The Linux profiles are unchanged.

Build the runner from the current workspace with the multi-NVMe feature.

```sh
cargo build --release --offline --locked -p od-runner \
  --features od-runner/s8-20-nvme-fixture --target-dir target/install-fixture
```

The test copy in `outputs/avx2-vnni-windows/OpenDesktop.app` uses the
installed UI, VMHost and firmware. Only `Contents/Helpers/od-runner` was
replaced before signing the helper and application locally. The UI
matches after stripping signatures from temporary copies. VMHost and
firmware match byte for byte. The multi-NVMe, firmware digest, plist and
strict signature checks passed. The installed app was left in place.

The [packaged runner check](data/avx-a74-windows-probe.json) used the
same Linux CPL3 probe as the [integrated checks](#integrated-candidate-checks),
the firmware from this bundle, 2 GiB RAM, TSO, four vCPUs, quantum 65,536,
UID 501 and verified nice −5. All 19 serial records matched and the guest
shut down cleanly. On every vCPU leaf 1 ECX was `3ed83203`, leaf 7.0 EBX
was `20000128`, leaf 7.1 EAX was `00000010`, XCR0 was 7 and both reported
XSAVE sizes were 832 bytes. The 13 sites executed once per CPU.
Of 52 instructions, 36 retired in generated code and 16 in the general
step. The counters describe this probe only.

After the CPUID change, 36 CPUID unit tests, 66 ISA integration tests
and 18 targeted machine tests passed. The S2-57 test enumerates all
four declared EBX bits in leaf 7.0. S2-58 issues CPUID 7.0, 7.1 and
7.2 with CR4.OSXSAVE clear and set. Its VADDPS test requires #UD and
unchanged state when OSXSAVE is clear or XCR0 is 1 or 3. With OSXSAVE
set and XCR0 equal to 7, the XMM operation clears the high YMM half.
The final source passed `cargo fmt --all -- --check` and
`cargo check --offline --workspace --all-targets`.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
cargo test --offline -p od-isa --lib -- cpuid
cargo test --offline -p od-isa --test s2_57_cpuid_windows \
  --test s2_58_cpuid_windows --test turbo_avx_control --test turbo_avx_gather \
  --test turbo_avx_vnni --test turbo_xsave
cargo test --offline -p od-machine --lib --quiet -- windows_v2_ \
  measured_vex256_avx2 measured_gemm_avx2 selected_observed_avx2_sites \
  vpdpbusds geekbench_avx2_vnni_kernel_forms vpmulld_m256 vpmovsxbd_m64 \
  vpmovsxdq_m128 vmovss_addr64_scaled_r8 vpmulld_memory_destination_aliases_dirty_src1
```

For manual testing, shut down the old VM and quit the installed app.
From the repository root, run `open -n outputs/avx2-vnni-windows/OpenDesktop.app`
and cold boot Windows. Start with a 64-bit program. The new build has
not booted Windows. [WOW64](../KNOWN_ISSUES.md#issue-916) has a separate
VEX decoder limitation. The [Linux Ray Tracer crash](../KNOWN_ISSUES.md#issue-914)
and [hardware verification](../KNOWN_ISSUES.md#issue-915) remain open.

#### Why the diagnostic took longer

On the same M3 Max, Kh with RIP counters stopped at the owner's request
during Single-Core Asset Compression after 7,653.897 s, before Ray Tracer.
The three older ordinary runs took 5,448.141, 4,963.462 and 4,998.546 s.
Those runs selected a different executable and allowed block links.
The [RIP diagnostic](../testing/DEBIAN_BENCH.md) disables direct and
inline links and returns to the host between blocks.

A short ABBA comparison on identical Kh release binaries used fresh
disk copies, four vCPUs, 4 GiB RAM, TSO, quantum 65,536, UID 501 and
verified nice −5. Each invocation of `boot-firmware` had a 15-billion
instruction budget starting at firmware entry. Only B enabled
`--rip-hit-spec`. All four runs ended with the expected
`budget_exhausted` exit at exactly 15 billion instructions. The
guest scheduler varied the share spent at CPL3.

| Order | RIP counters | Host elapsed (s) | CPL3 instructions |
| --- | --- | ---: | ---: |
| A | off | 35.64 | 9,275,310,628 |
| B | on | 58.36 | 9,395,769,674 |
| B | on | 61.33 | 9,440,269,599 |
| A | off | 35.37 | 9,237,595,791 |

The median rose from 35.505 to 59.845 s (+68.6%). The long
diagnostic was running concurrently. This measures diagnostic overhead
in the early part of the run. It gives no whole-application speedup
or estimate of time to completion.
