# T37.COM of the dos-dpmi group (real mode): DOS and BIOS services on the bank window of a VESA mode. T37.DAT holds the
# bytes 1 to 64. Exit code 37.
.include "dpmi.inc"
.set copy, 0x4000
start:
  # 4: mode 101h, bank 2
  movw $0x4F02, %ax
  movw $0x101, %bx
  int $0x10
  cmpw $0x004F, %ax
  jne fail
  movw $2, %dx
  call bank
  # 5: a file read into A000:0000 is in bank 2, and only there
  incb step
  movw $0xA000, %ax
  xorw %dx, %dx
  call load
  call window
  cmpw $0x0201, %es:0
  jne fail
  cmpb $64, %es:63
  jne fail
  xorw %dx, %dx
  call bank
  cmpw $0, %es:0
  jne fail
  # 6: across the start of the window: 16 bytes below it, the rest in bank 1
  incb step
  movw $1, %dx
  call bank
  movw $0x9FFF, %ax
  xorw %dx, %dx
  call load
  cmpb $17, %es:0
  jne fail
  cmpb $64, %es:47
  jne fail
  movw $0x9FFF, %ax
  movw %ax, %es
  cmpb $16, %es:15
  jne fail
  # 7: across its end
  incb step
  movw $0xA000, %ax
  movw $0xFFF0, %dx
  call load
  call window
  cmpb $16, %es:0xFFFF
  jne fail
  cmpb $64, %es:47               # what step 6 wrote is still there
  jne fail
  movw $0xB000, %ax
  movw %ax, %es
  cmpb $17, %es:0
  jne fail
  # 8: bank 2 has kept its data; DOS reads a file name from the window
  incb step
  movw $2, %dx
  call bank
  call window
  cmpw $0x0201, %es:0
  jne fail
  cld
  movw $file, %si
  movw $0x100, %di
  movw $8, %cx
  rep movsb
  pushw %ds
  pushw %es
  popw %ds
  movw $0x3D00, %ax
  movw $0x100, %dx
  int $0x21
  popw %ds
  jc fail
  # 9: the block move of the BIOS (INT 15h 87h) reads bank 2
  incb step
  xorl %eax, %eax
  movw %cs, %ax
  shll $4, %eax
  addl $copy, %eax
  orl %eax, table + 0x1A
  pushw %cs
  popw %es
  movw $table, %si
  movw $32, %cx
  movb $0x87, %ah
  int $0x15
  jc fail
  cmpb $64, copy + 63
  jne fail
  movw $3, %ax
  int $0x10
  EXIT 37
fail:
  movw $3, %ax
  int $0x10
  movb step, %al
  movb $0x4C, %ah
  int $0x21

window:
  movw $0xA000, %ax
  movw %ax, %es
  ret
# shows bank DX
bank:
  movw $0x4F05, %ax
  xorw %bx, %bx
  int $0x10
  ret
# reads the file to AX:DX
load:
  pushw %dx
  pushw %ax
  movw $0x3D00, %ax
  movw $file, %dx
  int $0x21
  movw %ax, %bx
  popw %ax
  popw %dx
  jc fail
  pushw %ds
  movw %ax, %ds
  movb $0x3F, %ah
  movw $64, %cx
  int $0x21
  popw %ds
  jc fail
  movb $0x3E, %ah
  int $0x21
  ret

step: .byte 4
file: .asciz "T37.DAT"
table: .fill 0x10, 1, 0
  .word 0xFFFF, 0x0000, 0x930A, 0   # from A0000h
  .word 0xFFFF
  .long 0x93000000
  .word 0
  .fill 0x10, 1, 0
