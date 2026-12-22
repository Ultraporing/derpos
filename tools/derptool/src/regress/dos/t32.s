# T32.COM / T32W.COM of the dos-dpmi group: a real mode callback (INT 31h 0303/0304). Protected mode calls a real mode
# procedure, that calls the callback, whose handler calls another real mode procedure. Exit code 32.
.include "dpmi.inc"
start:
  TO_PROTECTED
  movw realseg, %ax
  movw %ax, regs + 44
  movw %ax, inner + 44
  movw $proc, regs + 42
  movw $nested, inner + 42
  # 4: allocate
  movl $handler, %esi
  movl $state, %edi
  pushw %ds
  pushw %cs
  popw %ds
  movw $0x0303, %ax
  int $0x31
  popw %ds
  jc fail
  movw %dx, callback
  movw %cx, callback + 2
  # 5: 10h from the procedure, 20h from the handler, 100h from the nested call, 1 after the callback; twice
  movb $5, step
  movw $2, count
again:
  REAL 0x0301, regs
  jc fail
  cmpw $0x131, regs + 28
  jne fail
  decw count
  jnz again
  # 6: free it, once
  incb step
  movw callback, %dx
  movw callback + 2, %cx
  movw $0x0304, %ax
  int $0x31
  jc fail
  movw $0x0304, %ax
  int $0x31
  jnc fail
  # 7: a handler must be code
  incb step
  movl $handler, %esi
  movl $state, %edi
  movw $0x0303, %ax
  int $0x31
  jnc fail
  EXIT 32
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

proc:
  movw $0x10, %ax
  lcallw *%cs:callback
  incw %ax
  lretw
nested:
  movw $0x100, %ax
  lretw
# DS:(E)SI the real mode stack, ES:(E)DI the registers of real mode
handler:
  cld
  lodsw
  movw %ax, %es:42(%di)
  lodsw
  movw %ax, %es:44(%di)
  addw $4, %es:46(%di)
  addw $0x20, %es:28(%di)
  pushw %di
  REAL 0x0301, inner
  popw %di
  jc 1f
  movw %es:inner + 28, %ax
  addw %ax, %es:28(%di)
1:
  IRETP

  DPMI_DATA
step: .byte 4
count: .word 0
callback: .long 0
regs: .fill 50, 1, 0
inner: .fill 50, 1, 0
state: .fill 50, 1, 0
