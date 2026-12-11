@echo off
rem Makes the Android signing key in H:\dev\android\keys (see make-android-key.ps1). Run once.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0make-android-key.ps1"
pause
