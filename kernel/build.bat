@echo off
rem Builds the Rust kernel into <OUT>\esp\EFI\BOOT\BOOTX64.EFI (default OUT = ..\build-rs).
setlocal
cd /d "%~dp0"
if not defined OUT set "OUT=..\build-rs"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release || exit /b 1
if not exist "%OUT%\esp\EFI\BOOT" mkdir "%OUT%\esp\EFI\BOOT"
copy /y target\x86_64-unknown-uefi\release\derpos.efi "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" >nul || exit /b 1
echo Built %OUT%\esp\EFI\BOOT\BOOTX64.EFI
