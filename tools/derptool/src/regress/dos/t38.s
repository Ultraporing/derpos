# T38.COM of the dos-dpmi group (real mode), run on a screen of 800x600: larger VESA modes are not offered and refused, one
# that fits is set. Exit code 38.
.include "dpmi.inc"
.set info, 0x4000
start:
  # 4: the list has 103h (800x600) and not 105h (1024x768)
  movw $0x4F00, %ax
  movw $info, %di
  int $0x10
  lesw info + 14, %si
  xorw %bx, %bx
1:
  movw %es:(%si), %ax
  addw $2, %si
  cmpw $0x105, %ax
  je fail
  cmpw $0x103, %ax
  jne 2f
  incw %bx
2:
  cmpw $0xFFFF, %ax
  jne 1b
  cmpw $1, %bx
  jne fail
  # 5: 105h has no description
  incb step
  pushw %cs
  popw %es
  movw $0x4F01, %ax
  movw $0x105, %cx
  int $0x10
  cmpw $0x014F, %ax
  jne fail
  # 6: and cannot be set
  incb step
  movw $0x4F02, %ax
  movw $0x105, %bx
  int $0x10
  cmpw $0x014F, %ax
  jne fail
  # 7: 103h can
  incb step
  movw $0x4F02, %ax
  movw $0x103, %bx
  int $0x10
  cmpw $0x004F, %ax
  jne fail
  movw $3, %ax
  int $0x10
  EXIT 38
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

step: .byte 4
