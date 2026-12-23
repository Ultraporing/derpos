# The OPL rhythm test program T27.COM of the dos-sound regress group (bytes in programs.rs): a tom-tom at 1000 Hz keyed
# only through register BDh (channel 8 itself is never keyed), held for about half a second. Build like t26.s.
.code16
.intel_syntax noprefix
start:
  mov si, 0
next:
  .att_syntax
  movw $(0x100 + table - start), %bx
  .intel_syntax noprefix
  mov ax, word ptr [bx + si]
  cmp al, 0
  je play
  .att_syntax
  callw write
  .intel_syntax noprefix
  add si, 2
  jmp next
play:
  mov ah, 0
  int 0x1A
  mov bx, dx
wait:
  mov ah, 0
  int 0x1A
  sub dx, bx
  cmp dx, 9
  jb wait
  mov ax, 0x20BD
  .att_syntax
  callw write
  .intel_syntax noprefix
  mov ax, 0x4C1B
  int 0x21
# al = register, ah = value
write:
  mov dx, 0x388
  out dx, al
  in al, dx
  in al, dx
  inc dx
  mov al, ah
  out dx, al
  dec dx
  mov cx, 35
delay:
  in al, dx
  loop delay
  .att_syntax
  retw
  .intel_syntax noprefix
table:
  .byte 0x01, 0x20
  .byte 0x32, 0x01
  .byte 0x52, 0x00
  .byte 0x72, 0xF0
  .byte 0x92, 0x0F
  .byte 0xA8, 0x93
  .byte 0xB8, 0x16
  .byte 0xBD, 0x24
  .byte 0x00, 0x00
