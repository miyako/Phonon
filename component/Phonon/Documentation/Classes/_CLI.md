# _CLI (internal convention)

`cs._CLI.new(executableName : Text; target : Text)` is the reusable bundled
executable resolver. The host can technically access `cs.Phonon._CLI`;
underscore naming is not true private access in 4D.

This resolves a standalone CLI for separate-process execution, not a native
4D plug-in. A plug-in must be installed in the host; this resolver and component
packaging cannot privately load/deploy it or satisfy that installation requirement.

`resolve() : Object` selects `/RESOURCES/bin/macOS/<name>` or
`/RESOURCES/bin/Windows/<name>.exe`, checks existence and expands the virtual
File to a physical path using `File(file.platformPath; fk platform path)`.
`execute(arguments : Collection; options : Object) : Object` and
`launch(arguments : Collection; options : Object) : Object` resolve it, then
delegate to `_Process` (`options.timeout` in seconds). There is deliberately no
PATH search, permission repair, shell or download.

macOS default/`macOS-universal` uses the two-slice executable. Windows requires
explicit `Windows-x64`. Unknown selection or OS returns an explicit error;
Windows ARM64 native execution is not implemented. See [TTS](TTS.md)
for the common result/error shape.

The read-only `compiled` Boolean evaluates `Is compiled mode` inside the
component. The release host fixture uses it to reject an interpreted fallback.
