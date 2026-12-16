// Local text-to-speech with Gradium Phonon. Hosts use cs.Phonon.TTS.
// All inference, audio output and WAV writing happen in the bundled phonon-tts process.
property _cli : cs._CLI
property settings : Object
property configurationError : Object
property _server : 4D.SystemWorker
property _serverKey : Text
property _jobs : Collection

Class constructor($options : Variant)
	var $applied : Object
	This.settings:=New object(\
		"backend"; "server"; \
		"model"; ""; \
		"language"; "en"; \
		"quantization"; "q8"; \
		"voice"; ""; \
		"rate"; 1; \
		"threads"; 0; \
		"device"; "default"; \
		"cacheFolder"; This._defaultCacheFolder(); \
		"stateFolder"; This._defaultStateFolder(); \
		"offline"; False; \
		"timeout"; 300; \
		"target"; "")
	If (Is macOS)
		This.settings.target:="macOS-universal"
	End if
	This.configurationError:=Null
	This._server:=Null
	This._serverKey:=""
	This._jobs:=New collection
	Case of
		: (Value type($options)=Is text)
			This.settings.target:=$options
		: (Value type($options)=Is object)
			$applied:=This.configure($options)
			If (Not($applied.ok))
				This.configurationError:=$applied.error
			End if
	End case
	This._cli:=cs._CLI.new("phonon-tts"; This.settings.target)

	// MARK: - Results

Function _ok($value : Variant)->$result : Object
	$result:=New object("ok"; True; "value"; $value; "error"; Null)

Function _fail($code : Text; $message : Text; $details : Object)->$result : Object
	If ($details=Null)
		$details:=New object
	End if
	$result:=New object("ok"; False; "value"; Null; "error"; New object("code"; $code; "message"; $message; "details"; $details))

Function _invalid($field : Text; $value : Variant; $message : Text)->$result : Object
	$result:=This._fail("invalid_argument"; $message; New object("field"; $field; "value"; $value))

	// MARK: - Defaults and paths

Function _defaultCacheFolder()->$folder : 4D.Folder
	If (Is Windows)
		$folder:=Folder(fk home folder).folder("AppData").folder("Local").folder("Phonon").folder("cache")
	Else
		$folder:=Folder(fk home folder).folder("Library").folder("Caches").folder("Phonon")
	End if

// One state folder per host structure, so a fresh instance finds the worker it must stop.
Function _defaultStateFolder()->$folder : 4D.Folder
	var $key : Text
	$key:=Substring(Generate digest(Structure file(*); SHA1 digest); 1; 16)
	$folder:=Folder(Temporary folder; fk platform path).folder("Phonon").folder($key)

Function _native($item : Object)->$path : Text
	If (Is Windows)
		$path:=$item.platformPath
	Else
		If (OB Instance of($item; 4D.Folder))
			$path:=Folder($item.platformPath; fk platform path).path
		Else
			$path:=File($item.platformPath; fk platform path).path
		End if
	End if

Function _isFolder($value : Variant)->$is : Boolean
	$is:=False
	If (Value type($value)=Is object)
		$is:=OB Instance of($value; 4D.Folder)
	End if

Function _isFile($value : Variant)->$is : Boolean
	$is:=False
	If (Value type($value)=Is object)
		$is:=OB Instance of($value; 4D.File)
	End if

	// MARK: - Configuration

