# T31.COM / T31W.COM of the dos-dpmi group: calls of real mode code from protected mode (INT 31h 0300-0302).
# Exit code 31, or the number of the step that failed.
.include "dpmi.inc"
start:
  movw $0x1000, %bx              # room for a child program
  movb $0x4A, %ah
  int $0x21
  TO_PROTECTED
  movw realseg, %ax
  movw %ax, regs + 44
  # 4: a far procedure with a parameter from this stack; it must run in real mode
  movw $far, regs + 42
  movw $5, regs + 28
  pushw $0x100
  movw $0x0301, %ax
  xorw %bx, %bx
  movw $1, %cx
  movl $0x12345678, %ebp
  movl $regs, %edi
  int $0x31
  popw %dx
  movb $4, step
  jc fail
  cmpw $0x105, regs + 28
  jne fail
  cmpl $0x12345678, %ebp         # the program's own registers are untouched
  jne fail
  cmpw $0x100, %dx
  jne fail
  # 5: a procedure that ends with IRET
  incb step
  movw $iretproc, regs + 42
  REAL 0x0302, regs
  jc fail
  cmpw $0x2222, regs + 16
  jne fail
  # 6: a real mode interrupt handler of the program, which calls DOS and returns the carry flag
  incb step
  movw $0x0201, %ax
  movw $0x60, %bx
  movw realseg, %cx
  movw $handler, %dx
  int $0x31
  movw $0x60, %bx
  REAL 0x0300, regs
  jc fail
  cmpw $0x3333, regs + 28
  jne fail
  testw $1, regs + 32
  jz fail
  # 7: the caller's own stack
  incb step
  movw realseg, %ax
  movw %ax, regs + 48
  movw $0x8000, regs + 46
  movw $where, regs + 42
  REAL 0x0301, regs
  jc fail
  cmpw $0x7FFC, regs + 28
  jne fail
  movw realseg, %ax
  cmpw %ax, regs + 20
  jne fail
  # 8: DOS EXEC of a real mode child, and its exit code
  incb step
  movl $0, regs + 46
  movw realseg, %ax
  movw %ax, regs + 34
  movw %ax, regs + 36
  movw %ax, block + 4
  movw $tail, block + 2
  movw $0x4B00, regs + 28
  movw $block, regs + 16
  movw $child, regs + 20
  movw $0x21, %bx
  REAL 0x0300, regs
  jc fail
  testw $1, regs + 32
  jnz fail
  movw $0x4D00, regs + 28
  movw $0x21, %bx
  REAL 0x0300, regs
  cmpb $7, regs + 28
  jne fail
  # 9: a call structure outside of the segment is refused
  incb step
  movw $0x0301, %ax
  xorw %cx, %cx
  movl $0xFFF0, %edi
  int $0x31
  jnc fail
  # 10: a software interrupt with a real mode handler, called from protected mode
  incb step
  int $0x60
  jnc fail
  cmpw $0x3333, %ax
  jne fail
  EXIT 31
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

far:
  pushw %bp
  movw %sp, %bp
  addw 6(%bp), %ax
  smsww %cx
  testw $1, %cx
  jz 1f
  xorw %ax, %ax
1:
  popw %bp
  lretw
iretproc:
  movw $0x2222, %bx
  iretw
handler:
  movb $0x30, %ah
  int $0x21
  movw $0x3333, %ax
  stc
  lretw $2
where:
  movw %sp, %ax
  movw %ss, %dx
  lretw

  DPMI_DATA
step: .byte 0
child: .asciz "T1.COM"
tail: .byte 0, 13
block: .fill 7, 2, 0
regs: .fill 50, 1, 0
