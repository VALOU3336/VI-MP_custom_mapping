@echo off
rem tools\\install.cmd <runtime root> <original ViceHook SDK folder>
powershell.exe -NoProfile -File "%~dp0install.ps1" %*
exit /b %errorlevel%
