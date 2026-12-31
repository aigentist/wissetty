# Conversations

# Makes a conversation the active one and remembers the previous one
function _wissetty_switch_conversation([string]$Id) {
    if ($ConversationId -and $ConversationId -cne $Id) { $script:PreviousConversationId = $ConversationId }
    $script:ConversationId = $Id
}

function _wissetty_clear_conversation {
    if ($ConversationId) { $script:PreviousConversationId = $ConversationId }
    $script:ConversationId = ''
}

# Switches to a conversation and shows its content and details
function _wissetty_open_conversation([string]$Id) {
    _wissetty_switch_conversation $Id
    Write-Host
    _wissetty_exec conversation, show, $Id
    _wissetty_exec conversation, info, $Id
    _wissetty_log success "Switched to conversation $Bold$Id$Reset"
}

function _wissetty_action_conversation([string]$Text) {
    $id = $Text
    # Like cd -
    if ($id -eq '-') { $id = $PreviousConversationId }
    if (-not $id) { $id = _wissetty_select conversation }
    if ($id) { _wissetty_open_conversation $id }
}

function _wissetty_action_conversation_tree {
    if (-not $ConversationId) {
        _wissetty_log error 'No active conversation. Start a conversation first or use :conversation to see existing ones'
        return
    }
    $id = _wissetty_select conversation, --parent, $ConversationId
    if ($id) { _wissetty_open_conversation $id }
}

function _wissetty_action_clone([string]$Text) {
    $id = $Text
    if (-not $id) { $id = _wissetty_select conversation }
    if (-not $id) { return }

    $original = $ConversationId
    _wissetty_log info "Cloning conversation $Bold$id$Reset"
    $output = _wissetty_start $Executable conversation, clone, $id -Capture
    if ($ExitCode -ne 0) {
        _wissetty_log error "Failed to clone conversation: $output"
        return
    }
    $new = [regex]::Matches($output, '[a-f0-9-]{36}') | Select-Object -Last 1
    if (-not $new) {
        _wissetty_log error 'Failed to extract new conversation ID from clone output'
        return
    }
    _wissetty_switch_conversation $new.Value
    _wissetty_log success "Switched to conversation $Bold$($new.Value)$Reset"
    if ($id -cne $original) {
        Write-Host
        _wissetty_exec conversation, show, $new.Value
        Write-Host
        _wissetty_exec conversation, info, $new.Value
    }
}

# Copies a text to the clipboard of this machine and returns whether it worked.
# On Linux and macOS Set-Clipboard hides a failure of its program and does not
# call it again after one.
function _wissetty_copy_native([string]$Text) {
    try {
        if ($IsWindows) {
            Set-Clipboard -Value $Text -ErrorAction Stop
            return $true
        }
        $start = [Diagnostics.ProcessStartInfo]::new($(if ($IsMacOS) { 'pbcopy' } else { 'xclip' }))
        if (-not $IsMacOS) {
            foreach ($argument in '-selection', 'clipboard', '-in') { $start.ArgumentList.Add($argument) }
        }
        $start.UseShellExecute = $false
        $start.RedirectStandardInput = $true
        $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
        # Nobody reads the output: xclip stays in the background and keeps it open
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        $process = [Diagnostics.Process]::Start($start)
        $process.StandardInput.Write($Text)
        $process.StandardInput.Close()
        $process.WaitForExit()
        return $process.ExitCode -eq 0
    } catch {
        return $false
    }
}

# Sends a text to the clipboard of the terminal with OSC 52 and returns whether
# there is a terminal
function _wissetty_copy_to_terminal([string]$Text) {
    if ([Console]::IsOutputRedirected) { return $false }
    $encoded = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Text))
    [Console]::Write("$Escape]52;c;$encoded$([char]7)")
    $true
}

function _wissetty_action_copy {
    if (-not $ConversationId) {
        _wissetty_log error 'No active conversation. Start a conversation first or use :conversation to see existing ones'
        return
    }
    $content = _wissetty_query conversation, show, --md, $ConversationId
    if (-not $content) {
        _wissetty_log error 'No assistant message found in the current conversation'
        return
    }
    $message = 'Copied to clipboard'
    $copied = _wissetty_copy_native $content
    # Over SSH the native clipboard may be the one of the remote machine
    if ((-not $copied -or $env:SSH_CONNECTION -or $env:SSH_TTY) -and (_wissetty_copy_to_terminal $content)) {
        $copied = $true
        $message = 'Sent to the terminal with OSC 52'
    }
    if (-not $copied) {
        _wissetty_log error 'Failed to copy: no clipboard on this machine and no terminal for OSC 52'
        return
    }
    $lines = ($content -split '\n').Count
    $bytes = [Text.Encoding]::UTF8.GetByteCount($content)
    _wissetty_log success "$message $Gray[$lines lines, $bytes bytes]"
}

# Renames the current, a given or a selected conversation
function _wissetty_action_conversation_rename([string]$Text) {
    $id = $ConversationId
    # Spaces around the text must not hide an ID or become part of the name
    $name = $Text.Trim()
    if (-not $name) {
        $id = _wissetty_select conversation
        if (-not $id) { return }
        # Put the command with the current name into the command line to edit it
        $lines = (_wissetty_query conversation, stats, $id, --porcelain) -split '\r?\n'
        $title = @(@($lines) -match '^conversation +title +')[0] -replace '^conversation +title +'
        $script:Prefill = ":conversation-rename $id $title"
        return
    } elseif ($name -match '(?s)^([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})(?:\s+(.*))?$') {
        # Only a first word in the form of an ID selects another conversation
        $id, $name = $Matches[1], $Matches[2]
        if (-not $name) {
            _wissetty_log error 'Usage: :conversation-rename [[<id>] <name>]'
            return
        }
    } elseif (-not $id) {
        _wissetty_log error 'No active conversation. Start a conversation first or use :conversation to select one'
        return
    }
    _wissetty_exec conversation, rename, $id, $name
}

function _wissetty_action_conversation_delete([string]$Text) {
    $id = $Text
    if (-not $id) { $id = _wissetty_select conversation }
    if (-not $id) { return }

    if ((Read-Host "Delete conversation $id permanently? [y/N]") -notin 'y', 'yes') {
        _wissetty_log info 'Conversation kept'
        return
    }
    _wissetty_exec conversation, delete, $id
    # Keep the active conversation if it was not deleted
    if ($ExitCode -ne 0) { return }

    # Forget the ID, so that no prompt or `:c -` uses it again. An ID may be
    # typed in upper case, which -eq ignores.
    if ($ConversationId -eq $id) { $script:ConversationId = '' }
    if ($PreviousConversationId -eq $id) { $script:PreviousConversationId = '' }
}

# Shows, leaves or removes the worktree in which the agent works
function _wissetty_action_worktree([string]$Text) {
    # The setting may have changed since the list was loaded
    $script:Commands = ''
    _wissetty_load_commands
    if ($Commands -cmatch '(?m)^worktree +CUSTOM' -and $Commands -cnotmatch '(?m)^worktree +COMMAND') {
        # The experiment is off and the user has a command with this name
        _wissetty_action_default worktree $Text
        return
    }
    if (-not $ConversationId) {
        _wissetty_log error 'No active conversation. Start a conversation first or use :conversation to see existing ones'
        return
    }
    $words = @($Text -split '\s+' | Where-Object { $_ })
    _wissetty_exec (@('conversation', 'worktree', $ConversationId) + $words)
}
