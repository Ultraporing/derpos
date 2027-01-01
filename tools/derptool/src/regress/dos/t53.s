# T53.COM of the dos and vtx groups: hardware task switches (VT-x leaves them to the host, AMD-V does them itself).
# Every step that goes as the processor manuals say sets one bit; all eight give exit code 255:
#   1 JMP to a TSS and back: NT clear, CR0.TS set, the busy bits move
#   2 CALL to a TSS, IRET back, twice: NT, the back link, and the task goes on where it left
#   4 INT through a task gate of the IDT
#   8 #GP with an error code through a task gate
#  16 JMP to a TSS that is not present: #NP in the old task
#  32 a bad selector in the new TSS, #TS in the new task, which then goes on: a bad data selector, and a bad stack
#     selector of a task at privilege level 3
#  64 the T bit of a TSS: #DB before the first instruction
# 128 a virtual 8086 task
# Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t53.s -o t53.o
#   llvm-objcopy -O binary --only-section=.text t53.o t53.com
.code16
.globl start

.set CODE, 0x08
.set DATA, 0x10
.set MAIN, 0x18
.set JUMPED, 0x20
.set CALLED, 0x28
.set FAULTED, 0x30
.set SOFTWARE, 0x38
.set ABSENT, 0x40
.set BROKEN, 0x48
.set REPAIR, 0x50
.set TRAPPED, 0x58
.set VIRTUAL, 0x60
.set CODE3, 0x68
.set DATA3, 0x70
.set RING, 0x78
.set BAD, 0x100

# the linear address of `label` (EAX; CS's base is in EBP)
.macro linear label
  movl $(\label - start + 0x100), %eax
  addl %ebp, %eax
.endm

# descriptor `selector`: base EAX, `limit`, access byte `access`
.macro descriptor selector, limit, access
  movw $(\limit), (gdt - start + 0x100 + \selector)
  movw %ax, (gdt - start + 0x102 + \selector)
  rorl $16, %eax
  movb %al, (gdt - start + 0x104 + \selector)
  movb $\access, (gdt - start + 0x105 + \selector)
  movb $0, (gdt - start + 0x106 + \selector)
  movb %ah, (gdt - start + 0x107 + \selector)
  rorl $16, %eax
.endm

.macro segment selector, label, limit, access
  linear \label
  descriptor \selector, \limit, \access
.endm

# the TSS `at` begins at `entry` with its stack at `stack`
.macro task at, entry, stack
  movw $(\entry - start + 0x100), (\at - start + 0x120)
  movw $2, (\at - start + 0x124)
  movw $(\stack - start + 0x100), (\at - start + 0x138)
  movw $DATA, (\at - start + 0x148)
  movw $CODE, (\at - start + 0x14C)
  movw $DATA, (\at - start + 0x150)
  movw $DATA, (\at - start + 0x154)
.endm

# a task gate of the IDT
.macro taskgate vector, selector
  movw $\selector, (idt - start + 0x102 + \vector * 8)
  movw $0x8500, (idt - start + 0x104 + \vector * 8)
.endm

# a gate of `kind` into the code segment
.macro gate vector, label, kind
  movw $(\label - start + 0x100), (idt - start + 0x100 + \vector * 8)
  movw $CODE, (idt - start + 0x102 + \vector * 8)
  movw $\kind, (idt - start + 0x104 + \vector * 8)
.endm

.macro passed bit
  orb $\bit, (result - start + 0x100)
.endm

