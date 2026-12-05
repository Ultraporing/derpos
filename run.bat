@echo off
setlocal
cd /d "%~dp0"
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
call "%~dp0build.bat" || exit /b 1
if not exist build\vars.fd copy /y "%QEMU_DIR%\share\edk2-i386-vars.fd" build\vars.fd >nul
rem Extra QEMU options can be passed through, e.g. a data disk:
rem   run.bat -drive format=raw,file=disk.img,if=none,id=data -device ide-hd,drive=data,bus=ide.1
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m 256 -net none -serial stdio ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build\vars.fd ^
  -drive format=raw,file=fat:build\esp,if=none,id=boot,readonly=on -device virtio-blk-pci,drive=boot,bootindex=1 ^
  %*
