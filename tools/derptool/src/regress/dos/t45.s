# T45.COM of the dos-sound group: the MIDI port. A note of 988 Hz through the MPU-401 in UART mode (with running
# status), then the same through the DSP's command 38h, 8 BIOS ticks each. Exit code 45, or the failing step.
.code16
.globl start

.macro OUTB port, value
  movw $\port, %dx
  movb $\value, %al
  outb %al, %dx
.endm

# the MPU-401 has an acknowledge to read
.macro ACKED
  movw $0x331, %dx
  inb %dx, %al
  testb $0x80, %al
  jnz fail
  movw $0x330, %dx
  inb %dx, %al
  cmpb $0xFE, %al
  jne fail
.endm

.macro DSPMIDI value
  OUTB 0x22C, 0x38
  OUTB 0x22C, \value
.endm

start:
  # 2: reset and UART mode are acknowledged, then there is nothing to read
  OUTB 0x331, 0xFF
  ACKED
  OUTB 0x331, 0x3F
  ACKED
  movw $0x331, %dx
  inb %dx, %al
  testb $0x80, %al
  jz fail
  # program 80 (square lead), note 83 on; a note on without velocity ends it
  OUTB 0x330, 0xC0
  OUTB 0x330, 80
  OUTB 0x330, 0x90
  OUTB 0x330, 83
  OUTB 0x330, 127
  call wait
  OUTB 0x330, 83
  OUTB 0x330, 0
  OUTB 0x331, 0xFF
  # 3: the DSP's way
  incb step
  OUTB 0x226, 1
  OUTB 0x226, 0
  movw $0x22A, %dx
  inb %dx, %al
  cmpb $0xAA, %al
  jne fail
  DSPMIDI 0xC0
  DSPMIDI 80
  DSPMIDI 0x90
  DSPMIDI 83
  DSPMIDI 127
  call wait
  DSPMIDI 0x80
  DSPMIDI 83
  DSPMIDI 64
  movw $0x4C2D, %ax
  int $0x21
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

# 8 BIOS ticks
wait:
  movb $0, %ah
  int $0x1A
  movw %dx, %bx
  addw $8, %bx
1:
  movb $0, %ah
  int $0x1A
  cmpw %bx, %dx
  jb 1b
  ret

step: .byte 2
