# Runs a line that belongs to wissetty

# Starts a conversation when there is none
function _wissetty_ensure_conversation {
    if (-not $ConversationId) { $script:ConversationId = _wissetty_query conversation, new }
}

# Runs a custom command, or sends the text to an agent. Without a text it makes
# the agent the active one.
function _wissetty_action_default([string]$Name, [string]$Text, [string[]]$PromptOptions = @()) {
    $type = ''
    if ($Name) {
        _wissetty_load_commands
        foreach ($line in $Commands -split '\r?\n') {
            $words = -split $line
            if ($words.Count -ge 2 -and $words[0] -ceq $Name) {
                $type = $words[1]
                break
            }
        }
        if (($Commands -and -not $type) -or (-not $Text -and $type -notin 'agent', 'custom')) {
            _wissetty_log error "Command '$Bold$Name$Reset' not found"
            return
        }
        if ($type -eq 'custom') {
            _wissetty_ensure_conversation
            $arguments = 'cmd', 'execute', '--cid', $ConversationId, '--', $Name
            if ($Text) { $arguments += $Text }
            _wissetty_exec $arguments
            return
        }
        $script:ActiveAgent = $Name
    }
    if ($Text) {
        _wissetty_ensure_conversation
        _wissetty_exec (@('-p', $Text, '--cid', $ConversationId) + $PromptOptions)
    } elseif ($Name) {
        _wissetty_log info "$Bold$($Name.ToUpperInvariant())$Reset ${Gray}is now the active agent"
    }
}

function _wissetty_dispatch([string]$Line) {
    $action = ''
    $promptOptions = @()
    if ($Line -cmatch $CommandPattern) {
        $action = $Matches[1]
        $text = $Matches[3]
    } else {
        $start, $text = $Line -split ' ', 2
        # With a dot, the next prompt can follow after the answer
        if ($start -ceq ':.') { $promptOptions = @('--follow-up') }
    }

    # Aliases of agents
    switch -CaseSensitive -Regex ($action) {
        '^(ask)$' { $action = 'sage' }
        '^(plan)$' { $action = 'muse' }
        '^(forge|act)$' { $action = 'wissetty' }
    }

    # `:commit preview [hint]` is the same as `:commit-preview [hint]`
    if ($action -ceq 'commit' -and $text -cmatch '(?s)^\s*preview(\s+(.*))?$') {
        $action = 'commit-preview'
        $text = $Matches[2]
    }

    if (_wissetty_mcp_is_off $action) {
        _wissetty_action_default $action $text
        return
    }

    switch -CaseSensitive -Regex ($action) {
        '^(conversation-new|new|n)$' { _wissetty_action_new $text }
        '^(info|i)$' { _wissetty_action_info }
        '^(conversation-dump|dump|d)$' { _wissetty_action_dump $text }
        '^(conversation-compact|compact)$' { _wissetty_action_compact }
        '^(retry|r)$' { _wissetty_action_retry }
        '^(help)$' { _wissetty_action_help }
        '^(agent|a)$' { _wissetty_action_agent $text }
        '^(conversation|c)$' { _wissetty_action_conversation $text }
        '^(conversation-tree|ct)$' { _wissetty_action_conversation_tree }
        '^(config-model|cm)$' { _wissetty_action_model $text }
        '^(model|m)$' { _wissetty_action_session_model $text }
        '^(config-reload|cr|model-reset|mr)$' { _wissetty_action_config_reload }
        '^(reasoning-effort|re)$' { _wissetty_action_reasoning_effort $text }
        '^(config-reasoning-effort|cre)$' { _wissetty_action_config_reasoning_effort $text }
        '^(config-commit-model|ccm)$' { _wissetty_action_commit_model $text }
        '^(config-suggest-model|csm)$' { _wissetty_action_suggest_model $text }
        '^(tools|t)$' { _wissetty_action_tools }
        '^(config|env|e)$' { _wissetty_action_config }
        '^(config-edit|ce)$' { _wissetty_action_config_edit }
        '^(skill)$' { _wissetty_action_skill }
        '^(hooks)$' { _wissetty_action_hooks }
        '^(hooks-edit)$' { _wissetty_action_hooks_edit }
        '^(permissions)$' { _wissetty_action_permissions }
        '^(permissions-edit)$' { _wissetty_action_permissions_edit }
        '^(permissions-remove)$' { _wissetty_action_permissions_remove }
        '^(mcp)$' { _wissetty_action_mcp }
        '^(mcp-show)$' { _wissetty_action_mcp_show $text }
        '^(mcp-login)$' { _wissetty_action_mcp_login $text }
        '^(mcp-logout)$' { _wissetty_action_mcp_logout $text }
        '^(mcp-reload)$' { _wissetty_action_mcp_reload }
        '^(mcp-edit)$' { _wissetty_action_mcp_edit }
        '^(mcp-toggle)$' { _wissetty_action_mcp_toggle }
        '^(worktree)$' { _wissetty_action_worktree $text }
        '^(experiments)$' { _wissetty_action_experiments }
        '^(restricted)$' { _wissetty_action_restricted $text }
        '^(edit|ed)$' { _wissetty_action_editor $text }
        '^(commit)$' { _wissetty_action_commit $text }
        '^(commit-preview)$' { _wissetty_action_commit_preview $text }
        '^(suggest|s)$' { _wissetty_action_suggest $text }
        '^(conversation-clone|clone)$' { _wissetty_action_clone $text }
        '^(conversation-rename|rename|rn)$' { _wissetty_action_conversation_rename $text }
        '^(conversation-delete|delete)$' { _wissetty_action_conversation_delete $text }
        '^(copy)$' { _wissetty_action_copy }
        '^(provider-login|login|provider)$' { _wissetty_action_login $text }
        '^(logout)$' { _wissetty_action_logout $text }
        default { _wissetty_action_default $action $text $promptOptions }
    }
}

# Internal command that the Enter handler submits in place of the typed line
function Invoke-WissettyLine {
    $line = $script:PendingLine
    $script:PendingLine = $null
    if ($null -ne $line) {
        $script:Prefill = ''
        _wissetty_dispatch $line
    }
}
