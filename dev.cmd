@echo off
rem Pulls, builds, and starts Retrace. See scripts\dev.ps1 for the options.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\dev.ps1" %*
if errorlevel 1 pause
