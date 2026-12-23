# T39.COM / T39W.COM of the dos-dpmi group: the raw mode switches and the state save procedures (INT 31h 0305, 0306).
# Exit code 39, or the number of the step that failed.
.include "dpmi.inc"

# a far call / far jump through a pointer of the client's size
.macro FARCALL pointer
.if BITS32
  lcalll *%cs:\pointer
.else
  lcallw *%cs:\pointer
.endif
.endm
.macro FARJUMP pointer
.if BITS32
  ljmpl *%cs:\pointer
.else
  ljmpw *%cs:\pointer
.endif
.endm

start:
  TO_PROTECTED
  movw %cs, codesel
  # 4: the state needs no room; the save procedure returns
  movb $4, step
  movw $0x0305, %ax
  int $0x31
  jc fail
  testw %ax, %ax
  jnz fail
  movw %cx, save_real
  movw %bx, save_real + 2
.if BITS32
  movl %edi, save_prot
  movw %si, save_prot + 4
.else
  movw %di, save_prot
  movw %si, save_prot + 2
.endif
  xorb %al, %al
  FARCALL save_prot
  # 5: the raw switch addresses
  incb step
  movw $0x0306, %ax
  int $0x31
  jc fail
  movw %cx, raw_real
  movw %bx, raw_real + 2
.if BITS32
  movl %edi, raw_prot
  movw %si, raw_prot + 4
.else
  movw %di, raw_prot
  movw %si, raw_prot + 2
.endif
  movw $20, count
again:
  # 6: to real mode
  movb $6, step
  movl $0x1234567, %ebp
  xorl %ebx, %ebx
  movw %sp, %bx
  xorl %edi, %edi
  movw $inreal, %di
  movw realseg, %ax
  movw %ax, %cx
  movw %ax, %dx
  movw %ax, %si
  FARJUMP raw_prot
inreal:
  movw %cs, %ax
  cmpw realseg, %ax
  jne realfail
  movw %ds, %ax
  cmpw realseg, %ax
  jne realfail
  cmpl $0x1234567, %ebp
  jne realfail
  # real mode works: DOS answers, and the save procedure returns
  movb $0x30, %ah
  int $0x21
  xorb %al, %al
  lcallw *save_real
  # and back
  movw %sp, %bx
  movw $inprot, %di
  movw datasel, %ax
  movw %ax, %cx
  movw %ax, %dx
  movw codesel, %si
  ljmpw *raw_real
inprot:
  # 7: the selectors are back and INT 31h works
  movb $7, step
  movw %cs, %ax
  cmpw codesel, %ax
  jne fail
  movw %ds, %ax
  cmpw datasel, %ax
  jne fail
  movw $0x0400, %ax
  int $0x31
  jc fail
  decw count
  jnz again
  EXIT 39
realfail:
  movb $8, %al
  movb $0x4C, %ah
  int $0x21
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

step: .byte 4
count: .word 0
codesel: .word 0
save_real: .long 0
save_prot: .long 0
  .word 0
raw_real: .long 0
raw_prot: .long 0
  .word 0
DPMI_DATA