start:
  cli
  xorl %ebp, %ebp
  movw %cs, %bp
  movw %bp, (real_segment - start + 0x100)
  shll $4, %ebp
  movw $(area - start + 0x100), %di
  movw $AREA, %cx
  xorb %al, %al
  cld
  rep stosb
  segment CODE, start - 0x100, 0xFFFF, 0x9A
  movl %ebp, %eax
  descriptor CODE, 0xFFFF, 0x9A
  movl %ebp, %eax
  descriptor DATA, 0xFFFF, 0x92
  segment MAIN, tss_main, 0x67, 0x89
  segment JUMPED, tss_jumped, 0x67, 0x89
  segment CALLED, tss_called, 0x67, 0x89
  segment FAULTED, tss_faulted, 0x67, 0x89
  segment SOFTWARE, tss_software, 0x67, 0x89
  segment ABSENT, tss_jumped, 0x67, 0x09
  segment BROKEN, tss_broken, 0x67, 0x89
  segment REPAIR, tss_repair, 0x67, 0x89
  segment TRAPPED, tss_trapped, 0x67, 0x89
  segment VIRTUAL, tss_virtual, 0x67, 0x89
  segment RING, tss_ring, 0x67, 0x89
  movl %ebp, %eax
  descriptor CODE3, 0xFFFF, 0xFA
  movl %ebp, %eax
  descriptor DATA3, 0xFFFF, 0xF2

  task tss_jumped, jumped, stack_a
  task tss_called, called, stack_b
  task tss_faulted, faulted, stack_c
  task tss_software, software, stack_d
  task tss_broken, broken, stack_e
  movw $BAD, (tss_broken - start + 0x154)
  task tss_repair, repair, stack_f
  task tss_trapped, trapped, stack_g
  movb $1, (tss_trapped - start + 0x164)
  # the virtual 8086 task: real mode segments, IOPL 3, and a stack for its way out
  task tss_virtual, virtual, stack_h
  movw $0x3002, (tss_virtual - start + 0x124)
  movw $2, (tss_virtual - start + 0x126)
  movw (real_segment - start + 0x100), %ax
  movw %ax, (tss_virtual - start + 0x148)
  movw %ax, (tss_virtual - start + 0x14C)
  movw %ax, (tss_virtual - start + 0x150)
  movw %ax, (tss_virtual - start + 0x154)
  movw $(stack_v - start + 0x100), (tss_virtual - start + 0x104)
  movw $DATA, (tss_virtual - start + 0x108)

  # the task at privilege level 3: its stack selector is bad; SS0:ESP0 for its way out
  task tss_ring, ring, stack_r
  movw $(CODE3 + 3), (tss_ring - start + 0x14C)
  movw $(BAD + 3), (tss_ring - start + 0x150)
  movw $(DATA3 + 3), (tss_ring - start + 0x148)
  movw $(DATA3 + 3), (tss_ring - start + 0x154)
  movw $(stack_k - start + 0x100), (tss_ring - start + 0x104)
  movw $DATA, (tss_ring - start + 0x108)

  gate 1, debug, 0x8600
  taskgate 10, REPAIR
  gate 11, absent, 0x8600
  taskgate 13, FAULTED
  taskgate 0x40, SOFTWARE
  gate 0x41, leave, 0xEE00
  gate 0x42, ring_leave, 0xEE00

  linear gdt
  movl %eax, (gdtr - start + 0x102)
  linear idt
  movl %eax, (idtr - start + 0x102)
  lgdtl (gdtr - start + 0x100)
  lidtl (idtr - start + 0x100)
  movl %cr0, %eax
  orb $1, %al
  movl %eax, %cr0
  ljmp $CODE, $(protected - start + 0x100)
protected:
  movw $DATA, %ax
  movw %ax, %ds
  movw %ax, %es
  movw %ax, %ss
  movw $(stack_main - start + 0x100), %sp
  movw $MAIN, %ax
  ltr %ax

  # 1: JMP there and back
  ljmp $JUMPED, $0
  cmpb $0x89, (gdt - start + 0x105 + JUMPED)
  jne second
  cmpb $0x8B, (gdt - start + 0x105 + MAIN)
  jne second
  cmpb $1, (seen - start + 0x100)
  jne second
  passed 1

second:
  # 2: CALL, twice
  movb $0, (seen - start + 0x100)
  lcall $CALLED, $0
  lcall $CALLED, $0
  pushfw
  popw %ax
  testw $0x4000, %ax
  jnz third
  cmpb $0x89, (gdt - start + 0x105 + CALLED)
  jne third
  cmpb $2, (seen - start + 0x100)
  jne third
  passed 2

third:
  # 4: a software interrupt through a task gate
  movb $0, (seen - start + 0x100)
  int $0x40
  cmpb $1, (seen - start + 0x100)
  jne fourth
  passed 4

fourth:
  # 8: a selector behind the GDT's end; the handler's task steps over the load
  movw $BAD, %ax
  movw %ax, %es

  # 16: the fault comes before the switch
  ljmp $ABSENT, $0

  # 32: the faults come after the switch
  ljmp $BROKEN, $0
  ljmp $RING, $0
  cmpw $0x0101, (broke - start + 0x100)
  jne 1f
  passed 32
1:

  # 64
  ljmp $TRAPPED, $0

  # 128
  ljmp $VIRTUAL, $0

  movw $DATA, %ax
  movw %ax, %ds
  movw %ax, %es
  movl %cr0, %eax
  andb $0xFE, %al
  movl %eax, %cr0
  .byte 0xEA
  .word back - start + 0x100
real_segment:
  .word 0
back:
  movw %cs, %ax
  movw %ax, %ds
  movw %ax, %es
  movw %ax, %ss
  movw $0xFFFE, %sp
  lidtl (real_idtr - start + 0x100)
  sti
  movb (result - start + 0x100), %al
  movb $0x4C, %ah
  int $0x21

