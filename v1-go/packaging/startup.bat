@echo off
rem Windows holds back the programs of the Startup folder after sign-in. This removes the wait, for this user only.
set K=HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize
if /i "%~1"=="undo" goto undo
reg add "%K%" /v StartupDelayInMSec /t REG_DWORD /d 0 /f
reg add "%K%" /v WaitForIdleState /t REG_DWORD /d 0 /f
echo.
echo Xong. Khoi dong lai may de co tac dung.
goto end
:undo
reg delete "%K%" /v StartupDelayInMSec /f
reg delete "%K%" /v WaitForIdleState /f
:end
if not "%~2"=="quiet" pause
