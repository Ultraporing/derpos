# T46.COM of the dos-sound group: MIDI controllers. A bent note is unbent by CC121, stays through "all notes off" while
# the pedal holds it (8 BIOS ticks) and ends with the next CC121. A DSP message in the middle of an MPU-401 one must
# not disturb it. Exit code 46, or the failing step.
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
  OUTB 0x331, 0x3F
  ACKED
  # square lead, bent up two semitones
  OUTB 0x330, 0xC0
  OUTB 0x330, 80
  OUTB 0x330, 0xE0
  OUTB 0x330, 0x7F
  OUTB 0x330, 0x7F
  # note 81 (880 Hz), with a program change of the DSP between its status and data
  OUTB 0x330, 0x90
  DSPMIDI 0xC1
  DSPMIDI 5
  OUTB 0x330, 81
  OUTB 0x330, 127
  # reset the controllers, pedal down, key up, all notes off
  OUTB 0x330, 0xB0
  OUTB 0x330, 121
  OUTB 0x330, 0
  OUTB 0x330, 64
  OUTB 0x330, 127
  OUTB 0x330, 0x80
  OUTB 0x330, 81
  OUTB 0x330, 64
  OUTB 0x330, 0xB0
  OUTB 0x330, 123
  OUTB 0x330, 0
  call wait
  OUTB 0x330, 121
  OUTB 0x330, 0
  call wait
  movw $0x4C2E, %ax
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
