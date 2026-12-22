# Shared by the Sound Blaster test programs t41.s and t42.s (real mode): DSP reset, IRQ 7 counted in `irqs`, DMA on
# channel 1 or 5 of a buffer in the program's segment.
.code16
.globl start

.macro DSP value
  movw $0x22C, %dx
  movb $\value, %al
  outb %al, %dx
.endm

.macro SETUP
  xorw %ax, %ax
  movw %ax, %es
  movw $handler, %es:0x3C
  movw %cs, %es:0x3E
  inb $0x21, %al
  andb $0x7F, %al
  outb %al, $0x21
  movw $0x226, %dx
  movb $1, %al
  outb %al, %dx
  movb $0, %al
  outb %al, %dx
  movw $0x22A, %dx
  inb %dx, %al
  cmpb $0xAA, %al
  jne fail
  DSP 0xD1
  cld
  sti
.endm

# the 20 bit address of label `buffer` in EAX
.macro LINEAR buffer
  xorl %eax, %eax
  movw %cs, %ax
  shll $4, %eax
  addl $\buffer, %eax
.endm

# channel 1, `count` bytes of `buffer`, mode (0x49 read for playback, 0x45 write for recording)
.macro DMA8 buffer, count, mode
  movb $5, %al
  outb %al, $0x0A
  outb %al, $0x0C
  movb $\mode, %al
  outb %al, $0x0B
  LINEAR \buffer
  outb %al, $0x02
  movb %ah, %al
  outb %al, $0x02
  shrl $16, %eax
  outb %al, $0x83
  movw $(\count - 1), %ax
  outb %al, $0x03
  movb %ah, %al
  outb %al, $0x03
  movb $1, %al
  outb %al, $0x0A
.endm

# waits until `irqs` reaches `count`
.macro WAIT count
9:
  hlt
  cmpb $\count, irqs
  jb 9b
.endm

.macro SB_END
handler:
  pushw %ax
  pushw %dx
  incb %cs:irqs
  movw $0x22E, %dx
  inb %dx, %al
  movw $0x22F, %dx
  inb %dx, %al
  movb $0x20, %al
  outb %al, $0x20
  popw %dx
  popw %ax
  iretw
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21
irqs: .byte 0
step: .byte 2
.endm
