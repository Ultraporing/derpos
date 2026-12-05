@echo off
rem Builds BOOTX64.EFI. Optional: set OUT=<dir> to build somewhere else than "build".
setlocal
cd /d "%~dp0"
if not defined OUT set "OUT=build"
if defined VSCMD_VER goto build
set "VSINSTALLER=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer"
set "PATH=%PATH%;%VSINSTALLER%"
for /f "usebackq delims=" %%i in (`"%VSINSTALLER%\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSDIR=%%i"
if not defined VSDIR (echo Visual Studio C++ build tools not found & exit /b 1)
call "%VSDIR%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1

:build
if not exist "%OUT%\obj" mkdir "%OUT%\obj"
if not exist "%OUT%\esp\EFI\BOOT" mkdir "%OUT%\esp\EFI\BOOT"
ml64 /nologo /c /Fo"%OUT%\obj\interrupts.obj" src\interrupts.asm >nul || exit /b 1
cl /nologo /c /W4 /WX /O2 /GS- /Gs1000000 /Zl /utf-8 /Fo"%OUT%\obj\\" src\*.c || exit /b 1
link /nologo /WX /SUBSYSTEM:EFI_APPLICATION /ENTRY:efi_main /NODEFAULTLIB /MACHINE:X64 /OUT:"%OUT%\esp\EFI\BOOT\BOOTX64.EFI" "%OUT%\obj\*.obj" || exit /b 1
echo Built %OUT%\esp\EFI\BOOT\BOOTX64.EFI
