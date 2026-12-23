@echo off
rem Double-click this file. Windows asks for permission once.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0nastavit-windows.ps1" %*
if errorlevel 1 pause
