/* Cross-check probe for the x87 core reference (x87_core_reference.txt).
 *
 * Reads lines of the reference file (only "op fcw operands" before the arrow is used) and prints the
 * same line with the answer of the machine it runs on. Build and run on an Apple Silicon host:
 *   clang -arch x86_64 -O1 -o x87_core_rosetta_probe x87_core_rosetta_probe.c
 *   ./x87_core_rosetta_probe < x87_core_reference.txt > rosetta.txt
 * The binary is x86-64, so Rosetta 2 executes it. Rosetta is a software model of x87, NOT a physical
 * processor: its answers are a cross-check, not an oracle. Lines whose FCW leaves an exception unmasked
 * are skipped (an unmasked exception would raise SIGFPE).
 *
 * Line format: op fcw operands -> results flags cc
 *   operands/results: binary80 as 20 hex digits in memory order; 32/64-bit floats and integers as
 *   numeric hex (8/16 digits). flags = FSW & 0x3f (IE DE ZE OE UE PE), two hex digits.
 *   cc = C3<<3|C2<<2|C1<<1|C0 as one hex digit for fcom/fucom/ftst/fxam/fprem/fprem1,
 *   C1 (0/1) for every other operation. */
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <stdint.h>
#include <unistd.h>

static void hex80(const char *s, unsigned char *o) {
  memset(o, 0, 16);
  for (int i = 0; i < 10; i++) { unsigned v = 0; sscanf(s + 2 * i, "%2x", &v); o[i] = (unsigned char)v; }
}
static void print80(const unsigned char *b) { for (int i = 0; i < 10; i++) printf("%02x", b[i]); }
static unsigned cc4(unsigned sw) { return ((sw >> 8) & 1) | (((sw >> 9) & 1) << 1) | (((sw >> 10) & 1) << 2) | (((sw >> 14) & 1) << 3); }

#define BIN(name, insn) \
  if (!strcmp(op, name)) { \
    __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n " insn "\n fnstsw %[sw]\n fstpt %[r0]\n" \
                     : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)", "st(2)"); \
    kind = 1; }
#define UN(name, insn) \
  if (!strcmp(op, name)) { \
    __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n " insn "\n fnstsw %[sw]\n fstpt %[r0]\n" \
                     : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a) : "memory", "st", "st(1)"); \
    kind = 1; }
#define CONST(name, insn) \
  if (!strcmp(op, name)) { \
    __asm__ volatile("fninit\n fldcw %[cw]\n " insn "\n fnstsw %[sw]\n fstpt %[r0]\n" \
                     : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw) : "memory", "st"); \
    kind = 1; }
#define CMP(name, insn) \
  if (!strcmp(op, name)) { \
    __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n " insn "\n fnstsw %[sw]\n" \
                     : [sw] "=m"(sw) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)"); \
    kind = 2; }
#define FIST(name, insn, ty, var) \
  if (!strcmp(op, name)) { \
    __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n " insn " %[o]\n fnstsw %[sw]\n" \
                     : [sw] "=m"(sw), [o] "=m"(var) : [cw] "m"(cw), [a] "m"(a) : "memory", "st"); \
    kind = 3; width = sizeof(ty) * 2; ival = (uint64_t)(ty)var; \
    if (width < 16) ival &= (1ULL << (width * 4)) - 1; }

int main(void) {
  char line[512];
  alarm(600);
  while (fgets(line, sizeof line, stdin)) {
    char *tok[8]; int nt = 0;
    for (char *p = strtok(line, " \t\r\n"); p && nt < 8; p = strtok(NULL, " \t\r\n")) {
      if (!strcmp(p, "->")) break;
      tok[nt++] = p;
    }
    if (nt < 2) continue;
    const char *op = tok[0];
    unsigned fcwv = (unsigned)strtoul(tok[1], NULL, 16);
    if ((fcwv & 0x3f) != 0x3f) continue;
    uint16_t cw = (uint16_t)fcwv, sw = 0;
    unsigned char a[16], b[16], r0[16], r1[16];
    memset(a, 0, 16); memset(b, 0, 16); memset(r0, 0, 16); memset(r1, 0, 16);
    int kind = 0, width = 0; uint64_t ival = 0;
    int is_fld32 = !strcmp(op, "fld32"), is_fld64 = !strcmp(op, "fld64");
    int is_fild = !strncmp(op, "fild", 4), is_fst = !strncmp(op, "fst", 3) && (op[3] == '3' || op[3] == '6');
    if (!is_fld32 && !is_fld64 && !is_fild && nt > 2) hex80(tok[2], a);
    if (nt > 3 && !is_fld32 && !is_fld64 && !is_fild) hex80(tok[3], b);
    int16_t i16 = 0; int32_t i32 = 0; int64_t i64 = 0; float f32 = 0; double f64 = 0;
    (void)is_fst;
    BIN("fadd", "fadd %%st(1), %%st") else BIN("fsub", "fsub %%st(1), %%st") else
    BIN("fmul", "fmul %%st(1), %%st") else BIN("fdiv", "fdiv %%st(1), %%st") else
    BIN("fscale", "fscale") else
    if (!strcmp(op, "fprem") || !strcmp(op, "fprem1")) {
      if (op[5] == '1')
        __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n fprem1\n fnstsw %[sw]\n fstpt %[r0]\n"
                         : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)");
      else
        __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n fprem\n fnstsw %[sw]\n fstpt %[r0]\n"
                         : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)");
      kind = 5;
    } else
    UN("fsqrt", "fsqrt") else UN("frndint", "frndint") else UN("fchs", "fchs") else UN("fabs", "fabs") else
    CONST("fld1", "fld1") else CONST("fldl2t", "fldl2t") else CONST("fldl2e", "fldl2e") else
    CONST("fldpi", "fldpi") else CONST("fldlg2", "fldlg2") else CONST("fldln2", "fldln2") else CONST("fldz", "fldz") else
    CMP("fcom", "fcom %%st(1)") else CMP("fucom", "fucom %%st(1)") else
    FIST("fist16", "fistps", int16_t, i16) else FIST("fist32", "fistpl", int32_t, i32) else
    FIST("fist64", "fistpll", int64_t, i64) else FIST("fisttp16", "fisttps", int16_t, i16) else
    FIST("fisttp32", "fisttpl", int32_t, i32) else FIST("fisttp64", "fisttpll", int64_t, i64) else
    if (!strcmp(op, "fxtract")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n fxtract\n fnstsw %[sw]\n fstpt %[r0]\n fstpt %[r1]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0), [r1] "=m"(r1) : [cw] "m"(cw), [a] "m"(a) : "memory", "st", "st(1)");
      kind = 4;
    } else if (!strcmp(op, "ftst")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n ftst\n fnstsw %[sw]\n"
                       : [sw] "=m"(sw) : [cw] "m"(cw), [a] "m"(a) : "memory", "st");
      kind = 2;
    } else if (!strcmp(op, "fxam")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n fxam\n fnstsw %[sw]\n"
                       : [sw] "=m"(sw) : [cw] "m"(cw), [a] "m"(a) : "memory", "st");
      kind = 2;
    } else if (!strcmp(op, "fxam_empty")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n fstp %%st(0)\n fxam\n fnstsw %[sw]\n"
                       : [sw] "=m"(sw) : [cw] "m"(cw), [a] "m"(a) : "memory", "st");
      kind = 2;
    } else if (!strcmp(op, "fprem_full") || !strcmp(op, "fprem1_full")) {
      /* Loop until C2 clears; the flags are sticky over all passes. Only C2 (always 0 here) is reported. */
      if (op[5] == '1')
        __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n 1: fprem1\n fnstsw %%ax\n testw $0x400, %%ax\n jnz 1b\n fnstsw %[sw]\n fstpt %[r0]\n"
                         : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)", "ax", "cc");
      else
        __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[b]\n fldt %[a]\n 1: fprem\n fnstsw %%ax\n testw $0x400, %%ax\n jnz 1b\n fnstsw %[sw]\n fstpt %[r0]\n"
                         : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [a] "m"(a), [b] "m"(b) : "memory", "st", "st(1)", "ax", "cc");
      sw &= (uint16_t)~0x4300; sw &= (uint16_t)~0x0200; kind = 5;
    } else if (!strcmp(op, "fld32")) {
      uint32_t u = (uint32_t)strtoul(tok[2], NULL, 16); memcpy(&f32, &u, 4);
      __asm__ volatile("fninit\n fldcw %[cw]\n flds %[x]\n fnstsw %[sw]\n fstpt %[r0]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [x] "m"(f32) : "memory", "st");
      kind = 1;
    } else if (!strcmp(op, "fld64")) {
      uint64_t u = strtoull(tok[2], NULL, 16); memcpy(&f64, &u, 8);
      __asm__ volatile("fninit\n fldcw %[cw]\n fldl %[x]\n fnstsw %[sw]\n fstpt %[r0]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [x] "m"(f64) : "memory", "st");
      kind = 1;
    } else if (!strcmp(op, "fst32")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n fsts %[o]\n fnstsw %[sw]\n"
                       : [sw] "=m"(sw), [o] "=m"(f32) : [cw] "m"(cw), [a] "m"(a) : "memory", "st");
      uint32_t u; memcpy(&u, &f32, 4); kind = 3; width = 8; ival = u;
    } else if (!strcmp(op, "fst64")) {
      __asm__ volatile("fninit\n fldcw %[cw]\n fldt %[a]\n fstl %[o]\n fnstsw %[sw]\n"
                       : [sw] "=m"(sw), [o] "=m"(f64) : [cw] "m"(cw), [a] "m"(a) : "memory", "st");
      uint64_t u; memcpy(&u, &f64, 8); kind = 3; width = 16; ival = u;
    } else if (!strcmp(op, "fild16")) {
      i16 = (int16_t)strtoul(tok[2], NULL, 16);
      __asm__ volatile("fninit\n fldcw %[cw]\n filds %[x]\n fnstsw %[sw]\n fstpt %[r0]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [x] "m"(i16) : "memory", "st");
      kind = 1;
    } else if (!strcmp(op, "fild32")) {
      i32 = (int32_t)strtoul(tok[2], NULL, 16);
      __asm__ volatile("fninit\n fldcw %[cw]\n fildl %[x]\n fnstsw %[sw]\n fstpt %[r0]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [x] "m"(i32) : "memory", "st");
      kind = 1;
    } else if (!strcmp(op, "fild64")) {
      i64 = (int64_t)strtoull(tok[2], NULL, 16);
      __asm__ volatile("fninit\n fldcw %[cw]\n fildll %[x]\n fnstsw %[sw]\n fstpt %[r0]\n"
                       : [sw] "=m"(sw), [r0] "=m"(r0) : [cw] "m"(cw), [x] "m"(i64) : "memory", "st");
      kind = 1;
    } else continue;
    printf("%s %04x", op, fcwv);
    for (int i = 2; i < nt; i++) printf(" %s", tok[i]);
    printf(" -> ");
    unsigned flags = sw & 0x3f;
    if (kind == 1) { print80(r0); printf(" %02x %u\n", flags, (sw >> 9) & 1); }
    else if (kind == 2) printf("%02x %x\n", flags, cc4(sw));
    else if (kind == 3) { printf("%0*llx %02x %u\n", width, (unsigned long long)ival, flags, (sw >> 9) & 1); }
    else if (kind == 5) { print80(r0); printf(" %02x %x\n", flags, cc4(sw)); }
    else if (kind == 4) { print80(r0); printf(" "); print80(r1); printf(" %02x %u\n", flags, (sw >> 9) & 1); }
  }
  return 0;
}