jumped:
  pushfw
  popw %ax
  testw $0x4000, %ax
  jnz 1f
  movl %cr0, %eax
  testb $8, %al
  jz 1f
  clts
  movb $1, (seen - start + 0x100)
1:
  ljmp $MAIN, $0

called:
  pushfw
  popw %ax
  testw $0x4000, %ax
  jz 1f
  cmpw $MAIN, (tss_called - start + 0x100)
  jne 1f
  cmpb $0x8B, (gdt - start + 0x105 + MAIN)
  jne 1f
  incb (seen - start + 0x100)
1:
  iretw
  jmp called

software:
  pushfw
  popw %ax
  testw $0x4000, %ax
  jz 1f
  cmpw $MAIN, (tss_software - start + 0x100)
  jne 1f
  incb (seen - start + 0x100)
1:
  iretw
  jmp software

faulted:
  popl %eax
  cmpl $BAD, %eax
  jne 1f
  passed 8
1:
  # behind MOV ES,AX
  addw $2, (tss_main - start + 0x120)
  iretw
  jmp faulted

# the #NP handler of the main task: behind the far jump, without the error code
absent:
  popw %ax
  cmpw $ABSENT, %ax
  jne 1f
  passed 16
1:
  movw %sp, %bx
  addw $5, %ss:(%bx)
  iretw

# the #TS handler, a task of its own: mends the DS of the broken task
repair:
  popl %eax
  cmpw $RING, (tss_repair - start + 0x100)
  je mend_ring
  cmpl $BAD, %eax
  jne 1f
  cmpw $BROKEN, (tss_repair - start + 0x100)
  jne 1f
  movb $1, (mended - start + 0x100)
1:
  movw $DATA, (tss_broken - start + 0x154)
  iretw
  jmp repair

mend_ring:
  cmpl $BAD, %eax
  jne 1f
  movw $(DATA3 + 3), (tss_ring - start + 0x150)
1:
  iretw
  jmp repair

broken:
  cmpb $1, (mended - start + 0x100)
  jne 1f
  movb $1, (broke - start + 0x100)
1:
  ljmp $MAIN, $0

ring:
  movw %cs, %ax
  andb $3, %al
  cmpb $3, %al
  jne 1f
  int $0x42
1:
  hlt

# from privilege level 3 through a 32 bit gate: EIP, CS, ... on the stack of level 0
ring_leave:
  movw $DATA, %ax
  movw %ax, %ds
  movw %sp, %bx
  movb %ss:4(%bx), %al
  andb $3, %al
  cmpb $3, %al
  jne 1f
  movb $1, (ringed - start + 0x100)
1:
  ljmp $MAIN, $0

debug:
  movb $1, (trap - start + 0x100)
  iretw

trapped:
  cmpb $1, (trap - start + 0x100)
  jne 1f
  passed 64
1:
  ljmp $MAIN, $0

# runs in virtual 8086 mode, with the segment of the program
virtual:
  int $0x41

# from virtual 8086 mode through a 32 bit gate: EIP, CS, EFLAGS, ... on the stack
leave:
  movw $DATA, %ax
  movw %ax, %ds
  movw %sp, %bx
  testb $2, %ss:10(%bx)
  jz 1f
  passed 128
1:
  ljmp $MAIN, $0

gdtr:
  .word 0x80 - 1
  .long 0
idtr:
  .word 0x43 * 8 - 1
  .long 0
real_idtr:
  .word 0x3FF
  .long 0
result:
  .byte 0
seen:
  .byte 0
mended:
  .byte 0
trap:
  .byte 0
# side by side: both are checked as one word
broke:
  .byte 0
ringed:
  .byte 0

# behind the file, zeroed at the start: the tables, the TSSes and the stacks (each ends at its label)
area:
.set gdt, area + 0x0
.set idt, area + 0x80
.set tss_main, area + 0x298
.set tss_jumped, area + 0x300
.set tss_called, area + 0x368
.set tss_faulted, area + 0x3d0
.set tss_software, area + 0x438
.set tss_broken, area + 0x4a0
.set tss_repair, area + 0x508
.set tss_trapped, area + 0x570
.set tss_virtual, area + 0x5d8
.set tss_ring, area + 0x640
.set stack_main, area + 0x708
.set stack_a, area + 0x768
.set stack_b, area + 0x7c8
.set stack_c, area + 0x828
.set stack_d, area + 0x888
.set stack_e, area + 0x8e8
.set stack_f, area + 0x948
.set stack_g, area + 0x9a8
.set stack_h, area + 0xa08
.set stack_v, area + 0xa68
.set stack_r, area + 0xac8
.set stack_k, area + 0xb28
.set AREA, 0xb28
