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

    /* Send exact normative HELLO seq 1 (Linux, build "probe-1"). */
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

    /* Validate complete CAPS frames, including IEEE CRC32 and contract fields. */
    movabsq $0x00800000, %r14
    xorl %r15d, %r15d
caps_next:
    movq %r14, %rdi
    movl $48, %ecx
    call read_uart_bytes
    movq %r14, %rdi
    movl $2, %r9d
    movl $1, %r10d
    movl $24, %r11d
    call validate_frame
    testl %eax, %eax
    jz caps_crc_rejected
    cmpw $1, 24(%r14)
    jne caps_fields_rejected
    cmpw $0, 26(%r14)
    jne caps_fields_rejected
    cmpl $12, 28(%r14)
    jne caps_fields_rejected
    cmpl $61440, 32(%r14)
    jne caps_fields_rejected
    cmpl $60, 36(%r14)
    jne caps_fields_rejected
    cmpl $0x11223344, 44(%r14)
    jne caps_fields_rejected
    cmpl $0x55667788, 40(%r14)
    jne caps_fields_rejected
    orl $4, %r15d
    jmp caps_accepted
caps_crc_rejected:
    orl $1, %r15d
    jmp caps_next
caps_fields_rejected:
    orl $2, %r15d
    jmp caps_next

caps_accepted:
    /* Keep the validated payload and rejection/acceptance evidence in guest RAM. */
    movabsq $0x00800090, %rdi
    movq 24(%r14), %rax
    movq %rax, 0(%rdi)
    movq 32(%r14), %rax
    movq %rax, 8(%rdi)
    movq 40(%r14), %rax
    movq %rax, 16(%rdi)
    movabsq $0x00800080, %rdi
    movl %r15d, (%rdi)

    /* Read and validate the production TIME_SYNC frame, then record its fields. */
    movabsq $0x00800000, %r14
    movq %r14, %rdi
    movl $48, %ecx
    call read_uart_bytes
    movq %r14, %rdi
    movl $0x10, %r9d
    movl $1, %r10d
    movl $24, %r11d
    call validate_frame
    testl %eax, %eax
    jz invalid_time_sync
    cmpl $0, 28(%r14)
    js invalid_time_sync
    cmpl $0x3b9aca00, 32(%r14)
    jne invalid_time_sync
    cmpl $0, 36(%r14)
    jne invalid_time_sync
    cmpl $1, 40(%r14)
    jne invalid_time_sync
    cmpl $0, 44(%r14)
    jne invalid_time_sync

    movabsq $0x008000b0, %rdi
    movq 24(%r14), %rax
    movq %rax, 0(%rdi)
    movq 32(%r14), %rax
    movq %rax, 8(%rdi)
    movl 40(%r14), %eax
    movl %eax, 16(%rdi)
    movl 44(%r14), %eax
    movl %eax, 20(%rdi)

    /* TIME_SYNC_ACK(seq=1, status=2 no OS time-setting privilege, synthetic offset). */
    movw $0x2f8, %dx
    SEND_BYTE 0x4f
    SEND_BYTE 0x44
    SEND_BYTE 0x41
    SEND_BYTE 0x47
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x11
    SEND_BYTE 0x00
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x10
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x08
    SEND_BYTE 0xf5
    SEND_BYTE 0xca
    SEND_BYTE 0x92
    SEND_BYTE 0xf9
    SEND_BYTE 0x10
    SEND_BYTE 0xbd
    SEND_BYTE 0x21
    SEND_BYTE 0x02
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x80
    SEND_BYTE 0x4d
    SEND_BYTE 0x19
    SEND_BYTE 0xf1
    SEND_BYTE 0xff
    SEND_BYTE 0xff
    SEND_BYTE 0xff
    SEND_BYTE 0xff
    /* Keep the acknowledgement payload for a second independent RAM assertion. */
    movabsq $0x008000d0, %rdi
    movl $2, 0(%rdi)
    movl $0, 4(%rdi)
    movabsq $-250000000, %rax
    movq %rax, 8(%rdi)

    /* Wait for normative SHUTDOWN_REQUEST(seq=2), validate its complete frame and payload. */
    movabsq $0x00800000, %r14
    movq %r14, %rdi
    movl $32, %ecx
    call read_uart_bytes
    movq %r14, %rdi
    movl $0x20, %r9d
    movl $2, %r10d
    movl $8, %r11d
    call validate_frame
    testl %eax, %eax
    jz invalid_shutdown
    cmpl $1000, 24(%r14)
    jb invalid_shutdown
    cmpl $3600000, 24(%r14)
    ja invalid_shutdown
    cmpl $0, 28(%r14)
    jne invalid_shutdown

    /* Retain validated request fields; the host timeout is advisory in this OS-free probe. */
    movabsq $0x008000e0, %rdi
    movq 24(%r14), %rax
    movq %rax, (%rdi)

    /* Normative SHUTDOWN_ACK(status=accepted) and SHUTDOWN_DONE(phase=1), both echo seq 2. */
    movw $0x2f8, %dx
    SEND_BYTE 0x4f
    SEND_BYTE 0x44
    SEND_BYTE 0x41
    SEND_BYTE 0x47
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x21
    SEND_BYTE 0x00
    SEND_BYTE 0x02
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x08
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x69
    SEND_BYTE 0xdf
    SEND_BYTE 0x22
    SEND_BYTE 0x65
    SEND_BYTE 0x28
    SEND_BYTE 0xe1
    SEND_BYTE 0x95
    SEND_BYTE 0x51
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x4f
    SEND_BYTE 0x44
    SEND_BYTE 0x41
    SEND_BYTE 0x47
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x22
    SEND_BYTE 0x00
    SEND_BYTE 0x02
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x08
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0xf7
    SEND_BYTE 0xdf
    SEND_BYTE 0x88
    SEND_BYTE 0xa9
    SEND_BYTE 0x9c
    SEND_BYTE 0x88
    SEND_BYTE 0x51
    SEND_BYTE 0xb6
    SEND_BYTE 0x01
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    SEND_BYTE 0x00
    hlt

