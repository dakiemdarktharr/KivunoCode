@"%~1" --logfile "%~dp0%~n1.libtest"
@set KIVUNO_STATUS=%errorlevel%
@if exist "%~dp0%~n1.libtest" "%~1" --list --format terse > "%~dp0%~n1.list"
@exit /b %KIVUNO_STATUS%
