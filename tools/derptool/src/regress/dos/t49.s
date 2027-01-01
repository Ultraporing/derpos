# T49.COM of the dos-net group: the packet driver of `dos -n` from real mode. Found by "PKT DRVR" behind INT 60h,
# its answers and refusals, an ARP request whose reply comes through the receiver (once while the program keeps
# interrupts off around its timer reads, once while it halts), and a frame the receiver turns down. Exit code 49, or
# the failing step (1: no driver).
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t49.s -o t49.o
#   llvm-objcopy -O binary --only-section=.text t49.o t49.com
.code16
.globl start

.macro NEXT
  incb %cs:(step - start + 0x100)
.endm

# INT 60h must fail with this code
.macro REFUSED code
  int $0x60
  jnc fail
  cmpb $\code, %dh
  jne fail
.endm

.macro ACCESS class
  movw $(0x0200 + \class), %ax
  movw $0xFFFF, %bx
  xorb %dl, %dl
  movw $2, %cx
  movw $(arptype - start + 0x100), %si
  pushw %cs
  popw %es
  movw $(receiver - start + 0x100), %di
.endm

.macro ASK
  movb $4, %ah
  movw $(request - start + 0x100), %si
  movw $42, %cx
  int $0x60
  jc fail
.endm

start:
  # 1: the signature
  xorw %ax, %ax
  movw %ax, %es
  lesw %es:0x180, %bx
  cmpw $0x4B50, %es:3(%bx)
  jne fail
  cmpw $0x2054, %es:5(%bx)
  jne fail
  cmpw $0x5244, %es:7(%bx)
  jne fail
  cmpw $0x5256, %es:9(%bx)
  jne fail
  NEXT

  # 2: driver_info: an Ethernet driver
  movw $0x01FF, %ax
  int $0x60
  jc fail
  cmpb $1, %ch
  jne fail
  pushw %cs
  popw %ds
  NEXT

  # 3: no other class
  ACCESS 2
  REFUSED 2
  NEXT

  # 4: ARP frames
  ACCESS 1
  int $0x60
  jc fail
  movw %ax, handle - start + 0x100
  NEXT

  # 5: a type has one receiver
  ACCESS 1
  REFUSED 10
  NEXT

  # 6: the card's address
  movb $6, %ah
  movw handle - start + 0x100, %bx
  pushw %cs
  popw %es
  movw $(mac - start + 0x100), %di
  movw $6, %cx
  int $0x60
  jc fail
  cmpw $6, %cx
  jne fail
  cmpw $0x5452, mac - start + 0x100
  jne fail
  NEXT

  # 7: frames too short or long are not sent
  movb $4, %ah
  movw $(request - start + 0x100), %si
  movw $13, %cx
  REFUSED 12
  movb $4, %ah
  movw $2000, %cx
  REFUSED 12
  NEXT

  # 8: a handle that was not given, a function that is not there
  movb $3, %ah
  movw $9, %bx
  REFUSED 1
  movb $99, %ah
  REFUSED 11
  NEXT

  # 9: the reply arrives while interrupts are off around every timer read
  ASK
  movb $0, %ah
  int $0x1A
  movw %dx, %si
1:
  cli
  movb $0, %al
  outb %al, $0x43
  inb $0x40, %al
  inb $0x40, %al
  sti
  cmpb $0, got - start + 0x100
  jne 2f
  movb $0, %ah
  int $0x1A
  subw %si, %dx
  cmpw $90, %dx
  jb 1b
  jmp fail
2:
  # the router's answer: opcode 2 from 192.168.77.1
  cmpw $0x0200, buffer - start + 0x100 + 20
  jne fail
  cmpw $0xA8C0, buffer - start + 0x100 + 28
  jne fail
  cmpw $0x014D, buffer - start + 0x100 + 30
  jne fail
  NEXT

  # 10: a halted program is woken by the frame
  movb $0, got - start + 0x100
  ASK
