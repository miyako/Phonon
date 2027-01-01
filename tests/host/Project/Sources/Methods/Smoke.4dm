//%attributes = {"invisible":true}
var $ignored : Integer
var $parameter; $name; $target; $folderPath; $reported : Text
var $request; $result; $report; $case : Object
var $tool; $fresh : cs.Phonon.TTS
var $job : Object
var $requestFile; $statusFile; $dryRunFile; $wav : 4D.File
var $renamedExecutable : 4D.File
var $cache; $state : 4D.Folder
var $cases : Collection
var $invalid : Variant
var HOST_StatusFile : 4D.File
var HOST_Phase : Text
var HOST_PreviousHandler : Text
$ignored:=Get database parameter(User param value; $parameter)
If (Is Windows)
	$requestFile:=File($parameter; fk platform path)
Else
	$requestFile:=File($parameter; fk posix path)
End if
$request:=JSON Parse($requestFile.getText())
If (Is Windows)
	$statusFile:=File($request.status; fk platform path)
Else
	$statusFile:=File($request.status; fk posix path)
End if
$statusFile.setText("{\"success\":false,\"phase\":\"starting\"}")
HOST_StatusFile:=$statusFile
HOST_Phase:="constructor"
HOST_PreviousHandler:=Method called on error(ek local)
ON ERR CALL("Host_error"; ek local)
$target:="macOS-universal"
If (Is Windows)
	$target:="Windows-x64"
