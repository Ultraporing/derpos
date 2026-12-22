# T33.COM / T33W.COM of the dos-dpmi group: timer interrupts between the modes. Exit code 33.
.include "dpmi.inc"
start:
  TO_PROTECTED
  movw realseg, %ax
  movw %ax, regs + 44
  movw $spin, regs + 42
  # 4: a protected mode INT 8 handler counts while protected mode waits
  movw $0x0204, %ax
  movb $8, %bl
  int $0x31
  movl %edx, old
  movw %cx, old + 4
  movb $8, %bl
  call hook
  jc fail
  call wait
  jb fail
  # 5: and while a real mode procedure runs
  incb step
  call realwait
  jne fail
  # 6: the old vector back; a real mode INT 1Ch handler gets the ticks of protected mode
  incb step
  movw $0x0205, %ax
  movb $8, %bl
  movl old, %edx
  movw old + 4, %cx
  int $0x31
  jc fail
  movw $0x0200, %ax
  movb $0x1C, %bl
  int $0x31
  pushw %cx
  pushw %dx
  movw $0x0201, %ax
  movb $0x1C, %bl
  movw realseg, %cx
  movw $realtick, %dx
  int $0x31
  call wait
  jb fail
  popw %dx
  popw %cx
  movw $0x0201, %ax
  movb $0x1C, %bl
  int $0x31
  # 7: a protected mode INT 1Ch handler gets them in both modes; it passes them on and leaves their end to the BIOS
  incb step
  movw $0x0204, %ax
  movb $0x1C, %bl
  int $0x31
.if BITS32
  movl %edx, before
  movw %cx, before + 4
.else
  movw %dx, before
  movw %cx, before + 2
.endif
  movw $0x0205, %ax
  movw %cs, %cx
  movl $usertick, %edx
  int $0x31
  jc fail
  call wait
  jb fail
  incb step
  call realwait
  jne fail
  inb $0x20, %al
  testb $1, %al
  jnz fail
  int $0x1C
  # 9: the virtual interrupt flag
  incb step
  movw $0x0900, %ax
  int $0x31
  cmpb $1, %al
  jne fail
  movw $0x0902, %ax
  int $0x31
  cmpb $0, %al
  jne fail
  pushfw
  popw %ax
  testw $0x200, %ax
  jnz fail
  movw $0x0901, %ax
  int $0x31
  movw $0x0902, %ax
  int $0x31
  cmpb $1, %al
  jne fail
  EXIT 33
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

# sets vector BL to the handler
hook:
  movw $0x0205, %ax
  movw %cs, %cx
  movl $tick, %edx
  int $0x31
  ret
# waits until the handler has counted three ticks: carry set if it does not (every HLT ends with some interrupt)
wait:
  movw $0, ticks
  movw $100, %cx
  sti
1:
  hlt
  cmpw $3, ticks
  jae 2f
  loop 1b
  stc
2:
  ret
# the same in a real mode procedure: zero flag set if it counted
realwait:
  movw $0, ticks
  REAL 0x0301, regs
  cmpw $1, regs + 28
  ret

tick:
  pushw %ds
  pushw %ax
  movw %cs:datasel, %ds
  incw ticks
  movb $0x20, %al
  outb %al, $0x20
  popw %ax
  popw %ds
  IRETP
usertick:
  pushw %ds
  movw %cs:datasel, %ds
  incw ticks
  popw %ds
.if BITS32
  ljmpl *%cs:before
.else
  ljmpw *%cs:before
.endif
realtick:
  incw %cs:ticks
  iretw
# real mode: AX = 1 when three ticks came, 0 after two seconds of the BIOS counter
spin:
  sti
  movw $0x40, %ax
  movw %ax, %ds
  movw 0x6C, %bx
1:
  movw $1, %ax
  cmpw $3, %cs:ticks
  jae 2f
  movw 0x6C, %cx
  subw %bx, %cx
  cmpw $36, %cx
  jb 1b
  xorw %ax, %ax
2:
  lretw

  DPMI_DATA
step: .byte 4
ticks: .word 0
old: .long 0, 0
before: .long 0, 0
regs: .fill 50, 1, 0
