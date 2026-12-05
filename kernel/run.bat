@echo off
rem Builds the Rust kernel and boots it in QEMU. Extra QEMU options pass through.
setlocal
cd /d "%~dp0.."
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
set "OUT=..\build-rs"
call kernel\build.bat || exit /b 1
cd /d "%~dp0.."
if not exist build-rs\vars.fd copy /y "%QEMU_DIR%\share\edk2-i386-vars.fd" build-rs\vars.fd >nul
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m 256 -net none -serial stdio ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build-rs\vars.fd ^
  -drive format=raw,file=fat:build-rs\esp,if=none,id=boot,readonly=on -device virtio-blk-pci,drive=boot,bootindex=1 ^
  %*
