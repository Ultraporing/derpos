# T42.COM of the dos-sound group (run with `dos -m` and a silent input): records 8 bit by DSP 24h and 16 bit by B8h on
# DMA 5; both buffers must be silence afterwards. Exit code 42, or the failing step.
.include "sb.inc"

start:
  SETUP
  # 3: 8 bit, 800 samples at 8000 Hz
  incb step
  pushw %cs
  popw %es
  movw $buffer, %di
  movw $1000, %cx
  movb $0x11, %al
  rep stosb
  DMA8 buffer, 800, 0x45
  DSP 0x40
  DSP 131
  DSP 0x24
  DSP 0x1F
  DSP 0x03
  WAIT 1
  movw $buffer, %si
  movw $800, %cx
1:
  lodsb
  cmpb $0x80, %al
  jne fail
  loop 1b
  # the byte behind the block is untouched
  cmpb $0x11, buffer + 800
  jne fail
  # 4: 16 bit signed mono, 400 samples at 11025 Hz on channel 5 (word addresses)
  incb step
  movw $buffer, %di
  movw $500, %cx
  movw $0x1111, %ax
  rep stosw
  movb $5, %al
  outb %al, $0xD4
  outb %al, $0xD8
  movb $0x45, %al
  outb %al, $0xD6
  LINEAR buffer
  shrl $1, %eax
  outb %al, $0xC4
  movb %ah, %al
  outb %al, $0xC4
  shrl $15, %eax
  andb $0xFE, %al
  outb %al, $0x8B
  movb $(399 & 0xFF), %al
  outb %al, $0xC6
  movb $(399 >> 8), %al
  outb %al, $0xC6
  movb $1, %al
  outb %al, $0xD4
  DSP 0x42
  DSP 0x2B
  DSP 0x11
  DSP 0xB8
  DSP 0x10
  DSP (399 & 0xFF)
  DSP (399 >> 8)
  WAIT 2
  movw $buffer, %si
  movw $400, %cx
2:
  lodsw
  testw %ax, %ax
  jnz fail
  loop 2b
  movw $0x4C2A, %ax
  int $0x21
SB_END
.balign 2
buffer:
