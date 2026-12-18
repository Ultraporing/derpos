@echo off
rem Builds the Rust kernel into <OUT>\esp\EFI\BOOT\BOOTX64.EFI (default OUT = ..\build-rs).
setlocal
cd /d "%~dp0"
if not defined OUT set "OUT=..\build-rs"
rem FAST=1: no link time optimization, parallel and incremental (seconds instead of half a minute). The run scripts set
rem it unless FULL is defined; releases and CI stay fully optimized.
if defined FAST set "CARGO_PROFILE_RELEASE_LTO=false"
if defined FAST set "CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16"
if defined FAST set "CARGO_PROFILE_RELEASE_INCREMENTAL=true"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release || exit /b 1
rem user mode test program (needs: rustup target add x86_64-unknown-none)
pushd ..\userland\linux\demo
cargo build --release || (popd & exit /b 1)
popd
if not exist "%OUT%\esp\EFI\BOOT" mkdir "%OUT%\esp\EFI\BOOT"
copy /y target\x86_64-unknown-uefi\release\derpos.efi "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" >nul || exit /b 1
rem Secure Boot: set SB_KEY and SB_CERT (PEM files outside the repository) to sign.
if defined SB_KEY (
  cargo build --release --manifest-path ..\tools\derptool\Cargo.toml || exit /b 1
  ..\tools\derptool\target\release\derptool.exe sign-efi --key "%SB_KEY%" --cert "%SB_CERT%" "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" -o "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" || exit /b 1
)
rem DerpScript examples: the ESP folder scripts (from examples\)
if exist ..\examples xcopy /y /i /q ..\examples\*.ds "%OUT%\esp\scripts\" >nul
echo Built %OUT%\esp\EFI\BOOT\BOOTX64.EFI
