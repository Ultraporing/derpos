; Interrupt stubs and descriptor table loading (ml64).
extern isr_handler:proc

.code

; load_gdt(const void *gdtr) - loads the GDT and reloads all segment registers
load_gdt proc
    lgdt    fword ptr [rcx]
    mov     ax, 10h
    mov     ds, ax
    mov     es, ax
    mov     ss, ax
    mov     fs, ax
    mov     gs, ax
    pop     rdx                 ; return address
    push    8
    push    rdx
    db      48h, 0CBh           ; retfq: reloads CS
load_gdt endp

; call_on_stack(void (*fn)(void), void *stack_top) - switches stacks, never returns
call_on_stack proc
    mov     rsp, rdx            ; 16-byte aligned top
    xor     ebp, ebp
    sub     rsp, 32             ; shadow space; the call makes rsp = 8 mod 16
    call    rcx
@@: cli
    hlt
    jmp     @B
call_on_stack endp

load_tr proc
    mov     ax, 18h
    ltr     ax
    ret
load_tr endp

isr_common:
    push    rax
    push    rbx
    push    rcx
    push    rdx
    push    rsi
    push    rdi
    push    rbp
    push    r8
    push    r9
    push    r10
    push    r11
    push    r12
    push    r13
    push    r14
    push    r15
    cld
    mov     rcx, rsp            ; struct interrupt_frame *
    sub     rsp, 544            ; 32 shadow space + 512 FXSAVE, stays 16-byte aligned
    fxsave  [rsp+32]
    call    isr_handler
    fxrstor [rsp+32]
    add     rsp, 544
    pop     r15
    pop     r14
    pop     r13
    pop     r12
    pop     r11
    pop     r10
    pop     r9
    pop     r8
    pop     rbp
    pop     rdi
    pop     rsi
    pop     rdx
    pop     rcx
    pop     rbx
    pop     rax
    add     rsp, 16             ; vector and error code
    iretq

; One stub per vector. Push a dummy error code where the CPU does not.
MAKESTUB macro num
stub&num:
    if (num ne 8) and (num ne 10) and (num ne 11) and (num ne 12) and (num ne 13) and (num ne 14) and (num ne 17) and (num ne 21) and (num ne 29) and (num ne 30)
    push    0
    endif
    push    num
    jmp     isr_common
endm

vector = 0
repeat 256
    MAKESTUB %vector
    vector = vector + 1
endm

STUBADDR macro num
    dq      stub&num
endm

.data
public isr_stub_table
isr_stub_table label qword
vector = 0
repeat 256
    STUBADDR %vector
    vector = vector + 1
endm

end
