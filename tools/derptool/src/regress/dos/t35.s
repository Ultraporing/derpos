# T35.COM of the dos-dpmi group: a real mode program that starts the DPMI program T36.COM twice (EXEC) and goes on after
# each of its two ways to end. Exit code 35.
.include "dpmi.inc"
start:
  movw $0x1000, %bx
  movb $0x4A, %ah
  int $0x21
  movw %cs, block + 4
  # 4: the child ends through a real mode call (36)
  movw $none, block + 2
  call run
  cmpw $36, %ax
  jne fail
  # 5: the child ends from protected mode (37)
  incb step
  movw $some, block + 2
  call run
  cmpw $37, %ax
  jne fail
  EXIT 35
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21
run:
  movw $0x4B00, %ax
  movw $block, %bx
  movw $child, %dx
  int $0x21
  jc fail
  movb $0x4D, %ah
  int $0x21
  ret

  DPMI_DATA
step: .byte 4
child: .asciz "T36.COM"
none: .byte 0, 13
some: .byte 2
  .ascii " x"
  .byte 13
block: .fill 7, 2, 0
