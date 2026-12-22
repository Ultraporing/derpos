# Shared by the DPMI test programs t31.s-t36.s. Each (T35 and T36 only the first way) is built for a 16 bit and (BITS32=1) a 32 bit DPMI client:
#   llvm-mc --triple=i386-none-elf -filetype=obj -defsym BITS32=0 t31.s -o t31.o
#   ld.lld -m elf_i386 --image-base 0 -Ttext 0x100 -e start --oformat binary t31.o -o t31.com
# Their bytes are in dpmi_programs.rs. The code is 16 bit in both; a 32 bit client gets dword interrupt frames. Exit code 3: no DPMI host.
.code16
.globl start

# the return of a protected mode handler
.macro IRETP
.if BITS32
  iretl
.else
  iretw
.endif
.endm

.macro EXIT code
  movw $(0x4C00 + \code), %ax
  int $0x21
.endm

# switches to protected mode; DS = ES = SS = the program's segment, its real mode segment is in realseg
.macro TO_PROTECTED
  movw %cs, realseg
  movw $0x1687, %ax
  int $0x2F
  testw %ax, %ax
  jnz 91f
  movw %di, entry
  movw %es, entry + 2
  movw $BITS32, %ax
  lcallw *entry
  jnc 92f
91:
  EXIT 3
92:
  pushw %ds
  popw %es
  movw %ds, datasel
  xorl %esi, %esi
.endm

# INT 31h function \function with the call structure \regs, no parameters on the stack
.macro REAL function, regs
  movw $\function, %ax
  xorw %cx, %cx
  movl $\regs, %edi
  int $0x31
.endm

.macro DPMI_DATA
entry: .long 0
realseg: .word 0
datasel: .word 0
.endm
