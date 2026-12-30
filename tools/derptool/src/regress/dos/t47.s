# T47.COM of the dos group: the BIOS keyboard buffer and INT 21h console input. A grey key gives 00 and then its scan
# code, 0Ch empties the buffer, programs may clear it through 40:1A/1C (junk there is harmless), it holds 15 keys, a
# shift key never enters it but shows in the flags, INT 15h 86h waits and INT 1Ah 02h answers. The test types
# shift+a after "ready1" and holds shift after "ready2". Exit code 47, or the failing step.
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t47.s -o t47.o
#   llvm-objcopy -O binary --only-section=.text t47.o t47.com
.code16
.globl start

.macro PUSHKEY word
  movw $\word, %cx
  movb $5, %ah
  int $0x16
.endm

.macro DOS function
  movb $\function, %ah
  int $0x21
.endm

.macro EXPECT_AL value
  cmpb $\value, %al
  jne fail
.endm

.macro EMPTY
  movb $1, %ah
  int $0x16
  jnz fail
.endm

.macro NEXT
  incb (step - start + 0x100)
.endm

.macro SAY label
  movw $(\label - start + 0x100), %dx
  movb $9, %ah
  int $0x21
.endm

start:
  movw $0x40, %ax
  movw %ax, %es

  # 1: a key without a character comes in two halves
  PUSHKEY 0x4800
  PUSHKEY 0x1E61
  DOS 0x0B
  EXPECT_AL 0xFF
  DOS 0x08
  EXPECT_AL 0
  DOS 0x0B
  EXPECT_AL 0xFF
  DOS 0x07
  EXPECT_AL 0x48
  DOS 0x08
  EXPECT_AL 0x61
  DOS 0x0B
  EXPECT_AL 0
  NEXT

  # 2: the buffer is in the BIOS data area; head = tail empties it
  PUSHKEY 0x3062
  movw %es:0x1A, %ax
  cmpw %es:0x1C, %ax
  je fail
  movw %es:0x1C, %ax
  movw %ax, %es:0x1A
  EMPTY
  NEXT

  # 3: 0Ch flushes before it reads
  PUSHKEY 0x2D78
  movw $0x0C06, %ax
  movb $0xFF, %dl
  int $0x21
  EXPECT_AL 0
  EMPTY
  NEXT

  # 4: junk in head and tail
  movw $0x5001, %es:0x1A
  EMPTY
  NEXT

  # 5: fifteen keys fit, the sixteenth does not
  movw $15, %si
1:
  PUSHKEY 0x1E61
  EXPECT_AL 0
  decw %si
  jnz 1b
  PUSHKEY 0x1E61
  EXPECT_AL 1
  movw $0x0C00, %ax
  int $0x21
  NEXT

  # 6: half a second through INT 15h is 9 ticks
  movb $0, %ah
  int $0x1A
  movw %dx, %bx
  movw $0x0007, %cx
  movw $0xA120, %dx
  movb $0x86, %ah
  int $0x15
  jc fail
  movb $0, %ah
  int $0x1A
  subw %bx, %dx
  cmpw $8, %dx
  jb fail
  movb $2, %ah
  int $0x1A
  jc fail
  cmpb $0x23, %ch
  ja fail
  NEXT

  # 7: shift+a is one key, "A"
  SAY ready1
  movb $0, %ah
  int $0x16
  cmpw $0x1E41, %ax
  jne fail
  # both keys are up again: nothing else is in the buffer
  movw $0x0008, %cx
  xorw %dx, %dx
  movb $0x86, %ah
  int $0x15
  EMPTY
  NEXT

  # 8: a held shift shows in the flags, and goes
  SAY ready2
1:
  movb $2, %ah
  int $0x16
  testb $2, %al
  jz 1b
  testb $2, %es:0x17
  jz fail
2:
  movb $2, %ah
  int $0x16
  testb $3, %al
  jnz 2b
  EMPTY
  NEXT

  # 9: INT 16h takes the next key: the scan code still owed to INT 21h is gone
  PUSHKEY 0x4800
  DOS 0x08
  EXPECT_AL 0
  PUSHKEY 0x1E61
  movb $0, %ah
  int $0x16
  DOS 0x0B
  EXPECT_AL 0

  movw $0x4C2F, %ax
  int $0x21
fail:
  movb (step - start + 0x100), %al
  movb $0x4C, %ah
  int $0x21

ready1: .ascii "ready1\r\n$"
ready2: .ascii "ready2\r\n$"
step: .byte 1
