# T40.COM of the dos-dpmi group: scan line length, display start, palette and the protected mode interface of the VESA
# modes (INT 10h 4F06, 4F07, 4F09, 4F0A); the interface's 32 bit code is run. Exit code 40, or the failing step.
.include "dpmi.inc"

# INT 10h with AX = function, expecting it done
.macro VBE function
  movw $\function, %ax
  int $0x10
  cmpw $0x004F, %ax
  jne fail
.endm

start:
  # 4: 800x600, then a scan line of 1024 pixels
  movb $4, step
  movw $0x103, %bx
  VBE 0x4F02
  movw $1, %bx
  VBE 0x4F06
  cmpw $800, %bx
  jne fail
  xorw %bx, %bx
  movw $1024, %cx
  VBE 0x4F06
  cmpw $1024, %bx
  jne fail
  cmpw $1024, %cx
  jne fail
  cmpw $2048, %dx
  jne fail
  # 5: the longest line
  incb step
  movw $3, %bx
  VBE 0x4F06
  cmpw $1600, %bx
  jb fail
  # 6: a shorter line than the screen is refused
  incb step
  movw $0x4F06, %ax
  xorw %bx, %bx
  movw $640, %cx
  int $0x10
  cmpw $0x014F, %ax
  jne fail
  # 7: the display start is set and read back
  incb step
  xorw %bx, %bx
  movw $100, %cx
  movw $200, %dx
  VBE 0x4F07
  movw $1, %bx
  xorw %cx, %cx
  xorw %dx, %dx
  VBE 0x4F07
  cmpw $100, %cx
  jne fail
  cmpw $200, %dx
  jne fail
  # 8: a picture that would leave the video memory is refused
  incb step
  movw $0x4F07, %ax
  movw $0x80, %bx
  xorw %cx, %cx
  movw $1500, %dx
  int $0x10
  cmpw $0x014F, %ax
  jne fail
  # 9: a palette entry is set and read back
  incb step
  pushw %cs
  popw %es
  xorw %bx, %bx
  movw $1, %cx
  movw $5, %dx
  movw $entry_in, %di
  VBE 0x4F09
  movw $1, %bx
  movw $1, %cx
  movw $5, %dx
  movw $entry_out, %di
  VBE 0x4F09
  movl entry_in, %eax
  cmpl entry_out, %eax
  jne fail
  # 10: the table of the protected mode interface, copied into the program
  incb step
  xorw %bx, %bx
  VBE 0x4F0A
  cmpw $8, %cx
  jbe fail
  cmpw $64, %cx
  ja fail
  pushw %ds
  pushw %es
  popw %ds
  movw %di, %si
  pushw %cs
  popw %es
  movw $table, %di
  cld
  rep movsb
  popw %ds
  # 11: to protected mode, with a 32 bit code selector over the program's segment
  incb step
  TO_PROTECTED
  xorw %ax, %ax
  movw $1, %cx
  int $0x31
  jc fail
  movw %ax, code32 + 4
  movw %ax, %bx
  movw $0x0006, %ax
  movw datasel, %bx
  int $0x31
  jc fail
  movw code32 + 4, %bx
  movw $0x0007, %ax
  int $0x31
  jc fail
  xorw %cx, %cx
  movw $0xFFFF, %dx
  movw $0x0008, %ax
  int $0x31
  jc fail
  movw $0x409A, %cx
  movw $0x0009, %ax
  int $0x31
  jc fail
  # 12: set display start through the interface: dword address 0x1900 = line 25 of 1024 bytes
  incb step
  movzwl table + 2, %ebp
  addl $table, %ebp
  movw $0x0080, %bx
  movw $0x1900, %cx
  xorw %dx, %dx
  lcalll *code32
  cmpw $0x004F, %ax
  jne fail
  movw $1, %bx
  movw $0x4F07, %ax
  int $0x10
  cmpw $25, %dx
  jne fail
  testw %cx, %cx
  jnz fail
  # 13: and the bank window
  incb step
  movzwl table, %ebp
  addl $table, %ebp
  xorw %bx, %bx
  movw $3, %dx
  lcalll *code32
  cmpw $0x004F, %ax
  jne fail
  movw $0x0100, %bx
  movw $0x4F05, %ax
  int $0x10
  cmpw $3, %dx
  jne fail
  movw $3, %ax
  int $0x10
  EXIT 40
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

# 32 bit code: a near call into the interface (EBP), and back to the 16 bit caller
.code32
trampoline:
  calll *%ebp
  lretl
.code16

step: .byte 4
code32: .long trampoline
  .word 0
entry_in: .byte 10, 20, 30, 0
entry_out: .long 0
DPMI_DATA
table: .space 64
