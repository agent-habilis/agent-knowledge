# Trap

* [Temporary folders with a dot name make path tests pass for the wrong reason](temp-folders-with-a-dot-name.md) - tempfile names folders .tmpXXXX, and write refuses dot segments, so a test of path escapes can pass without testing them.
* [The OKF crates crash or stall on some files](okf-parser-on-hostile-files.md) - Never give a file to okf-core 0.3.0 without the guard in checks.rs: deep nesting aborts the server and many brackets stall it.
