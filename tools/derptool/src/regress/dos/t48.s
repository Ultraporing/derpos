# T48.COM of the dos group: the card says it is a VGA, and the CGA modes 4 and 6 take BIOS pixels into their
# interleaved memory. Exit code 48, or the failing step.
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t48.s -o t48.o
#   llvm-objcopy -O binary --only-section=.text t48.o t48.com
.code16
.globl start

.macro EXPECT reg, value
  cmpw $\value, \reg
  jne fail
.endm

.macro NEXT
  incb (step - start + 0x100)
.endm

.macro PIXEL function, colour, x, y
  movw $(\function * 256 + \colour), %ax
  xorw %bx, %bx
  movw $\x, %cx
  movw $\y, %dx
  int $0x10
.endm

start:
  movw $0xB800, %ax
  movw %ax, %es

  # 1: display combination code and the EGA's information
  movw $0x1A00, %ax
  xorw %bx, %bx
  int $0x10
  EXPECT %ax, 0x1A1A
  # AH stays, AL says the function is there
  EXPECT %bx, 0x0008
  movb $0x12, %ah
  movw $0x0010, %bx
  int $0x10
  EXPECT %bx, 0x0003
  NEXT

  # 2: mode 4, 40 columns
  movw $0x0004, %ax
  int $0x10
  movb $0x0F, %ah
  int $0x10
  EXPECT %ax, 0x2804
  NEXT

  # 3: pixel (5,3) is in the odd bank, second byte, bits 4 and 5
  PIXEL 0x0C, 2, 5, 3
  EXPECT %es:0x2051, 0x0020
  PIXEL 0x0D, 0, 5, 3
  cmpb $2, %al
  jne fail
  PIXEL 0x0C, 0x82, 5, 3
  EXPECT %es:0x2051, 0x0000
  NEXT

  # 4: outside the screen nothing happens
  # a BIOS scroll must not put text cells into the pixels
  movw $0x0600, %ax
  movb $0x07, %bh
  xorw %cx, %cx
  movw $0x184F, %dx
  int $0x10
  EXPECT %es:0x0050, 0x0000
  PIXEL 0x0C, 3, 320, 0
  PIXEL 0x0C, 3, 0, 65535
  EXPECT %es:0x0050, 0x0000
  NEXT

  # 5: the palette and the background are accepted, also through the port
  movb $0x0B, %ah
  movw $0x0001, %bx
  int $0x10
  movw $0x3D9, %dx
  movb $0x11, %al
  outb %al, %dx
  NEXT

  # 6: mode 6: one bit a pixel
  movw $0x0006, %ax
  int $0x10
  PIXEL 0x0C, 1, 9, 2
  EXPECT %es:0x0051, 0x0040
  PIXEL 0x0D, 0, 9, 2
  cmpb $1, %al
  jne fail
  NEXT

  # 7: and back to text
  movw $0x0003, %ax
  int $0x10
  movb $0x0F, %ah
  int $0x10
  EXPECT %ax, 0x5003

  movw $0x4C30, %ax
  int $0x21
fail:
  movb (step - start + 0x100), %al
  movb $0x4C, %ah
  int $0x21

step: .byte 1
