# Integration with PSReadLine: keys, the function that reads a line, and text for
# the next prompt line

$script:ReadLine = [Microsoft.PowerShell.PSConsoleReadLine]
# Private fields of PSReadLine. When an update renames them, a script block that
# the user bound to Enter or Tab keeps the key.
$script:ReadLineObject = $null
$script:QueuedKeys = $ReadLine.GetField('_queuedKeys', 'NonPublic,Instance')
if ($field = $ReadLine.GetField('_singleton', 'NonPublic,Static')) {
    $script:ReadLineObject = $field.GetValue($null)
}

# Functions that end the editing of a line
$script:AcceptFunctions = 'AcceptLine', 'ViAcceptLine', 'ViAcceptLineOrExit', 'ValidateAndAcceptLine', 'AcceptAndGetNext'
# What the keys of the plugin did before: the name of a function or a script
# block. A key handler knows its position in the list.
$script:Bindings = @()

# Returns the script block that the user bound to a key
function _wissetty_bound_block([string]$Key, [bool]$ViCommand) {
    $names = '_dispatchTable', '_viInsKeyMap'
    if ($ViCommand) { $names = , '_viCmdKeyMap' }
    foreach ($name in $names) {
        $field = $ReadLine.GetField($name, 'NonPublic,Instance,Static')
        if (-not $field -or -not $ReadLineObject) { continue }
        $table = $field.GetValue($ReadLineObject)
        if (-not $table) { continue }
        foreach ($entry in $table.GetEnumerator()) {
            if ("$($entry.Key)" -eq $Key -and $entry.Value.ScriptBlock) { return $entry.Value.ScriptBlock }
        }
    }
}

# Puts the handlers of the plugin on Enter, on the other keys that accept the
# line and on Tab
function _wissetty_bind_keys([Management.Automation.PSModuleInfo]$Previous) {
    foreach ($handler in Get-PSReadLineKeyHandler -Bound) {
        # Keys of the Vi command mode are listed as <Enter>
        $viCommand = $handler.Key -match '^<(.+)>$'
        $key = if ($viCommand) { $Matches[1] } else { $handler.Key }
        $before = $handler.Function
        if ($before -match '^Wissetty(\d+)$') {
            # The plugin is loaded again
            $before = & $Previous { param($index) $script:Bindings[$index] } ([int]$Matches[1])
        } elseif (-not $ReadLine.GetMethod($before)) {
            $before = _wissetty_bound_block $key $viCommand
        }
        $function = if ($key -eq 'Tab') { '_wissetty_on_tab' } else { '_wissetty_on_accept' }
        if (-not $before -or ($key -notin 'Enter', 'Tab' -and $handler.Function -notlike 'Wissetty*' -and $before -notin $AcceptFunctions)) {
            continue
        }

        $index = $Bindings.Count
        $script:Bindings += , $before
        $options = @{
            Chord            = $key
            BriefDescription = "Wissetty$index"
            Description      = 'Wissetty, or what the key did before'
            ScriptBlock      = $ExecutionContext.SessionState.Module.NewBoundScriptBlock(
                [scriptblock]::Create("param(`$key, `$argument) $function $index `$key `$argument"))
        }
        if ($viCommand) { $options.ViMode = 'Command' }
        Set-PSReadLineKeyHandler @options
    }

    # An experiment does not take the key from the user. Alt+V in another case is
    # the key with Shift.
    $image = Get-PSReadLineKeyHandler -Bound | Where-Object Key -CEQ 'Alt+v'
    if (-not $image -or $image.Function -eq 'ImageForWissetty') {
        $options = @{
            Chord            = 'Alt+v'
            BriefDescription = 'ImageForWissetty'
            Description      = 'Attach the image of the clipboard'
            ScriptBlock      = $ExecutionContext.SessionState.Module.NewBoundScriptBlock({ _wissetty_on_paste_image })
        }
        Set-PSReadLineKeyHandler @options
    }
}

# Attaches the image of the clipboard at the cursor. The output is its @[path], or
# a message, or nothing while the experiment is off.
function _wissetty_on_paste_image {
    $text = "$(_wissetty_start $Executable powershell, paste-image -Quiet)"
    if ($text.StartsWith('@[')) {
        $ReadLine::Insert($text)
    } elseif ($text) {
        [Console]::WriteLine()
        _wissetty_log error $text
        $ReadLine::InvokePrompt()
    }
}

# Does what a key did before
function _wissetty_run_binding([int]$Index, $Key, $Argument) {
    $before = $Bindings[$Index]
    if ($before -is [scriptblock]) { & $before $Key $Argument } else { $ReadLine::$before($Key, $Argument) }
}

# Returns whether more input is waiting, or arrives at once. Then Enter is a
# line break inside pasted text.
function _wissetty_more_keys {
    for ($i = 0; $i -lt 6; $i++) {
        if ([Console]::KeyAvailable) { return $true }
        if ($QueuedKeys -and $ReadLineObject -and $QueuedKeys.GetValue($ReadLineObject).Count) { return $true }
        if ($i -lt 5) { Start-Sleep -Milliseconds 10 }
    }
    $false
}

# Handles the keys that accept the line. PowerShell never sees a line that
# belongs to wissetty: the line stays on the screen and in the history, and an
# empty line is accepted, which _wissetty_read_line replaces.
function _wissetty_on_accept([int]$Index, $Key, $Argument) {
    $line = ''
    $cursor = 0
    $ReadLine::GetBufferState([ref]$line, [ref]$cursor)
    if ($line -cnotmatch $LinePattern) {
        _wissetty_run_binding $Index $Key $Argument
        return
    }
    if (_wissetty_more_keys) {
        $ReadLine::Insert("`n")
        return
    }
    $script:PendingLine = $line
    $ReadLine::AddToHistory($line)
    $ReadLine::RevertLine()
    [Console]::Write($line.Replace($Escape, '^['))
    if ("$($Bindings[$Index])" -like 'Vi*') { $ReadLine::ViAcceptLine() } else { $ReadLine::AcceptLine() }
}

# Takes the place of PSConsoleHostReadLine and calls it
function _wissetty_read_line {
    $succeeded = $?
    $exitCode = $global:LASTEXITCODE
    _wissetty_context_record $succeeded $exitCode
    $script:PendingLine = $null

    $global:LASTEXITCODE = $exitCode
    # Sets $? for the function that is called next
    if (-not $succeeded) { Write-Error 'failed' -ErrorAction Ignore }
    $line = & $script:PreviousReadLine
    if ($null -ne $PendingLine) { return 'Invoke-WissettyLine' }
    $script:TypedLine = $line
    $line
}

# Places a text in the next prompt line. PSReadLine cannot be called before it
# reads the line, so the text waits for its idle event.
function _wissetty_insert_prefill {
    if (-not $Prefill) { return }
    $line = ''
    $cursor = 0
    $ReadLine::GetBufferState([ref]$line, [ref]$cursor)
    if ($line) { return }
    $text = $Prefill
    $script:Prefill = ''
    $ReadLine::Insert($text)
}

# Returns the function that a function of the plugin replaces. When the plugin is
# loaded again, that is not the function of the old plugin.
function _wissetty_original([string]$Name, [string]$Variable, [Management.Automation.PSModuleInfo]$Previous) {
    $current = Get-Content -LiteralPath "function:global:$Name"
    if ($Previous -and $current.Module -eq $Previous) {
        return & $Previous { param($variable) Get-Variable -Scope Script -Name $variable -ValueOnly } $Variable
    }
    $current
}

function _wissetty_install {
    $previous = Get-Module Wissetty
    _wissetty_bind_keys $previous
    $script:PreviousReadLine = _wissetty_original PSConsoleHostReadLine PreviousReadLine $previous
    $script:PreviousPrompt = _wissetty_original prompt PreviousPrompt $previous
    Set-Item function:global:PSConsoleHostReadLine ${function:_wissetty_read_line}
    if ($previous) {
        Remove-Module $previous
    } else {
        $null = Register-EngineEvent -SourceIdentifier PowerShell.OnIdle -Action {
            & (Get-Module Wissetty) { _wissetty_insert_prefill }
        }
    }
}
