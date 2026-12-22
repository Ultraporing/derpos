# T36.COM of the dos-dpmi group, started by T35.COM: a DPMI program that ends through INT 21h 4Ch in a real mode call
# (exit code 36), or with an argument from protected mode (37).
.include "dpmi.inc"
start:
  movb 0x80, %al
  movb %al, argument
  TO_PROTECTED
  cmpb $0, argument
  jne 1f
  movw $0x4C24, regs + 28
  movw $0x21, %bx
  REAL 0x0300, regs
  EXIT 2
1:
  EXIT 37

  DPMI_DATA
argument: .byte 0
regs: .fill 50, 1, 0
