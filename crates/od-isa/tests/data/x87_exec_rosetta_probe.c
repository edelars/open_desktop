/* Executes the cases of x87_exec_cases_gen.py and prints the final machine state.
 *   clang -arch x86_64 -O1 -o x87_exec_rosetta_probe x87_exec_rosetta_probe.c
 *   python3 x87_exec_cases_gen.py | ./x87_exec_rosetta_probe > x87_exec_rosetta.txt
 * The binary is x86-64 and runs under Rosetta 2 on Apple Silicon: a software x87 model, NOT a physical
 * processor. Each case: FRSTOR the given state (registers are given in physical order R0..R7), set the
 * arithmetic flags, run the instruction bytes (copied into an executable buffer, RDI = the 32-byte memory),
 * then capture AX, RFLAGS and FNSAVE. Output: the input line, " -> ", then
 *   fcw fsw ftw r0..r7 memory ax eflags     (registers whose tag is Empty print as '-')
 * or " -> trap" when the instruction raised a signal. */
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

static sigjmp_buf jb;
static void on_signal(int sig) { (void)sig; siglongjmp(jb, 1); }

struct ctx {                 /* addressed through RDX by the asm below */
  uint8_t img[108];          /* 0:   FRSTOR image */
  uint8_t pad0[4];
  uint16_t ax;               /* 112 */
  uint8_t pad1[6];
  uint64_t flags;            /* 120 */
  uint8_t out[108];          /* 128: FNSAVE image */
};

static int hexn(const char *s, uint8_t *o, int n) {
  for (int i = 0; i < n; i++) { unsigned v; if (sscanf(s + 2 * i, "%2x", &v) != 1) return -1; o[i] = (uint8_t)v; }
  return 0;
}

int main(void) {
  struct sigaction sa; memset(&sa, 0, sizeof sa);
  sa.sa_handler = on_signal; sa.sa_flags = SA_NODEFER;
  sigaction(SIGFPE, &sa, 0); sigaction(SIGILL, &sa, 0); sigaction(SIGSEGV, &sa, 0); sigaction(SIGBUS, &sa, 0);
  static struct ctx c;
  static uint8_t mem[32];
  char line[2048];
  while (fgets(line, sizeof line, stdin)) {
    line[strcspn(line, "\r\n")] = 0;
    char copy[2048]; strcpy(copy, line);
    /* fields separated by " | " */
    char *f[5]; int nf = 0; char *p = copy;
    while (nf < 5) { f[nf++] = p; char *q = strstr(p, " | "); if (!q) break; *q = 0; p = q + 3; }
    if (nf != 5) continue;
    uint8_t prog[64]; int plen = (int)(strlen(f[1]) / 2); hexn(f[1], prog, plen);
    unsigned fcw, fsw, ftw; char regs[8][32];
    if (sscanf(f[2], "%x %x %x %31s %31s %31s %31s %31s %31s %31s %31s", &fcw, &fsw, &ftw, regs[0], regs[1], regs[2],
               regs[3], regs[4], regs[5], regs[6], regs[7]) != 11) continue;
    uint64_t eflags_in = strtoull(f[3], 0, 16) & 0x8d5;
    hexn(f[4], mem, 32);
    int top = (fsw >> 11) & 7;
    memset(&c, 0, sizeof c);
    c.img[0] = fcw & 0xff; c.img[1] = fcw >> 8; c.img[4] = fsw & 0xff; c.img[5] = fsw >> 8;
    c.img[8] = ftw & 0xff; c.img[9] = ftw >> 8;
    for (int st = 0; st < 8; st++) {
      int phys = (top + st) & 7;
      if (regs[phys][0] != '-') hexn(regs[phys], c.img + 28 + 10 * st, 10);
    }
    /* a fresh executable page per case: Rosetta's translation cache must not see rewritten code */
    uint8_t *code = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (code == MAP_FAILED) { perror("mmap"); return 1; }
    memcpy(code, prog, plen); code[plen] = 0xc3;
    uint8_t *mp = mem; uint64_t fl = eflags_in | 2;
    if (sigsetjmp(jb, 1)) { __asm__ volatile("fninit"); printf("trap\n"); munmap(code, 4096); continue; }
    printf("%s -> ", line);
    __asm__ volatile("subq $128, %%rsp\n"
                     "frstor (%%rdx)\n"
                     "pushq %%rsi\n popfq\n"
                     "call *%%rcx\n"
                     "movw %%ax, 112(%%rdx)\n"
                     "pushfq\n popq 120(%%rdx)\n"
                     "fnsave 128(%%rdx)\n"
                     "addq $128, %%rsp\n"
                     : "+D"(mp) : "d"(&c), "c"(code), "S"(fl) : "memory", "cc", "rax");
    unsigned ofcw = c.out[0] | c.out[1] << 8, ofsw = c.out[4] | c.out[5] << 8, oftw = c.out[8] | c.out[9] << 8;
    int otop = (ofsw >> 11) & 7;
    printf("%04x %04x %04x", ofcw, ofsw, oftw);
    for (int phys = 0; phys < 8; phys++) {
      int st = (phys - otop) & 7;
      printf(" ");
      if (((oftw >> (2 * phys)) & 3) == 3) printf("-");
      else for (int i = 0; i < 10; i++) printf("%02x", c.out[28 + 10 * st + i]);
    }
    printf(" ");
    for (int i = 0; i < 32; i++) printf("%02x", mem[i]);
    printf(" %04x %llx\n", c.ax, (unsigned long long)(c.flags & 0x8d5));
    munmap(code, 4096);
  }
  return 0;
}
