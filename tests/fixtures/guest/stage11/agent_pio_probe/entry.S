.section .text.entry,"ax",@progbits
.global _start
.global stage11_code_end
.type _start,@function
_start:
    /* Configure COM2 for 8N1, divisor 1. */
    movw $0x2fb, %dx
    movb $0x83, %al
    outb %al, %dx
    movw $0x2f8, %dx
    movb $1, %al
    outb %al, %dx
    movw $0x2f9, %dx
    xorb %al, %al
    outb %al, %dx
    movw $0x2fb, %dx
    movb $3, %al
    outb %al, %dx

    /* Receive two bytes by polling LSR.DR and save them at GPA 0x00800000. */
    movabsq $0x00800000, %rdi
    movw $0x2fd, %dx
1:
    inb %dx, %al
    testb $1, %al
    jz 1b
    movw $0x2f8, %dx
    inb %dx, %al
    movb %al, (%rdi)
    incq %rdi

    movw $0x2fd, %dx
2:
    inb %dx, %al
    testb $1, %al
    jz 2b
    movw $0x2f8, %dx
    inb %dx, %al
    movb %al, (%rdi)

    /* Send a fixed response through COM2, then stop. */
    movw $0x2f8, %dx
    movb $'O', %al
    outb %al, %dx
    movb $'K', %al
    outb %al, %dx
    hlt
stage11_code_end:
.size _start, stage11_code_end - _start
