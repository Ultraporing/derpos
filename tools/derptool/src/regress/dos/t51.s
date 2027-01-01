# T51.COM of the dos-net group: exits with the first character of the environment variable MYVAR (`dos -e`, or `SET`
# in a batch file), 1 if there is none.
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t51.s -o t51.o
#   llvm-objcopy -O binary --only-section=.text t51.o t51.com
.code16
.globl start

start:
  movw %cs:0x2C, %es
  xorw %di, %di
next:
  cmpb $0, %es:(%di)
  je none
  cmpl $0x4156594D, %es:(%di)
  jne skip
  cmpw $0x3D52, %es:4(%di)
  jne skip
  movb %es:6(%di), %al
  jmp out
skip:
  incw %di
  cmpb $0, %es:-1(%di)
  jne skip
  jmp next
none:
  movb $1, %al
out:
  movb $0x4C, %ah
  int $0x21
