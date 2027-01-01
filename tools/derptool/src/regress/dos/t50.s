# T50.COM of the dos-net group (`dos -p -n`): the packet driver from a DPMI program, as protected mode TCP/IP stacks
# use it: INT 60h through INT 31h 0300 and a real mode callback (0303) as the receiver. An ARP request's reply
# arrives while the program runs in protected mode. Exit code 50, 3 without a DPMI host, or the failing step.
# Build (as dpmi.inc says):
#   llvm-mc --triple=i386-none-elf -filetype=obj -defsym BITS32=0 t50.s -o t50.o
#   ld.lld -m elf_i386 --image-base 0 -Ttext 0x100 -e start --oformat binary t50.o -o t50.com
.include "dpmi.inc"

# INT 60h with the registers of the structure; carry is taken from its flags
.macro DRIVER
  movw $0x0300, %ax
  movw $0x0060, %bx
  xorw %cx, %cx
  movl $regs, %edi
  int $0x31
  jc fail
  testw $1, regs + 32
  jnz fail
.endm

start:
  TO_PROTECTED
  # 1: the callback
  movl $receiver, %esi
  movl $state, %edi
  pushw %ds
  pushw %cs
  popw %ds
  movw $0x0303, %ax
  int $0x31
  popw %ds
  jc fail
  # 2: access_type for all frames
  incb step
  movw $0x0201, regs + 28
  movw $0xFFFF, regs + 16
  movw %cx, regs + 34
  movw %dx, regs + 0
  DRIVER
  # 3: send
  incb step
  movw realseg, %ax
  movw %ax, regs + 36
  movw $0x0400, regs + 28
  movw $request, regs + 4
  movw $42, regs + 24
  DRIVER
  # 4: the reply comes through the callback
  incb step
  movl $0x4000000, %ecx
1:
  cmpb $0, got
  jne 2f
  decl %ecx
  jnz 1b
  jmp fail
2:
  incb step
  cmpw $0x0200, buffer + 20
  jne fail
  cmpw $0x014D, buffer + 30
  jne fail
  EXIT 50
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

# DS:SI the real mode stack, ES:DI the registers of real mode: a far return, and what the driver asked for
receiver:
  cld
  lodsw
  movw %ax, %es:42(%di)
  lodsw
  movw %ax, %es:44(%di)
  addw $4, %es:46(%di)
  pushw %ds
  movw %cs:datasel, %ds
  cmpw $0, %es:28(%di)
  jne 1f
  movw realseg, %ax
  movw %ax, %es:34(%di)
  movw $buffer, %es:0(%di)
  jmp 2f
1:
  movb $1, got
2:
  popw %ds
  IRETP

  DPMI_DATA
step: .byte 1
got: .byte 0
request:
  .byte 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x52, 0x54, 0, 0x44, 0x4F, 0x53, 8, 6
  .byte 0, 1, 8, 0, 6, 4, 0, 1
  .byte 0x52, 0x54, 0, 0x44, 0x4F, 0x53, 192, 168, 77, 2
  .byte 0, 0, 0, 0, 0, 0, 192, 168, 77, 1
regs: .fill 50, 1, 0
state: .fill 50, 1, 0
buffer: .fill 1514, 1, 0
