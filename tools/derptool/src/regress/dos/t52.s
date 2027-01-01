# T52.COM of the dos-net group (`dos -n --listen`): a server. It answers a connection request for port 8090 from
# another machine and takes the byte "Z" over that connection. Exit code 52; 2 if nothing came within 10 seconds, 1
# without a driver.
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t52.s -o t52.o
#   llvm-objcopy -O binary --only-section=.text t52.o t52.com
.code16
.globl start

.set FRAME, buffer - start + 0x100

start:
  # access_type: IP
  movw $0x0201, %ax
  movw $0xFFFF, %bx
  xorb %dl, %dl
  movw $2, %cx
  movw $(iptype - start + 0x100), %si
  pushw %cs
  popw %es
  movw $(receiver - start + 0x100), %di
  int $0x60
  jc nodriver
  movb $0, %ah
  int $0x1A
  movw %dx, started - start + 0x100
next:
  movb $0, %ah
  int $0x1A
  subw started - start + 0x100, %dx
  cmpw $182, %dx
  ja silent
  cmpb $0, got - start + 0x100
  je next
  # TCP to port 8090
  cmpb $6, FRAME + 23
  jne again
  cmpw $0x9A1F, FRAME + 36
  jne again
  cmpb $0, answered - start + 0x100
  jne data
  testb $0x02, FRAME + 47
  jz again
  # the answer: the frame turned round, SYN and ACK
  movw FRAME + 34, %ax
  movw %ax, peer - start + 0x100
  pushw %cs
  popw %es
  cld
  movw $(FRAME + 6), %si
  movw $FRAME, %di
  movw $3, %cx
  rep movsw
  movw $(mac - start + 0x100), %si
  movw $(FRAME + 6), %di
  movw $3, %cx
  rep movsw
  movl FRAME + 26, %eax
  movl FRAME + 30, %ebx
  movl %ebx, FRAME + 26
  movl %eax, FRAME + 30
  movl FRAME + 34, %eax
  roll $16, %eax
  movl %eax, FRAME + 34
  movl FRAME + 38, %eax
  bswapl %eax
  incl %eax
  bswapl %eax
  movl %eax, FRAME + 42
  movl $0x01000000, FRAME + 38
  movw $0x2800, FRAME + 16
  movw $0x1250, FRAME + 46
  movw $0x0010, FRAME + 48
  movb $1, answered - start + 0x100
  movb $4, %ah
  movw $FRAME, %si
  movw $54, %cx
  int $0x60
  jc silent
  jmp again
data:
  movw peer - start + 0x100, %ax
  cmpw %ax, FRAME + 34
  jne again
  # longer than its headers, and its first byte
  movw FRAME + 16, %cx
  xchgb %cl, %ch
  movzbw FRAME + 46, %bx
  shrw $4, %bx
  shlw $2, %bx
  movw %bx, %ax
  addw $20, %ax
  cmpw %ax, %cx
  jbe again
  cmpb $'Z', FRAME + 34(%bx)
  jne again
  movw $0x4C34, %ax
  int $0x21
again:
  movb $0, got - start + 0x100
  jmp next
silent:
  movw $0x4C02, %ax
  int $0x21
nodriver:
  movw $0x4C01, %ax
  int $0x21

# AX=0: a buffer, unless the last frame is still looked at; AX=1: it is in it
receiver:
  cmpw $0, %ax
  jne 2f
  xorw %di, %di
  movw %di, %es
  cmpb $0, %cs:(got - start + 0x100)
  jne 1f
  pushw %cs
  popw %es
  movw $FRAME, %di
1:
  lretw
2:
  movb $1, %cs:(got - start + 0x100)
  lretw

got: .byte 0
answered: .byte 0
started: .word 0
peer: .word 0
iptype: .byte 8, 0
mac: .byte 0x52, 0x54, 0, 0x44, 0x4F, 0x53
buffer:
