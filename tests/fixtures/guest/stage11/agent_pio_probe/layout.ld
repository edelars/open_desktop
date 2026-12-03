OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

SECTIONS
{
    . = 0;
    .text :
    {
        KEEP(*(.text.entry))
    }
    ASSERT(_start == 0, "probe entry must start at byte zero")
    ASSERT(stage11_code_end - _start <= 0x1000, "probe must fit in one page")
}
