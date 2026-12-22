# T41.COM of the dos-sound group: ADPCM blocks of 4, 2.6 and 2 bits (DSP 75h, 77h, 17h), each a 1000 Hz square wave of
# half a second with its reference byte, and an auto-init 4 bit block (48h, 7Dh). Exit code 41, or the failing step.
.include "sb.inc"

# fills `buffer` with a reference byte and `count` bytes of the pattern `a a b b` (or `a b`)
.macro FILL count, a, b
  pushw %cs
  popw %es
  movw $buffer, %di
  movb $0x80, %al
  stosb
  movw $(\count / 4), %cx
1:
  movw $\a, %ax
  stosw
  movw $\b, %ax
  stosw
  loop 1b
.endm

# one block: time constant, DMA of count+1 bytes, the command with length
.macro BLOCK constant, count, command
  DMA8 buffer, (\count + 1), 0x49
  DSP 0x40
  DSP \constant
  DSP \command
  DSP (\count & 0xFF)
  DSP (\count >> 8)
.endm

start:
  SETUP
  # 3: 4 bit at 8000 Hz: two bytes up, two down
  incb step
  FILL 2000, 0x7777, 0xFFFF
  BLOCK 131, 2000, 0x75
  WAIT 1
  # 4: 2.6 bit at 6000 Hz (three samples a byte): one byte up, one down
  incb step
  FILL 1000, 0xFF6D, 0xFF6D
  BLOCK 90, 1000, 0x77
  WAIT 2
  # 5: 2 bit at 8000 Hz: one byte up, one down
  incb step
  FILL 1000, 0xFF55, 0xFF55
  BLOCK 131, 1000, 0x17
  WAIT 3
  # 6: auto-init: two interrupts of a 100 byte block, then stop
  incb step
  DMA8 buffer, 1001, 0x59
  DSP 0x48
  DSP 99
  DSP 0
  DSP 0x7D
  WAIT 5
  DSP 0xDA
  movw $0x4C29, %ax
  int $0x21
SB_END
buffer:
