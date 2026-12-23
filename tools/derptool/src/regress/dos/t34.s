# T34.COM / T34W.COM of the dos-dpmi group: a VESA mode (INT 10h 4F00-4F05) drawn through its linear frame buffer from
# protected mode (INT 31h 0800) and read back through the window at A0000. With an argument it waits for a key before it
# leaves the mode. Exit code 34.
.include "dpmi.inc"
.set info, 0x4000
start:
  # 4: the card and mode 101h describe themselves
  movw $0x4F00, %ax
  movw $info, %di
  int $0x10
  cmpw $0x004F, %ax
  jne fail
  cmpl $0x41534556, info         # "VESA"
  jne fail
  movw $0x4F01, %ax
  movw $0x101, %cx
  int $0x10
  cmpw $0x004F, %ax
  jne fail
  testw $0x80, info
  jz fail
  cmpw $640, info + 18
  jne fail
  # 5: a mode that does not exist is refused
  incb step
  movw $0x4F02, %ax
  movw $0x41FF, %bx
  int $0x10
  cmpw $0x014F, %ax
  jne fail
  movb 0x80, %al
  movb %al, argument
  TO_PROTECTED
  # 6: mode 101h with the linear frame buffer, through a real mode call
  incb step
  movw $0x4F02, regs + 28
  movw $0x4101, regs + 16
  movw $0x10, %bx
  REAL 0x0300, regs
  jc fail
  cmpw $0x004F, regs + 28
  jne fail
  # 7: map it; a selector for it
  incb step
  movw info + 42, %bx
  movw info + 40, %cx
  movw $4, %si                   # 640 x 480 = 4B000h bytes
  movw $0xB000, %di
  movw $0x0800, %ax
  int $0x31
  jc fail
  pushw %bx
  pushw %cx
  xorw %ax, %ax
  movw $1, %cx
  int $0x31
  movw %ax, %bx
  popw %dx
  popw %cx
  movw $0x0007, %ax
  int $0x31
  jc fail
  movw $4, %cx
  movw $0xAFFF, %dx
  movw $0x0008, %ax
  int $0x31
  jc fail
  movw %bx, %es
  # 8: 48 stripes of ten lines, colour by colour
  incb step
  xorl %edi, %edi
  xorb %al, %al
1:
  movl $6400, %ecx
3:
  movb %al, %es:(%edi)
  incl %edi
  decl %ecx
  jnz 3b
  incb %al
  cmpb $48, %al
  jne 1b
  # the pixel at 10005h, seen through bank 1
  movl $0x10005, %edi
  movb $0xAA, %es:(%edi)
  movw $0x4F05, regs + 28
  movw $0, regs + 16
  movw $1, regs + 20
  movw $0x10, %bx
  pushw %es
  pushw %ds
  popw %es
  REAL 0x0300, regs
  popw %es
  cmpw $0x004F, regs + 28
  jne fail
  movw $0x0002, %ax
  movw $0xA000, %bx
  int $0x31
  jc fail
  movw %ax, %fs
  cmpb $0xAA, %fs:5
  jne fail
  movb $0xBB, %fs:6
  movl $0x10006, %edi
  cmpb $0xBB, %es:(%edi)
  jne fail
  # 9: other physical memory cannot be mapped
  incb step
  movw $0x000F, %bx
  xorw %cx, %cx
  xorw %si, %si
  movw $0x1000, %di
  movw $0x0800, %ax
  int $0x31
  jnc fail
  cmpb $0, argument
  je 2f
  xorw %ax, %ax
  int $0x16
2:
  movw $3, %ax
  int $0x10
  EXIT 34
fail:
  movb step, %al
  movb $0x4C, %ah
  int $0x21

  DPMI_DATA
step: .byte 4
argument: .byte 0
regs: .fill 50, 1, 0
