.section .text.entry,"ax",@progbits
.global _start
.global stage11_code_end
.type _start,@function

.macro SEND_BYTE value
    movb $\value, %al
    outb %al, %dx
.endm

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

    /* Send the normative HELLO frame (seq 1, Linux, build "probe-1"). */
    movw $0x2f8, %dx
    SEND_BYTE 0x4f
    SEND_BYTE 0x44
    SEND_BYTE 0x41
    SEND_BYTE 0x47
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x17
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x84
    SEND_BYTE 0xa3
    SEND_BYTE 0xa0
    SEND_BYTE 0x7f
    SEND_BYTE 0xe5
    SEND_BYTE 0x63
    SEND_BYTE 0xdd
    SEND_BYTE 0xc3
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x0f
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0xf0
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x02
    SEND_BYTE 0x00
    SEND_BYTE 0x07
    SEND_BYTE 0x00
    SEND_BYTE 0x70
    SEND_BYTE 0x72
    SEND_BYTE 0x6f
    SEND_BYTE 0x62
    SEND_BYTE 0x65
    SEND_BYTE 0x2d
    SEND_BYTE 0x31

    /* Read and preserve the complete CAPABILITIES response from host COM2. */
    movabsq $0x00800000, %rdi
    movl $capabilities_frame_size, %r12d
2:
    movw $0x2fd, %dx
3:
    inb %dx, %al
    testb $1, %al
    jz 3b
    movw $0x2f8, %dx
    inb %dx, %al
    movb %al, (%rdi)
    incq %rdi
    decl %r12d
    jnz 2b
    hlt

    .p2align 2
stage11_code_end:
.size _start, stage11_code_end - _start

.equ capabilities_frame_size, 48
