@echo off
rem Builds the Rust kernel and boots it in QEMU like an installed system: build-rs\system.img is an internal disk
rem with a loader-only ESP and the system volume DSystem that keeps its files (derpos.conf) between runs; only the
rem kernel is replaced. An image of the old layout stays: "install --migrate d0p2 --yes" in DerpOS moves it.
rem "run.bat --live" boots like from an install stick instead: a fresh USB stick (build-rs\live.img), with the
rem system disk attached beside it if there is one. Delete system.img to start over. Other options go to QEMU.
rem The standard configuration is below; change it there, or set a variable of the same name before the call.
rem The pointer follows the host's (a USB tablet). For games that turn with the mouse use run-doom.bat.
setlocal
cd /d "%~dp0..\.."
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
set "OUT=..\build-rs"
set "LIVE="
if /i "%~1"=="--live" set "LIVE=1"
if /i "%~2"=="--live" set "LIVE=1"
rem ---- standard configuration ----
if not defined MEMORY set "MEMORY=512"
if not defined CPUS set "CPUS=4"
rem --------------------------------
rem keep the rest as typed: cmd would split QEMU options at commas and equal signs
set EXTRA=%*
if defined LIVE set EXTRA=%EXTRA:--live=%
if not defined FULL set "FAST=1"
call kernel\build.bat || exit /b 1
cd /d "%~dp0..\.."
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release --manifest-path tools\derptool\Cargo.toml || exit /b 1
set "TOOL=tools\derptool\target\release\derptool.exe"
set "KERNEL=build-rs\esp\EFI\BOOT\BOOTX64.EFI"
if not exist build-rs\vars.fd copy /y "%QEMU_DIR%\share\edk2-i386-vars.fd" build-rs\vars.fd >nul
if defined LIVE (
  if exist build-rs\live.img del build-rs\live.img || exit /b 1
  "%TOOL%" bootstick build-rs\live.img "%KERNEL%" || exit /b 1
  set DISKS=-drive format=raw,file=build-rs\live.img,if=none,id=live -device usb-storage,bus=usb.0,drive=live,bootindex=0
) else (
  "%TOOL%" bootstick build-rs\system.img "%KERNEL%" size=446 || exit /b 1
  set DISKS=-drive format=raw,file=build-rs\system.img,if=none,id=system -device ide-hd,drive=system,bus=ide.0,bootindex=0
)
if defined LIVE if exist build-rs\system.img set DISKS=%DISKS% -drive format=raw,file=build-rs\system.img,if=none,id=system -device ide-hd,drive=system,bus=ide.0
rem on the processor itself where Windows allows it (feature "Windows Hypervisor Platform"), else emulated
rem -cpu max: all the processor offers (random numbers, AVX, AES, SHA); QEMU's default is a very old one
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m %MEMORY% -smp %CPUS% -net none -serial stdio -accel whpx,kernel-irqchip=off -accel tcg -cpu max ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build-rs\vars.fd ^
  -device qemu-xhci,id=usb -device usb-tablet,bus=usb.0 ^
  %DISKS% %EXTRA%