invalid_time_sync:
    /* Invalid input is terminal in this exact test fixture; no success ACK is emitted. */
    hlt

invalid_shutdown:
    /* Invalid request is terminal; no success ACK/DONE is emitted. */
    hlt

/* Receive exactly ECX bytes by polling the UART line status register. */
read_uart_bytes:
    movw $0x2fd, %dx
read_uart_wait:
    inb %dx, %al
    testb $1, %al
    jz read_uart_wait
    movw $0x2f8, %dx
    inb %dx, %al
    movb %al, (%rdi)
    incq %rdi
    decl %ecx
    jnz read_uart_bytes
    ret

/* Input RDI=frame, R9D=type, R10D=seq, R11D=payload length; EAX=1 iff exact valid header+CRCs. */
validate_frame:
    movq %rdi, %r14
    cmpl $0x4741444f, 0(%r14)
    jne validate_fail
    cmpw $1, 4(%r14)
    jne validate_fail
    cmpw %r9w, 6(%r14)
    jne validate_fail
    cmpl %r10d, 8(%r14)
    jne validate_fail
    cmpl %r11d, 12(%r14)
    jne validate_fail
    movq %r14, %rsi
    movl $20, %ecx
    call crc32_ieee
    cmpl %eax, 20(%r14)
    jne validate_fail
    leaq 24(%r14), %rsi
    movl %r11d, %ecx
    call crc32_ieee
    cmpl %eax, 16(%r14)
    jne validate_fail
    movl $1, %eax
    ret
validate_fail:
    xorl %eax, %eax
    ret

/* Small tableless IEEE CRC32, checked against the protocol vector by tests. */
crc32_ieee:
    movl $0xffffffff, %eax
crc32_byte:
    testl %ecx, %ecx
    jz crc32_done
    movzbl (%rsi), %edx
    xorl %edx, %eax
    movl $8, %r8d
crc32_bit:
    movl %eax, %edx
    andl $1, %edx
    negl %edx
    shrl $1, %eax
    andl $0xedb88320, %edx
    xorl %edx, %eax
    decl %r8d
    jnz crc32_bit
    incq %rsi
    decl %ecx
    jmp crc32_byte
crc32_done:
    notl %eax
    ret

    .p2align 2
stage11_code_end:
.size _start, stage11_code_end - _start
