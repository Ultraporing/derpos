@echo off
rem Starts DerpOS in QEMU straight into Doom, click into the window to give it the mouse.
rem The mouse is relative: Ctrl+Alt+G gives it back to Windows. In DerpOS, Windows key or Alt+Tab free it.
rem Needs your own game data: "run-doom.bat C:\path\DOOM.WAD", or the variable DOOM_WAD, or .scratch\doom\DOOM2.WAD or DOOM.WAD.
rem The name decides the game: DOOM.WAD is taken as Ultimate Doom and copied as DOOMU.WAD, others keep theirs.
rem DOOM.EXE is built when it is missing or LLVM_BIN is set (see userland\doom\README.md).
setlocal
set "WAD=%~f1"
cd /d "%~dp0..\.."
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
if "%~1"=="" set "WAD=%DOOM_WAD%"
if not defined WAD if exist .scratch\doom\DOOM2.WAD set "WAD=%CD%\.scratch\doom\DOOM2.WAD"
if not defined WAD set "WAD=%CD%\.scratch\doom\DOOM.WAD"
if not exist "%WAD%" echo No game data at "%WAD%". Use: run-doom.bat path\to\DOOM.WAD & exit /b 1
for %%f in ("%WAD%") do set "NAME=%%~nxf"
if /i "%NAME%"=="DOOM.WAD" set "NAME=DOOMU.WAD"
if not defined FULL set "FAST=1"
call kernel\build.bat || exit /b 1
cd /d "%~dp0..\.."
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release --manifest-path tools\derptool\Cargo.toml || exit /b 1
set "TOOL=tools\derptool\target\release\derptool.exe"
set "EXE=userland\doom\target\DOOM.EXE"
set "BUILD="
if defined LLVM_BIN set "BUILD=1"
if not exist "%EXE%" set "BUILD=1"
if defined BUILD "%TOOL%" doom || exit /b 1
if not exist build-rs\vars.fd copy /y "%QEMU_DIR%\share\edk2-i386-vars.fd" build-rs\vars.fd >nul
> build-rs\autorun.txt echo mount d1p1
>> build-rs\autorun.txt echo gui
>> build-rs\autorun.txt echo run doom.exe
if exist build-rs\doom-boot.img del build-rs\doom-boot.img || exit /b 1
"%TOOL%" bootstick build-rs\doom-boot.img build-rs\esp\EFI\BOOT\BOOTX64.EFI build-rs\autorun.txt || exit /b 1
if exist build-rs\doom-data.img del build-rs\doom-data.img || exit /b 1
"%TOOL%" mkdisk build-rs\doom-data.img "DOOM.EXE=%EXE%" "%NAME%=%WAD%" || exit /b 1
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m 512 -smp 4 -net none -serial stdio -accel whpx,kernel-irqchip=off -accel tcg ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build-rs\vars.fd ^
  -drive format=raw,file=build-rs\doom-boot.img,if=none,id=boot -device ide-hd,drive=boot,bus=ide.0,bootindex=0 ^
  -drive format=raw,file=build-rs\doom-data.img,if=none,id=data -device ide-hd,drive=data,bus=ide.1 ^
  -display gtk,window-close=on,grab-on-hover=on,zoom-to-fit=on ^
  -device qemu-xhci,id=xhci -device usb-tablet ^