End if
// Empty, isolated cache and state folders whose paths carry the fixture's Unicode and quotes.
$cache:=$requestFile.parent.folder("cache "+$requestFile.name)
$state:=$requestFile.parent.folder("state "+$requestFile.name)
$cache.create()
$state.create()
$tool:=cs.Phonon.TTS.new(New object("target"; $target; "cacheFolder"; $cache; "stateFolder"; $state; "offline"; True; "timeout"; 60))
$report:=New object("success"; True; "finished"; False; "cases"; New collection)
$report.compiled:=$tool._cli.compiled
$report.configurationError:=$tool.configurationError
If ($tool.configurationError#Null)
	$report.success:=False
End if
HOST_Phase:="renamed executable"
If (Is Windows)
	$renamedExecutable:=File($request.executable; fk platform path)
Else
	$renamedExecutable:=File($request.executable; fk posix path)
End if
$report.renamedExecutable:=cs.Phonon._Process.new().execute($renamedExecutable; New collection("--version"))
If (Not($report.renamedExecutable.ok))
	$report.success:=False
End if
HOST_Phase:="feature cases"
If ($request.expectCompiled#$report.compiled)
	$report.success:=False
End if
$cases:=New collection("world"; "path with spaces"; "quote \" and \\ slash"; "line\nbreak"; "日本語"; "$() ; & % !")
For each ($name; $cases)
	$result:=$tool.validate($name)
	$case:=New object("ok"; $result.ok; "stdout"; $result.stdout; "stderr"; $result.stderr; "exitCode"; $result.exitCode; "value"; $result.value)
	$report.cases.push($case)
	If (Not($result.ok))
		$report.success:=False
	Else
		If ($result.value.job.text#$name)
			$report.success:=False
		End if
	End if
End for each
HOST_Phase:="version"
$result:=$tool._cli.execute(New collection("--version"))
If ($result.ok)
	$result.value:=JSON Parse($result.stdout)
End if
$report.version:=$result
If (Not($result.ok))
	$report.success:=False
Else
	If ($result.value.version#"21.0.1")
		$report.success:=False
	End if
End if
$result:=$tool.version()
$report.describe:=$result
If (Not($result.ok))
	$report.success:=False
End if
HOST_Phase:="invalid arguments"
$result:=$tool._parse($tool._cli.execute(New collection("unknown")))
$report.invalid:=$result
If ($result.ok | ($result.exitCode#2))
	$report.success:=False
End if
$report.emptyText:=$tool.validate("  "+Char(Line feed)+Char(Tab))
$report.badRate:=$tool.validate("Hello"; New object("rate"; 3))
$report.badFormat:=$tool.validate("Hello"; New object("output"; "file"; "file"; $requestFile.parent.file("speech.mp3")))
$report.badSetting:=$tool.setBackend("shell")
If ($report.emptyText.ok | $report.badRate.ok | $report.badFormat.ok | $report.badSetting.ok)
	$report.success:=False
End if
HOST_Phase:="model cache"
$report.models:=$tool.listModels()
$report.cached:=$tool.isModelCached("")
If ((Not($report.models.ok)) | (Not($report.cached.ok)))
	$report.success:=False
End if
HOST_Phase:="offline one-shot job"
$wav:=$requestFile.parent.file("speech "+$requestFile.name+".wav")
$report.setCli:=$tool.setBackend("cli")
$report.offlineCli:=$tool.synthesize("Hello from 4D."; $wav)
If ($report.offlineCli.ok | $wav.exists)
	$report.success:=False
End if
HOST_Phase:="offline server job"
$report.setServer:=$tool.setBackend("server")
$job:=$tool.speakToFile("Hello again."; $wav)
$report.serverJobStarted:=New object("ok"; $job.ok; "idLength"; Length($job.id); "mode"; $job.mode)
$report.offlineServer:=$job.wait(60)
$report.serverStatus:=$job.status()
If ($report.offlineServer.ok | $wav.exists)
	$report.success:=False
End if
$report.serverRunning:=$state.folder("server").file("server.json").exists
$report.failedStart:=$tool.speak(" ").wait()
HOST_Phase:="terminate"
$report.terminate:=$tool.terminate()
$report.terminateAgain:=$tool.terminate()
$report.serverStopped:=Not($state.folder("server").file("server.json").exists)
$fresh:=cs.Phonon.TTS.new(New object("target"; $target; "cacheFolder"; $cache; "stateFolder"; $state))
$report.terminateFresh:=$fresh.terminate()
HOST_Phase:="missing executable"
$result:=cs.Phonon._CLI.new("missing-cli"; $target).execute(New collection("--version"))
$report.missing:=$result
If ($result.error.code#"missing_executable")
	$report.success:=False
End if
$result:=cs.Phonon.TTS.new("unsupported-arm-target").version()
$report.unsupported:=$result
If ($result.error.code#"unsupported_architecture")
	$report.success:=False
End if
HOST_Phase:="launch failure"
$result:=cs.Phonon._Process.new().execute($requestFile; New collection)
$report.launch:=$result
If ($result.error.code#"launch_failed")
	$report.success:=False
End if
HOST_Phase:="malformed protocol"
$result:=$tool._parse(New object("ok"; True; "stdout"; "not json"; "stderr"; ""; "exitCode"; 0))
$report.protocol:=$result
If ($result.error.code#"invalid_protocol")
	$report.success:=False
End if
$report.protocolTypes:=New collection
For each ($name; New collection("{\"protocol\":true,\"message\":\"invalid\"}"; "{\"protocol\":false,\"message\":\"invalid\"}"; "{\"protocol\":2,\"message\":\"invalid\"}"))
	$result:=$tool._parse(New object("ok"; True; "stdout"; $name; "stderr"; ""; "exitCode"; 0))
	$report.protocolTypes.push($result)
	If ($result.ok | ($result.error.code#"protocol_mismatch"))
		$report.success:=False
	End if
End for each
$result:=$tool._parse(New object("ok"; True; "stdout"; "{\"protocol\":null,\"message\":\"invalid\"}"; "stderr"; ""; "exitCode"; 0))
$report.protocolNull:=$result
If ($result.ok | ($result.error.code#"protocol_mismatch"))
	$report.success:=False
End if
$report.protocolScalars:=New collection
For each ($name; New collection("true"; "false"; "null"; "1"; "[]"))
	$result:=$tool._parse(New object("ok"; True; "stdout"; $name; "stderr"; ""; "exitCode"; 0))
	$report.protocolScalars.push($result)
	If ($result.ok | ($result.error.code#"invalid_protocol"))
		$report.success:=False
	End if
End for each
HOST_Phase:="File argument"
$dryRunFile:=$requestFile.parent.file("dry run "+$requestFile.name)
$dryRunFile.setText(JSON Stringify(New object("protocol"; 1; "job_id"; "file-argument"; "text"; $parameter; "output"; New object("mode"; "device"))); "UTF-8-no-bom")
$result:=cs.Phonon._CLI.new("phonon-tts"; $target).execute(New collection("synthesize"; "--request"; $dryRunFile; "--dry-run"))
$report.fileArgument:=$result
If (Not($result.ok))
	$report.success:=False
Else
	If (JSON Parse($result.stdout).job.text#$parameter)
		$report.success:=False
	End if
End if
$report.rejectedArguments:=New collection
HOST_Phase:="scalar arguments"
For each ($invalid; New collection(123; 1.25; True; False; Null; Current date; Current time; New collection; New object))
	$result:=cs.Phonon._Process.new().execute($requestFile; New collection($invalid))
	$report.rejectedArguments.push(New object("type"; Value type($invalid); "result"; $result))
	If ($result.ok | ($result.error.code#"invalid_argument"))
		$report.success:=False
	End if
End for each
$report.rejectedNul:=New collection
HOST_Phase:="NUL arguments"
For each ($name; New collection(Char(0)+"prefix"; "middle"+Char(0)+"suffix"; "trailing"+Char(0)))
	$result:=cs.Phonon._Process.new().execute($requestFile; New collection($name))
	$report.rejectedNul.push($result)
	If ($result.ok | ($result.error.code#"invalid_argument"))
		$report.success:=False
	End if
End for each
$report.missingFile:=cs.Phonon._Process.new().execute(Null; New collection)
$report.missingArguments:=cs.Phonon._Process.new().execute($requestFile; Null)
If ($report.missingFile.ok | ($report.missingFile.error.code#"invalid_argument"))
	$report.success:=False
End if
If ($report.missingArguments.ok | ($report.missingArguments.error.code#"invalid_argument"))
	$report.success:=False
End if
HOST_Phase:="Folder argument"
$result:=cs.Phonon._CLI.new("phonon-tts"; $target).execute(New collection("--cache-dir"; $cache; "models"))
$report.folderArgument:=$result
$folderPath:=$cache.path
If (Is Windows)
	$folderPath:=$cache.platformPath
End if
If (Not($result.ok))
	$report.success:=False
Else
	// The CLI reports the folder without its trailing separator.
	$reported:=JSON Parse($result.stdout).cache_dir
	If (($reported+Substring($folderPath; Length($folderPath)))#$folderPath)
		$report.success:=False
	End if
End if
$report.finished:=True
ON ERR CALL(HOST_PreviousHandler; ek local)
$statusFile.setText(JSON Stringify($report))
HOST_StatusFile:=Null
HOST_Phase:=""
HOST_PreviousHandler:=""
QUIT 4D
