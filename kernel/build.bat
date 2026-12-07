@echo off
rem Builds the Rust kernel into <OUT>\esp\EFI\BOOT\BOOTX64.EFI (default OUT = ..\build-rs).
setlocal
cd /d "%~dp0"
if not defined OUT set "OUT=..\build-rs"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo build --release || exit /b 1
rem user mode test program (needs: rustup target add x86_64-unknown-none)
pushd ..\user
cargo build --release || (popd & exit /b 1)
popd
if not exist "%OUT%\esp\EFI\BOOT" mkdir "%OUT%\esp\EFI\BOOT"
copy /y target\x86_64-unknown-uefi\release\derpos.efi "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" >nul || exit /b 1
rem Secure Boot: set SB_KEY and SB_CERT (PEM files outside the repository) to sign.
if defined SB_KEY (
  cargo build --release --manifest-path ..\tools\derptool\Cargo.toml || exit /b 1
  ..\tools\derptool\target\release\derptool.exe sign-efi --key "%SB_KEY%" --cert "%SB_CERT%" "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" -o "%OUT%\esp\EFI\BOOT\BOOTX64.EFI" || exit /b 1
)
rem DerpScript examples: the ESP folder scripts
if exist ..\scripts xcopy /y /i /q ..\scripts\*.ds "%OUT%\esp\scripts\" >nul
echo Built %OUT%\esp\EFI\BOOT\BOOTX64.EFI
