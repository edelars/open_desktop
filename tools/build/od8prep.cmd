@echo off
setlocal EnableExtensions EnableDelayedExpansion
rem The host must provide one blank target of the exact requested size and
rem only two other NVMe disks, each smaller than 32 GiB, with no hotplug.
set "list=%TEMP%\od8-disks.txt"
set "script=%TEMP%\od8-partitions.txt"
echo list disk | diskpart > "%list%" || goto fail
set /a matches=0
set /a disks=0
set /a headers=0
set "target="
rem Parse the en-US disk rows with CMD builtins: stock Setup WinPE has no findstr.
for /f "usebackq tokens=1-7" %%a in ("%list%") do (
  if "%%a"=="Disk" if "%%b"=="###" (
    if not "%%c"=="Status" goto fail
    if not "%%d"=="Size" goto fail
    if not "%%e"=="Free" goto fail
    set /a headers+=1
  )
  if "%%a"=="Disk" if not "%%b"=="###" (
    if "%%b"=="" goto fail
    if "%%d"=="" goto fail
    if "%%f"=="" goto fail
    for /f "delims=0123456789" %%h in ("%%b") do goto fail
    if defined seen_%%b goto fail
    set "seen_%%b=1"
    for /f "delims=0123456789" %%h in ("%%d") do goto fail
    for /f "delims=0123456789" %%h in ("%%f") do goto fail
    if not "%%c"=="Online" goto fail
    if not "%%e"=="B" if not "%%e"=="KB" if not "%%e"=="MB" if not "%%e"=="GB" if not "%%e"=="TB" goto fail
    if not "%%g"=="B" if not "%%g"=="KB" if not "%%g"=="MB" if not "%%g"=="GB" if not "%%g"=="TB" goto fail
    set /a disks+=1
    if "%%e"=="GB" if "%%d"=="%~2" (
      set /a matches+=1
      set "target=%%b"
    )
  )
)
if not "!headers!"=="1" goto fail
if not "!disks!"=="3" goto fail
if not "!matches!"=="1" goto fail
if not "!target!"=="%~1" goto fail
> "%script%" echo select disk %~1 || goto fail
>> "%script%" echo clean || goto fail
>> "%script%" echo convert gpt || goto fail
>> "%script%" echo create partition efi size=260 || goto fail
>> "%script%" echo format quick fs=fat32 label=System || goto fail
>> "%script%" echo create partition msr size=16 || goto fail
>> "%script%" echo create partition primary || goto fail
>> "%script%" echo format quick fs=ntfs label=Windows || goto fail
diskpart /s "%script%" || goto fail
exit /b 0
:fail
wpeutil shutdown
rem Never let Setup proceed if shutdown itself fails or returns early.
:halt
goto halt
