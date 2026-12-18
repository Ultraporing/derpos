@echo off
rem Starts DerpOS in QEMU and runs your 64 bit Windows DOSBox Staging in it. It does NOT run yet: this shows how far
rem it gets. Needs the DOSBox folder: "run-dosbox.bat <folder with dosbox.exe>", default .scratch\dosbox\files.
rem Its C runtime is taken from your Windows (ucrtbase.dll). Nothing of this goes into the repository.
setlocal enabledelayedexpansion
set "DOSBOX=%~f1"
cd /d "%~dp0..\.."
if "%~1"=="" set "DOSBOX=%CD%\.scratch\dosbox\files"
if not exist "%DOSBOX%\dosbox.exe" echo No dosbox.exe in "%DOSBOX%". & exit /b 1
if not defined QEMU_DIR set "QEMU_DIR=F:\qemu"
if not defined FULL set "FAST=1"
call kernel\build.bat || exit /b 1
cd /d "%~dp0..\.."
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release --manifest-path tools\derptool\Cargo.toml || exit /b 1
set "TOOL=tools\derptool\target\release\derptool.exe"
set FILES="ucrtbase.dll=%SystemRoot%\System32\ucrtbase.dll"
for %%f in ("%DOSBOX%\*.exe" "%DOSBOX%\*.dll") do set FILES=!FILES! "%%~nxf=%%~ff"
if not exist build-rs\vars.fd copy /y "%QEMU_DIR%\share\edk2-i386-vars.fd" build-rs\vars.fd >nul
> build-rs\autorun.txt echo mount d1p1
>> build-rs\autorun.txt echo run dosbox.exe --version
if exist build-rs\dosbox-boot.img del build-rs\dosbox-boot.img || exit /b 1
"%TOOL%" bootstick build-rs\dosbox-boot.img build-rs\esp\EFI\BOOT\BOOTX64.EFI build-rs\autorun.txt || exit /b 1
if exist build-rs\dosbox-data.img del build-rs\dosbox-data.img || exit /b 1
"%TOOL%" mkdisk build-rs\dosbox-data.img !FILES! || exit /b 1
"%QEMU_DIR%\qemu-system-x86_64.exe" -machine q35 -m 1024 -smp 4 -net none -serial stdio -accel whpx,kernel-irqchip=off -accel tcg ^
  -drive "if=pflash,format=raw,readonly=on,file=%QEMU_DIR%\share\edk2-x86_64-code.fd" ^
  -drive if=pflash,format=raw,file=build-rs\vars.fd ^
  -drive format=raw,file=build-rs\dosbox-boot.img,if=none,id=boot -device ide-hd,drive=boot,bus=ide.0,bootindex=0 ^
  -drive format=raw,file=build-rs\dosbox-data.img,if=none,id=data -device ide-hd,drive=data,bus=ide.1 %2 %3 %4 %5