1:
  # STI holds interrupts off for one instruction: none slips in between the look and the halt
  cli
  cmpb $0, got - start + 0x100
  jne 2f
  sti
  hlt
  jmp 1b
2:
  sti
  NEXT

  # 11: a frame the receiver has no buffer for is counted as lost
  movb $1, drop - start + 0x100
  ASK
1:
  cli
  cmpb $0, dropped - start + 0x100
  jne 2f
  sti
  hlt
  jmp 1b
2:
  sti
  movb $24, %ah
  movw handle - start + 0x100, %bx
  int $0x60
  jc fail
  cmpl $2, 0(%si)
  jne fail
  cmpl $1, 24(%si)
  jne fail
  pushw %cs
  popw %ds
  NEXT

  # 12: a receiver that ends the interrupt itself and lets interrupts in is not entered a second time
  movb $0, drop - start + 0x100
  movb $0, got - start + 0x100
  movb $1, nest - start + 0x100
  ASK
1:
  movb $0, %ah
  int $0x1A
  cmpb $2, got - start + 0x100
  jb 1b
  cmpb $0, nested - start + 0x100
  jne fail
  NEXT

  # 13: reset_interface takes the receive mode back
  movb $20, %ah
  movw handle - start + 0x100, %bx
  movw $1, %cx
  int $0x60
  jc fail
  movb $7, %ah
  int $0x60
  jc fail
  movb $21, %ah
  int $0x60
  jc fail
  cmpw $3, %ax
  jne fail
  NEXT

  # 14: released once
  movb $3, %ah
  movw handle - start + 0x100, %bx
  int $0x60
  jc fail
  movb $3, %ah
  REFUSED 1

  movw $0x4C31, %ax
  int $0x21
fail:
  movb %cs:(step - start + 0x100), %al
  movb $0x4C, %ah
  int $0x21

# AX=0: give a buffer (ES:DI, 0:0 to turn the frame down); AX=1: it is in it
receiver:
  cmpw $0, %ax
  jne 2f
  cmpb $0, %cs:(inside - start + 0x100)
  je 3f
  movb $1, %cs:(nested - start + 0x100)
3:
  cmpb $0, %cs:(drop - start + 0x100)
  jne 1f
  pushw %cs
  popw %es
  movw $(buffer - start + 0x100), %di
  lretw
1:
  incb %cs:(dropped - start + 0x100)
  xorw %di, %di
  movw %di, %es
  lretw
2:
  incb %cs:(got - start + 0x100)
  cmpb $0, %cs:(nest - start + 0x100)
  je 5f
  movb $0, %cs:(nest - start + 0x100)
  movb $1, %cs:(inside - start + 0x100)
  movb $0x63, %al
  outb %al, $0x20
  sti
  pushw %cs
  popw %ds
  movb $4, %ah
  movw $(request - start + 0x100), %si
  movw $42, %cx
  int $0x60
  # long enough for the reply to come while this receiver still runs
  movb $0, %ah
  int $0x1A
  movw %dx, %si
4:
  movb $0, %ah
  int $0x1A
  subw %si, %dx
  cmpw $5, %dx
  jb 4b
  movb $0, %cs:(inside - start + 0x100)
5:
  lretw

step: .byte 1
got: .byte 0
drop: .byte 0
dropped: .byte 0
nest: .byte 0
inside: .byte 0
nested: .byte 0
handle: .word 0
arptype: .byte 8, 6
mac: .fill 6, 1, 0
request:
  .byte 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x52, 0x54, 0, 0x44, 0x4F, 0x53, 8, 6
  .byte 0, 1, 8, 0, 6, 4, 0, 1
  .byte 0x52, 0x54, 0, 0x44, 0x4F, 0x53, 192, 168, 77, 2
  .byte 0, 0, 0, 0, 0, 0, 192, 168, 77, 1
buffer:
