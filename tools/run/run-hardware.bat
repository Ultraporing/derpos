@echo off
rem Starts DerpOS in QEMU like run.bat and attaches all physical disks of this PC (SATA, NVMe, USB), so that DerpOS
rem sees the real partitions and installed systems. Needs "Run as administrator" (raw disk access).
rem Nothing is ever written to a real disk: every one is opened with snapshot=on, so QEMU reads it and keeps what
rem DerpOS writes in a temporary file under .scratch\tmp that is gone when QEMU ends. Windows keeps using its disks
rem meanwhile, so what DerpOS reads of a mounted volume may be out of date or not quite consistent.
rem "run-hardware.bat 0 2" attaches only the disks with these numbers (as diskmgmt.msc shows them).
rem More QEMU options: set the variable EXTRA_QEMU. Memory: set MEMORY (MB). DerpOS loads a file up to a quarter of
rem the memory (at most 512 MiB), so real programs need more than the 512 MB of run.bat.
setlocal enabledelayedexpansion
net session >nul 2>&1
if errorlevel 1 if not defined DRYRUN echo Please start this file with "Run as administrator". & pause & exit /b 1
cd /d "%~dp0..\.."
if not exist .scratch\tmp mkdir .scratch\tmp
set "TMP=%CD%\.scratch\tmp"
set "TEMP=%CD%\.scratch\tmp"
set "DISKNUMBERS=%*"
if not defined DISKNUMBERS for /f %%n in ('powershell -NoProfile -Command "(Get-Disk | Sort-Object Number).Number"') do set "DISKNUMBERS=!DISKNUMBERS! %%n"
if not defined DISKNUMBERS echo No disks found. & exit /b 1
if not defined MEMORY set "MEMORY=4096"
rem a network card behind QEMU's NAT (run.bat starts without one); DerpOS reaches the internet, nothing reaches in
set "HW= -nic user,model=e1000e"
set /a COUNT=0
for %%n in (%DISKNUMBERS%) do (
  rem an AHCI controller has six ports
  set /a CONTROLLER=COUNT/6, PORT=COUNT%%6, COUNT+=1
  if !PORT!==0 set "HW=!HW! -device ahci,id=hw!CONTROLLER!"
  set "HW=!HW! -drive file=\\.\PhysicalDrive%%n,format=raw,if=none,id=disk%%n,snapshot=on"
  set "HW=!HW! -device ide-hd,drive=disk%%n,bus=hw!CONTROLLER!.!PORT!"
)
echo Physical disks, read only:%DISKNUMBERS%
if defined DRYRUN echo !HW! %EXTRA_QEMU% & exit /b 0
endlocal & set "TMP=%TMP%" & set "TEMP=%TEMP%" & set "MEMORY=%MEMORY%" & call "%~dp0run.bat" %HW% %EXTRA_QEMU%
