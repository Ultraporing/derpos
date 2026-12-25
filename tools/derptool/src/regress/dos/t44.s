# T44.COM / T44W.COM of the dos-dpmi group: real mode INT 1Ch, 23h and 24h reach protected mode handlers. Exit code 44.
.include "dpmi.inc"

# protected mode vector \number goes to \handler
.macro VECTOR number, handler
  movw $0x0205, %ax
  movb $\number, %bl
  movw %cs, %cx
  movl $\handler, %edx
  int $0x31
  jc fail
.endm

# saves protected mode vector \number in \to
.macro KEEP number, to
  movw $0x0204, %ax
  movb $\number, %bl
  int $0x31
.if BITS32
  movl %edx, \to
  movw %cx, \to + 4
.else
  movw %dx, \to
  movw %cx, \to + 2
.endif
.endm

# runs the real mode procedure \at (registers zero)
.macro RUN at
  movw $\at, regs + 42
  movw $0, regs + 28
  movw $0, regs + 24
  REAL 0x0301, regs
  jc fail
.endm

start:
  TO_PROTECTED
  movb $1, %al
  outb %al, $0x21
  movw realseg, %ax
  movw %ax, regs + 44
  # 4: handlers for the three vectors
  KEEP 0x1C, old1c
  KEEP 0x24, old24
  VECTOR 0x1C, count1c
  VECTOR 0x23, count23
  VECTOR 0x24, count24
  # 5: a real mode procedure calls them; they see its registers and answer, its flags stay
  incb step
  RUN calls
  cmpw $3, regs + 28
  jne fail
  cmpw $0x2323, regs + 24
  jne fail
  cmpw $0, regs + 20
  jne fail
  cmpw $1, n24
  jne fail
  cmpw $1, n23
  jne fail
  cmpw $1, n1c
  jne fail
  # 6: the old handler called by INT 31h 0300 or as a procedure (0302 at the vector) does not come back to this one
  incb step
  movw $0x001C, %bx
  REAL 0x0300, regs
  jc fail
  movw $0x0200, %ax
  movb $0x1C, %bl
  int $0x31
  movw %dx, regs + 42
  movw %cx, regs + 44
  REAL 0x0302, regs
  jc fail
  movw realseg, %ax
  movw %ax, regs + 44
  cmpw $1, n1c
  jne fail
  # 7: a real mode hook in front, and a handler that passes on to the vector it found: each runs once per call
  incb step
  movw $0x0200, %ax
  movb $0x1C, %bl
  int $0x31
  movw %dx, oldreal
  movw %cx, oldreal + 2
  movw $0x0201, %ax
  movb $0x1C, %bl
  movw realseg, %cx
  movw $realhook, %dx
  int $0x31
  VECTOR 0x1C, chain1c
  movw $0, n1c
  RUN tick
  cmpw $1, n1c
  jne fail
  cmpw $2, nreal
  jne fail
  # 8: from protected mode: the handler, then the hook, and the handler is not entered again
  incb step
  int $0x1C
  cmpw $2, n1c
  jne fail
  cmpw $3, nreal
  jne fail
  movw $0x0201, %ax
  movb $0x1C, %bl
  movw oldreal + 2, %cx
  movw oldreal, %dx
  int $0x31
  # 9: without a handler of its own the real mode INT 24h does nothing
  incb step
  movw $0x0205, %ax
  movb $0x24, %bl
.if BITS32
  movl old24, %edx
  movw old24 + 4, %cx
.else
  movzwl old24, %edx
  movw old24 + 2, %cx
.endif
  int $0x31
  jc fail
  RUN calls
  cmpw $5, regs + 28
  jne fail
  cmpw $1, n24
  jne fail
  EXIT 44
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

count1c:
  pushw %ds
  movw %cs:datasel, %ds
  incw n1c
  popw %ds
  IRETP
count23:
  pushw %ds
  movw %cs:datasel, %ds
  incw n23
  popw %ds
  movw $0x2323, %cx
  IRETP
count24:
  pushw %ds
  movw %cs:datasel, %ds
  cmpw $0x1234, %bx
  jne 1f
  incw n24
  movb $3, %al
1:
  popw %ds
  IRETP
chain1c:
  pushw %ds
  movw %cs:datasel, %ds
  incw n1c
  popw %ds
.if BITS32
  ljmpl *%cs:old1c
.else
  ljmpw *%cs:old1c
.endif

# real mode code (CS = the program's segment)
calls:
  movw $5, %ax
  movw $0x1234, %bx
  stc
  int $0x24
  jc 1f
  movw $0xBAD, %dx
1:
  int $0x23
  int $0x1C
  lretw
tick:
  int $0x1C
  lretw
realhook:
  incw %cs:nreal
  ljmpw *%cs:oldreal

  DPMI_DATA
step: .byte 4
n1c: .word 0
n23: .word 0
n24: .word 0
nreal: .word 0
oldreal: .long 0
old1c: .long 0, 0
old24: .long 0, 0
regs: .fill 50, 1, 0
