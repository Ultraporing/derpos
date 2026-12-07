@echo off
rem Builds the Rust kernel and boots it in QEMU like an installed system: build-rs\system.img is an internal disk
rem with a DerpOS system partition that keeps its files (derpos.conf) between runs; only the kernel is replaced.
rem "run.bat --live" boots like from an install stick instead: a fresh USB stick (build-rs\live.img), with the
rem system disk attached beside it if there is one. Delete system.img to start over. Other options go to QEMU.
rem "run.bat --mouse" gives a relative mouse instead of the tablet, for games: a click in the window grabs the
rem pointer, Ctrl+Alt+G lets it go.
setlocal
cd /d "%~dp0.."
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
set "OUT=..\build-rs"
set "LIVE="
if /i "%~1"=="--live" set "LIVE=1"
if /i "%~2"=="--live" set "LIVE=1"
set "TABLET=-device usb-tablet,bus=usb.0"
set "MOUSE="
if /i "%~1"=="--mouse" set "MOUSE=1"
if /i "%~2"=="--mouse" set "MOUSE=1"
if defined MOUSE set "TABLET="
rem keep the rest as typed: cmd would split QEMU options at commas and equal signs
set EXTRA=%*
if defined LIVE set EXTRA=%EXTRA:--live=%
if defined MOUSE set EXTRA=%EXTRA:--mouse=%
call kernel\build.bat || exit /b 1
cd /d "%~dp0.."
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
  "%TOOL%" bootstick build-rs\system.img "%KERNEL%" || exit /b 1
  set DISKS=-drive format=raw,file=build-rs\system.img,if=none,id=system -device ide-hd,drive=system,bus=ide.0,bootindex=0
)
if defined LIVE if exist build-rs\system.img set DISKS=%DISKS% -drive format=raw,file=build-rs\system.img,if=none,id=system -device ide-hd,drive=system,bus=ide.0
rem on the processor itself where Windows allows it (feature "Windows Hypervisor Platform"), else emulated
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m 512 -smp 4 -net none -serial stdio -accel whpx,kernel-irqchip=off -accel tcg ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build-rs\vars.fd ^
  -device qemu-xhci,id=usb %TABLET% ^
  %DISKS% %EXTRA%
