@rem With a runner, rustdoc leaves this out and runs all documentation tests in one process.
@set "RUSTDOC_DOCTEST_BIN_PATH=%~1"
@rem A documentation test or a custom harness gets no arguments, as without this wrapper.
@if "%~n1"=="rust_out" goto plain
@findstr /m /c:"RUST_TEST_SHUFFLE" < "%~1" > nul || goto plain
@"%~1" --logfile "%~dp0%~n1.libtest"
@set KIVUNO_STATUS=%errorlevel%
@if exist "%~dp0%~n1.libtest" "%~1" --list --format terse > "%~dp0%~n1.list"
@exit /b %KIVUNO_STATUS%
:plain
@"%~1"
@exit /b %errorlevel%
