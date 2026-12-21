@echo off
rem Steam runs this once per install (scripts\steam\installscript.vdf).
rem It installs Microsoft's WebView2 Runtime, which draws the app's window,
rem only when this PC lacks it. Exit code 0 tells Steam the step is done;
rem anything else makes Steam try again at the next launch.
setlocal
set "KEY=Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
call :has "HKLM\SOFTWARE\%KEY%" /reg:32 && exit /b 0
call :has "HKLM\SOFTWARE\%KEY%" /reg:64 && exit /b 0
call :has "HKCU\Software\%KEY%" && exit /b 0
"%~dp0MicrosoftEdgeWebview2Setup.exe" /silent /install
exit /b %ERRORLEVEL%

rem Microsoft's check: a "pv" version that is present and not 0.0.0.0.
:has
set "PV="
for /f "tokens=3" %%v in ('reg query %1 /v pv %2 2^>nul ^| findstr /i /r /c:"pv  *REG_SZ"') do set "PV=%%v"
if not defined PV exit /b 1
if "%PV%"=="0.0.0.0" exit /b 1
exit /b 0
