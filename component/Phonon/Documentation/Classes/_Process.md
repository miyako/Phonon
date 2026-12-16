# _Process (internal convention)

This adapter launches a standalone executable through `4D.SystemWorker`; it is
not a native 4D plug-in loader. Features requiring native 4D SDK integration
belong to the separate host-installed plug-in architecture, not a private
component backend.

`cs._Process.new().execute(file : 4D.File; arguments : Collection; options : Object) : Object`
is the generic synchronous process adapter; `options.timeout` (seconds, default 30)
is the only option. `launch(file; arguments; options) : Object` starts the same
command without waiting and returns `{ok; worker}` (a `4D.SystemWorker` with stdin
open unless `options.closeInput` is True; a positive `options.timeout` bounds its
lifetime, none means unbounded, for a persistent worker). `command(file; arguments)`
builds and validates the quoted command line both use. Arguments must be Text, File or
Folder. File/Folder values are expanded to physical POSIX paths on macOS or
platform paths on Windows; NUL is rejected using exact string comparison.
Numeric, Boolean, Null, date/time and Collection values are rejected before
object-instance checks; plain Objects are also rejected. They return
`invalid_argument`, rather than raising a 4D object-type error or launching a process.

`quote(argument : Text) : Text` always quotes one argument. macOS double quotes
escape backslashes and quotes; Windows follows the CRT backslash-before-quote
and trailing-backslash rules. This is 4D command-line parsing, not a shell.
The executable is a physical POSIX File path as required by SystemWorker.
Native 4D round-trip tests, not shell tests, are necessary on each platform.

Options: `dataType:"text"`, `encoding:"UTF-8"`, `hideWindow:true`,
`timeout` (30 by default), `currentDirectory:file.parent`. `execute` closes input
immediately, then `.wait()` completes. The adapter captures `.response` (stdout),
`.responseError` (stderr), `.exitCode` and `.errors` separately.
Nonempty stderr does not turn a zero exit code into failure. Missing/undefined
exitCode is abnormal termination, not zero.

Creation errors use `_CaptureError` and restore `Method called on error(ek local)`
immediately afterward. Diagnostic `Last errors` are returned, not swallowed.
There is no shared async queue/PID map or global handler: `launch` returns the
worker to its caller, which owns its lifetime. For binary feature
protocols, add a deliberately separate Blob mode rather than corrupting UTF-8 text.