// Apply any subset of the settings; validates every value before changing anything.
Function configure($options : Object)->$result : Object
	var $key : Text
	var $check : Object
	If ($options=Null)
		return This._invalid("options"; Null; "options must be an object")
	End if
	For each ($key; $options)
		$check:=This._validate($key; $options[$key])
		If (Not($check.ok))
			return $check
		End if
	End for each
	For each ($key; $options)
		This.settings[$key]:=$options[$key]
	End for each
	If ($options.target#Null)
		This._cli:=cs._CLI.new("phonon-tts"; This.settings.target)
	End if
	$result:=This._ok(This._settingsSnapshot())

Function _settingsSnapshot()->$snapshot : Object
	$snapshot:=OB Copy(This.settings)
	$snapshot.cacheFolder:=This._native(This.settings.cacheFolder)
	$snapshot.stateFolder:=This._native(This.settings.stateFolder)

Function _validate($key : Text; $value : Variant)->$result : Object
	var $type : Integer
	$type:=Value type($value)
	$result:=This._ok(Null)
	Case of
		: ($key="backend")
			If ($type#Is text)
				return This._invalid($key; $value; "backend must be \"server\" or \"cli\"")
			End if
			If (($value#"server") & ($value#"cli"))
				return This._invalid($key; $value; "backend must be \"server\" or \"cli\"")
			End if
		: (($key="model") | ($key="voice") | ($key="device") | ($key="target"))
			If ($type#Is text)
				return This._invalid($key; $value; $key+" must be text")
			End if
			If (Position(Char(0); $value; *)>0)
				return This._invalid($key; "<contains NUL>"; $key+" must not contain NUL")
			End if
		: ($key="language")
			If ($type#Is text)
				return This._invalid($key; $value; "language must be text")
			End if
			If (New collection("en"; "fr"; "de"; "es"; "pt"; "ar"; "hi"; "ko"; "pl"; "sv"; "fi"; "no"; "it"; "nl"; "ja"; "none").indexOf($value)<0)
				return This._invalid($key; $value; "unsupported language")
			End if
		: ($key="quantization")
			If ($type#Is text)
				return This._invalid($key; $value; "quantization must be \"q8\" or \"f32\"")
			End if
			If (($value#"q8") & ($value#"f32"))
				return This._invalid($key; $value; "quantization must be \"q8\" or \"f32\"")
			End if
		: ($key="rate")
			If (($type#Is real) & ($type#Is longint))
				return This._invalid($key; $value; "rate must be a number between 0.75 and 1.5")
			End if
			If (($value<0.75) | ($value>1.5))
				return This._invalid($key; $value; "rate must be a number between 0.75 and 1.5")
			End if
		: (($key="threads") | ($key="timeout"))
			If (($type#Is real) & ($type#Is longint))
				return This._invalid($key; $value; $key+" must be a non-negative integer")
			End if
			If (($value<0) | ($value#Int($value)))
				return This._invalid($key; $value; $key+" must be a non-negative integer")
			End if
			If (($key="timeout") & ($value=0))
				return This._invalid($key; $value; "timeout must be positive")
			End if
		: ($key="offline")
			If ($type#Is boolean)
				return This._invalid($key; $value; "offline must be a boolean")
			End if
		: (($key="cacheFolder") | ($key="stateFolder"))
			If (Not(This._isFolder($value)))
				return This._invalid($key; String($value); $key+" must be a 4D.Folder")
			End if
		Else
			return This._invalid($key; $value; "unknown setting")
	End case

Function _set($key : Text; $value : Variant)->$result : Object
	var $options : Object
	$options:=New object
	$options[$key]:=$value
	$result:=This.configure($options)

Function setModel($model : Text)->$result : Object
	$result:=This._set("model"; $model)

Function setLanguage($language : Text)->$result : Object
	$result:=This._set("language"; $language)

Function setVoice($voice : Text)->$result : Object
	$result:=This._set("voice"; $voice)

Function setRate($rate : Real)->$result : Object
	$result:=This._set("rate"; $rate)

Function setQuantization($value : Text)->$result : Object
	$result:=This._set("quantization"; $value)

Function setThreads($count : Integer)->$result : Object
	$result:=This._set("threads"; $count)

Function setDevice($deviceID : Text)->$result : Object
	$result:=This._set("device"; $deviceID)

Function setCacheFolder($folder : 4D.Folder)->$result : Object
	$result:=This._set("cacheFolder"; $folder)

Function setOffline($offline : Boolean)->$result : Object
	$result:=This._set("offline"; $offline)

Function setBackend($backend : Text)->$result : Object
	$result:=This._set("backend"; $backend)

	// MARK: - One-shot commands

// Process-wide options, as arguments placed before the command.
Function _globalArguments()->$arguments : Collection
	$arguments:=New collection("--cache-dir"; This.settings.cacheFolder)
	If (This.settings.offline)
		$arguments.push("--offline")
	End if
	If (This.settings.threads>0)
		$arguments.push("--threads"; String(This.settings.threads))
	End if

Function _run($arguments : Collection; $timeout : Integer)->$result : Object
	var $raw : Object
	If (This.configurationError#Null)
		return New object("ok"; False; "value"; Null; "error"; This.configurationError)
	End if
	If (Not(This.settings.cacheFolder.exists))
		This.settings.cacheFolder.create()
	End if
	If ($timeout<=0)
		$timeout:=This.settings.timeout
	End if
	$raw:=This._cli.execute($arguments; New object("timeout"; $timeout))
	$result:=This._parse($raw)

// Decode one single-object CLI response (stdout on success, stderr on failure) into the
// result envelope, keeping the raw streams and exit status for diagnostics.
Function _parse($raw : Object)->$result : Object
	var $payload : Variant
	var $previous; $stream; $key : Text
	var $parseErrors : Collection
	var CLI_LastErrors : Collection
	$result:=New object("ok"; False; "value"; Null; "error"; Null)
	For each ($key; New collection("stdout"; "stderr"; "exitCode"))
		If (Value type($raw[$key])#Is undefined)
			$result[$key]:=$raw[$key]
		End if
	End for each
	If (Not($raw.ok))
		If ($raw.error=Null)
			$result.error:=New object("code"; "internal_error"; "message"; "Process failed without an error")
			return $result
		End if
		If ($raw.error.code#"cli_error")
			$result.error:=$raw.error
			return $result
		End if
		$stream:=String($raw.stderr)
	Else
		$stream:=String($raw.stdout)
	End if
	$previous:=Method called on error(ek local)
	CLI_LastErrors:=Null
	ON ERR CALL("_CaptureError"; ek local)
	$payload:=JSON Parse($stream)
	ON ERR CALL($previous; ek local)
	$parseErrors:=CLI_LastErrors
	CLI_LastErrors:=Null
	If (($parseErrors#Null) | (Value type($payload)#Is object))
		$result.error:=New object("code"; "invalid_protocol"; "message"; "CLI response must be a JSON object")
		return $result
	End if
	If ((Value type($payload.protocol)#Is real) & (Value type($payload.protocol)#Is longint))
		$result.error:=New object("code"; "protocol_mismatch"; "message"; "Unsupported CLI protocol version")
		return $result
	End if
	If ($payload.protocol#1)
		$result.error:=New object("code"; "protocol_mismatch"; "message"; "Unsupported CLI protocol version")
		return $result
	End if
	If ($raw.ok)
		$result.ok:=True
		$result.value:=$payload
		return $result
	End if
	If (Value type($payload.error)=Is object)
		$result.error:=$payload.error
	Else
		$result.error:=$raw.error
	End if

Function version()->$result : Object
	$result:=This._run(New collection("version"); 30)

Function listDevices()->$result : Object
	$result:=This._run(New collection("devices"); 30)

Function listModels()->$result : Object
	$result:=This._run(This._globalArguments().push("models"); 30)

Function doctor()->$result : Object
	var $arguments : Collection
	$arguments:=This._globalArguments().push("doctor")
	If (This.settings.model#"")
		$arguments.push("--model"; This.settings.model)
	End if
	$result:=This._run($arguments; 60)

Function listVoices($options : Object)->$result : Object
	var $arguments : Collection
	var $settings : Object
	$settings:=This._merge($options)
	If (Not($settings.ok))
		return $settings
	End if
	$arguments:=This._globalArguments().push("voices"; "--language"; $settings.value.language; "--quantization"; $settings.value.quantization)
	If ($settings.value.model#"")
		$arguments.push("--model"; $settings.value.model)
	End if
	If ($options#Null)
		If (Bool($options.catalogOnly))
			$arguments.push("--catalog-only")
		End if
	End if
	$result:=This._run($arguments; 0)

Function downloadModel($model : Text; $options : Object)->$result : Object
	var $arguments : Collection
	var $settings : Object
	$settings:=This._merge($options)
	If (Not($settings.ok))
		return $settings
	End if
	$arguments:=This._globalArguments().push("download-model"; "--quantization"; $settings.value.quantization)
	If (Count parameters>=1)
		If ($model#"")
			$arguments.push("--model"; $model)
		End if
	End if
	$result:=This._run($arguments; 0)

// True when the model's files are in the cache folder (no network access).
Function isModelCached($model : Text)->$result : Object
	var $listed; $entry : Object
	var $repo; $revision : Text
	$listed:=This.listModels()
	If (Not($listed.ok))
		return $listed
	End if
	$repo:=$model
	If ($repo="")
		$repo:=This.settings.model
	End if
	If ($repo="")
		$repo:="hf://gradium/phonon-31m-en@92741c5b07d085ff840e26fea8ce43110b87852f"
	End if
	$revision:=""
	If (Position("@"; $repo)>0)
		$revision:=Substring($repo; Position("@"; $repo)+1)
		$repo:=Substring($repo; 1; Position("@"; $repo)-1)
	End if
	For each ($entry; $listed.value.models)
		If ($entry.model=$repo)
			If (($revision="") | ($entry.revisions.indexOf($revision)>=0))
				return This._ok(True)
			End if
		End if
	End for each
	$result:=This._ok(False)

// Explicitly destructive: removes one model, or every model, from the cache folder.
Function clearModelCache($model : Text)->$result : Object
	var $hub; $target : 4D.Folder
	var $repo : Text
	var $parts : Collection
	This.terminate()
	$hub:=This.settings.cacheFolder.folder("hub")
	If (Count parameters=0)
		If ($hub.exists)
			$hub.delete(Delete with contents)
		End if
		return This._ok(New object("cleared"; "all"))
	End if
	$repo:=$model
	If (Position("@"; $repo)>0)
		$repo:=Substring($repo; 1; Position("@"; $repo)-1)
	End if
	If (Not(Match regex("^hf://[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"; $repo)))
		return This._invalid("model"; $model; "model must be hf://owner/name")
	End if
	$parts:=Split string(Substring($repo; 6); "/")
	$target:=$hub.folder("models--"+$parts[0]+"--"+$parts[1])
	If ($target.exists)
		$target.delete(Delete with contents)
	End if
	$result:=This._ok(New object("cleared"; $repo))

	// MARK: - Jobs

// Settings for one call: instance settings overridden by $options.
Function _merge($options : Object)->$result : Object
	var $merged : Object
	var $key : Text
	var $check : Object
	$merged:=OB Copy(This.settings)
	$merged.cacheFolder:=This.settings.cacheFolder
	$merged.stateFolder:=This.settings.stateFolder
	If ($options#Null)
		For each ($key; New collection("model"; "language"; "quantization"; "voice"; "rate"; "device"))
			If ($options[$key]#Null)
				$check:=This._validate($key; $options[$key])
				If (Not($check.ok))
					return $check
				End if
				$merged[$key]:=$options[$key]
			End if
		End for each
	End if
	$result:=This._ok($merged)

Function _failedJob($result : Object)->$job : cs._Job
	$job:=cs._Job.new(""; ""; Null; Null; Null; 0)
	$job.ok:=False
	$job.value:=Null
	$job.error:=$result.error
	$job._final:=New object("protocol"; 1; "job_id"; ""; "state"; "failed"; "stage"; "failed"; "finished"; True; "error"; $result.error)

Function _request($id : Text; $mode : Text; $text : Text; $file : 4D.File; $settings : Object; $options : Object)->$request : Object
	var $output : Object
	$output:=New object("mode"; $mode)
	If ($mode#"file")
		$output.device:=$settings.device
	End if
	If ($file#Null)
		$output.file:=This._native($file)
		$output.overwrite:=False
		$output.createFolders:=False
		$output.partialFilePolicy:="delete"
		If ($options#Null)
			If (Value type($options.overwrite)=Is boolean)
				$output.overwrite:=$options.overwrite
			End if
			If (Value type($options.createFolders)=Is boolean)
				$output.createFolders:=$options.createFolders
			End if
			If (Value type($options.partialFilePolicy)=Is text)
				$output.partialFilePolicy:=$options.partialFilePolicy
			End if
		End if
	End if
	$request:=New object("protocol"; 1; "operation"; "synthesize"; "job_id"; $id; "text"; $text; \
		"language"; $settings.language; "quantization"; $settings.quantization; "rate"; $settings.rate; "output"; $output)
	If ($settings.model#"")
		$request.model:=$settings.model
	End if
	If ($settings.voice#"")
		$request.voice:=$settings.voice
	End if
	If ($options#Null)
		If ((Value type($options.seed)=Is real) | (Value type($options.seed)=Is longint))
			$request.seed:=$options.seed
		End if
	End if

Function _check($text : Text; $mode : Text; $file : 4D.File)->$result : Object
	If (This.configurationError#Null)
		return New object("ok"; False; "value"; Null; "error"; This.configurationError)
	End if
	If (Position(Char(0); $text; *)>0)
		return This._invalid("text"; "<contains NUL>"; "text must not contain NUL")
	End if
	If (Length(Replace string(Replace string(Replace string(Replace string($text; " "; ""; *); Char(Tab); ""; *); Char(Carriage return); ""; *); Char(Line feed); ""; *))=0)
		return This._fail("empty_text"; "text is empty or whitespace only"; New object("field"; "text"))
	End if
	If ($mode#"device")
		If ($file=Null)
			return This._invalid("file"; Null; "a 4D.File is required in "+$mode+" mode")
		End if
	End if
	$result:=This._ok(Null)

// Start a job; returns a cs._Job (with ok/value/error) immediately.
Function _start($text : Text; $mode : Text; $file : 4D.File; $options : Object)->$job : cs._Job
	var $checked; $settings; $request; $launched; $server : Object
	var $id : Text
	var $jobs; $control; $requests : 4D.Folder
	var $statusFile; $cancelFile; $requestFile : 4D.File
	var $arguments : Collection
	$checked:=This._check($text; $mode; $file)
	If (Not($checked.ok))
		return This._failedJob($checked)
	End if
	$settings:=This._merge($options)
	If (Not($settings.ok))
		return This._failedJob($settings)
	End if
	$id:=Generate UUID
	$request:=This._request($id; $mode; $text; $file; $settings.value; $options)
	If (Not(This.settings.cacheFolder.exists))
		This.settings.cacheFolder.create()
	End if
	If (This.settings.backend="server")
		$server:=This._ensureServer()
		If (Not($server.ok))
			return This._failedJob($server)
		End if
		$jobs:=This.settings.stateFolder.folder("server").folder("jobs")
		$control:=This.settings.stateFolder.folder("server").folder("control")
		$statusFile:=$jobs.file($id+".json")
		$cancelFile:=$control.file("cancel-"+$id)
		This._server.postMessage(JSON Stringify($request)+"\n")
		$job:=cs._Job.new($id; $mode; $statusFile; $cancelFile; This._server; This.settings.timeout)
	Else
		$jobs:=This.settings.stateFolder.folder("oneshot").folder("jobs")
		$control:=This.settings.stateFolder.folder("oneshot").folder("control")
		$requests:=This.settings.stateFolder.folder("oneshot").folder("requests")
		$jobs.create()
		$control.create()
		$requests.create()
		$statusFile:=$jobs.file($id+".json")
		$cancelFile:=$control.file("cancel-"+$id)
		$requestFile:=$requests.file($id+".json")
		$requestFile.setText(JSON Stringify($request); "UTF-8-no-bom")
		$arguments:=This._globalArguments().push("synthesize"; "--request"; $requestFile; "--status-file"; $statusFile; "--cancel-file"; $cancelFile)
		$launched:=This._cli.launch($arguments; New object("timeout"; This.settings.timeout; "closeInput"; True))
		If (Not($launched.ok))
			return This._failedJob($launched)
		End if
		$job:=cs._Job.new($id; $mode; $statusFile; $cancelFile; $launched.worker; This.settings.timeout)
	End if
	This._jobs.push($job)

Function speak($text : Text; $options : Object)->$job : Object
	$job:=This._start($text; "device"; Null; $options)
	If ($options#Null)
		If (Bool($options.wait))
			$job:=$job.wait()
		End if
	End if

Function speakToFile($text : Text; $file : 4D.File; $options : Object)->$job : cs._Job
	$job:=This._start($text; "file"; $file; $options)

Function speakAndRecord($text : Text; $file : 4D.File; $options : Object)->$job : cs._Job
	$job:=This._start($text; "both"; $file; $options)

// Synchronous WAV synthesis: returns the result envelope.
Function synthesize($text : Text; $file : 4D.File; $options : Object)->$result : Object
	var $job : cs._Job
	var $timeout : Real
	$job:=This._start($text; "file"; $file; $options)
	$timeout:=This.settings.timeout
	If ($options#Null)
		If ((Value type($options.timeout)=Is real) | (Value type($options.timeout)=Is longint))
			$timeout:=$options.timeout
		End if
	End if
	$result:=$job.wait($timeout)

// Validate a request without synthesizing; returns the job the runtime would run.
Function validate($text : Text; $options : Object)->$result : Object
	var $checked; $settings; $request : Object
	var $requestFile : 4D.File
	var $mode : Text
	var $file : 4D.File
	$mode:="device"
	$file:=Null
	If ($options#Null)
		If (Value type($options.output)=Is text)
			$mode:=$options.output
		End if
		If (This._isFile($options.file))
			$file:=$options.file
		End if
	End if
	$checked:=This._check($text; $mode; $file)
	If (Not($checked.ok))
		return $checked
	End if
	$settings:=This._merge($options)
	If (Not($settings.ok))
		return $settings
	End if
	$request:=This._request("validate"; $mode; $text; $file; $settings.value; $options)
	$requestFile:=Folder(Temporary folder; fk platform path).file("phonon-validate-"+Generate UUID+".json")
	$requestFile.setText(JSON Stringify($request); "UTF-8-no-bom")
	$result:=This._run(New collection("synthesize"; "--request"; $requestFile; "--dry-run"); 30)
	$requestFile.delete()

Function getStatus($jobID : Text)->$result : Object
	var $job : cs._Job
	For each ($job; This._jobs)
		If ($job.id=$jobID)
			return This._ok($job.status())
		End if
	End for each
	$result:=This._invalid("jobID"; $jobID; "no job with this id was started by this instance")

Function stop($jobID : Text)->$result : Object
	var $job : cs._Job
	For each ($job; This._jobs)
		If ($job.id=$jobID)
			return $job.cancel()
		End if
	End for each
	$result:=This._invalid("jobID"; $jobID; "no job with this id was started by this instance")

Function stopAll()->$result : Object
	var $job : cs._Job
	var $stopped : Collection
	$stopped:=New collection
	For each ($job; This._jobs)
		If (Not($job.isFinished()))
			$job.cancel()
			$stopped.push($job.id)
		End if
	End for each
	$result:=This._ok(New object("cancelled"; $stopped))

	// MARK: - Persistent worker

Function _serverFolder()->$folder : 4D.Folder
	$folder:=This.settings.stateFolder.folder("server")

// Process-level settings: changing one restarts the worker.
Function _key()->$key : Text
	$key:=This._native(This.settings.cacheFolder)+"|"+String(This.settings.offline)+"|"+String(This.settings.threads)

Function _ensureServer()->$result : Object
	var $launched : Object
	var $arguments : Collection
	If (This._server#Null)
		If ((Not(This._server.terminated)) & (This._serverKey=This._key()))
			return This._ok(Null)
		End if
		This.terminate()
	End if
	This._serverFolder().create()
	$arguments:=This._globalArguments().push("serve"; "--state-dir"; This._serverFolder(); "--events"; "none")
	$launched:=This._cli.launch($arguments; New object("timeout"; 0))
	If (Not($launched.ok))
		return $launched
	End if
	This._server:=$launched.worker
	This._serverKey:=This._key()
	$result:=This._ok(Null)

// Stop jobs and the persistent worker. Safe to call repeatedly and from a fresh instance:
// without a handle it asks the worker of this state folder to stop through a control file.
Function terminate()->$result : Object
	var $control; $server : 4D.File
	var $start : Integer
	var $stopped : Boolean
	This.stopAll()
	$server:=This._serverFolder().file("server.json")
	$stopped:=True
	If (This._server#Null)
		If (Not(This._server.terminated))
			This._server.postMessage("{\"protocol\":1,\"operation\":\"shutdown\"}\n")
			This._server.closeInput()
			This._server.wait(10)
			If (Not(This._server.terminated))
				This._server.terminate()
				This._server.wait(5)
			End if
		End if
		$stopped:=This._server.terminated
		This._server:=Null
		This._serverKey:=""
	Else
		If ($server.exists)
			$control:=This._serverFolder().folder("control").file("shutdown")
			This._serverFolder().folder("control").create()
			$control.setText(""; "UTF-8-no-bom")
			$start:=Milliseconds
			While (($server.exists) & ((Milliseconds-$start)<10000))
				DELAY PROCESS(Current process; 6)
			End while
			$stopped:=Not($server.exists)
		End if
	End if
	If ($stopped)
		$result:=This._ok(New object("terminated"; True))
	Else
		$result:=This._fail("timeout"; "The worker did not stop in time"; New object("stateFolder"; This._native(This._serverFolder())))
	End if
