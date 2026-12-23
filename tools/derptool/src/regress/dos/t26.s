# The SB16 test program T26.COM of the dos regress group (bytes in programs.rs). Build:
#   llvm-mc --triple=i386-none-elf -filetype=obj t26.s -o t26.o && llvm-objcopy -O binary --only-section=.text t26.o t26.com
.code16
.intel_syntax noprefix
start:
  xor ax, ax
  mov es, ax
  .att_syntax
  movw $(0x100 + handler - start), %bx
  .intel_syntax noprefix
  mov word ptr es:[0x3C], bx
  mov word ptr es:[0x3E], cs
  push cs
  pop es
  mov byte ptr [0x500], 0
  in al, 0x21
  and al, 0x7F
  out 0x21, al
  mov dx, 0x226
  mov al, 1
  out dx, al
  mov al, 0
  out dx, al
  mov dx, 0x22A
  in al, dx
  mov ah, 2
  cmp al, 0xAA
  jne fail
  mov dx, 0x22C
  mov al, 0xE1
  out dx, al
  mov dx, 0x22A
  in al, dx
  mov ah, 3
  cmp al, 4
  jne fail
  in al, dx
  cmp al, 5
  jne fail
  mov dx, 0x224
  mov al, 0x80
  out dx, al
  inc dx
  in al, dx
  mov ah, 4
  cmp al, 4
  jne fail
  dec dx
  mov al, 0x81
  out dx, al
  inc dx
  in al, dx
  cmp al, 0x22
  jne fail
  mov dx, 0x22C
  mov al, 0xD1
  out dx, al
  cld
  mov di, 0x600
  mov cx, 32
fill:
  mov ax, 0x3000
  stosw
  xor ax, ax
  stosw
  loop fill
  mov ax, cs
  mov dx, ax
  shl ax, 4
  shr dx, 12
  add ax, 0x600
  adc dx, 0
  mov bx, ax
  shr bx, 1
  test dl, 1
  jz nohigh
  or bx, 0x8000
nohigh:
  and dl, 0xFE
  mov cl, dl
  mov al, 5
  out 0xD4, al
  out 0xD8, al
  mov al, 0x49
  out 0xD6, al
  mov al, bl
  out 0xC4, al
  mov al, bh
  out 0xC4, al
  mov al, cl
  out 0x8B, al
  mov al, 63
  out 0xC6, al
  mov al, 0
  out 0xC6, al
  mov al, 1
  out 0xD4, al
  mov dx, 0x22C
  mov al, 0x41
  out dx, al
  mov al, 0x56
  out dx, al
  mov al, 0x22
  out dx, al
  mov al, 0xB0
  out dx, al
  mov al, 0x30
  out dx, al
  mov al, 63
  out dx, al
  mov al, 0
  out dx, al
  sti
wait:
  hlt
  cmp byte ptr [0x500], 0
  je wait
  mov al, byte ptr [0x501]
  and al, 3
  mov ah, 6
  cmp al, 2
  jne fail
  mov ax, 0x4C10
  int 0x21
fail:
  mov al, ah
  mov ah, 0x4C
  int 0x21
handler:
  push ax
  push dx
  mov dx, 0x224
  mov al, 0x82
  out dx, al
  inc dx
  in al, dx
  mov byte ptr cs:[0x501], al
  mov byte ptr cs:[0x500], 1
  mov dx, 0x22F
  in al, dx
  mov al, 0x20
  out 0x20, al
  pop dx
  pop ax
  iret
