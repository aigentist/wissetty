# Agent, model and settings

function _wissetty_action_agent([string]$Text) {
    $agent = $Text
    if ($agent) {
        $lines = (_wissetty_query list, agents, --porcelain) -split '\r?\n' | Select-Object -Skip 1
        if ($agent -cnotin @($lines | ForEach-Object { (-split $_)[0] })) {
            _wissetty_log error "Agent '$Bold$agent$Reset' not found"
            return
        }
    } else {
        $agent = _wissetty_select agent
    }
    if ($agent) {
        $script:ActiveAgent = $agent
        _wissetty_log success "Switched to agent $Bold$agent$Reset"
    }
}

function _wissetty_action_model([string]$Text) {
    $model, $provider = _wissetty_select_model $Text -Global
    if ($provider) { _wissetty_exec config, set, model, $provider, $model }
}

function _wissetty_action_commit_model([string]$Text) {
    $model, $provider = _wissetty_select_model $Text
    if ($provider) { _wissetty_exec config, set, commit, $provider, $model }
}

function _wissetty_action_suggest_model([string]$Text) {
    $model, $provider = _wissetty_select_model $Text
    if ($provider) { _wissetty_exec config, set, suggest, $provider, $model }
}

function _wissetty_action_session_model([string]$Text) {
    $model, $provider = _wissetty_select_model $Text
    if ($provider) {
        $script:SessionModel = $model
        $script:SessionProvider = $provider
        _wissetty_log success "Session model set to $Bold$model$Reset (provider: $Bold$provider$Reset)"
    }
}

function _wissetty_action_config_reload {
    if (-not ($SessionModel -or $SessionProvider -or $SessionReasoningEffort)) {
        _wissetty_log info 'No session overrides active (already using global config)'
        return
    }
    $script:SessionModel = ''
    $script:SessionProvider = ''
    $script:SessionReasoningEffort = ''
    _wissetty_log success 'Session overrides cleared, using global config'
}

function _wissetty_action_reasoning_effort([string]$Text) {
    $effort = _wissetty_select reasoning-effort $Text
    if ($effort) {
        $script:SessionReasoningEffort = $effort
        _wissetty_log success "Session reasoning effort set to $Bold$effort$Reset"
    }
}

function _wissetty_action_config_reasoning_effort([string]$Text) {
    $effort = _wissetty_select reasoning-effort $Text
    if ($effort) { _wissetty_exec config, set, reasoning-effort, $effort }
}

function _wissetty_action_config { _wissetty_exec config, list }

function _wissetty_action_config_edit {
    $file = _wissetty_query config, path
    if (-not $file) {
        _wissetty_log error "Failed to resolve config path from '$Executable config path'"
        return
    }
    try {
        $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file))
        [IO.File]::Open($file, 'OpenOrCreate').Dispose()
    } catch {
        _wissetty_log error "Failed to create ${file}: $($_.Exception.InnerException.Message)"
        return
    }
    $null = _wissetty_open_editor $file
}

function _wissetty_action_tools { _wissetty_exec list, tools, (_wissetty_agent) }

function _wissetty_action_skill { _wissetty_exec list, skill }
function _wissetty_action_hooks { _wissetty_exec list, hook }
function _wissetty_action_hooks_edit { _wissetty_exec hook, edit }
function _wissetty_action_permissions { _wissetty_exec list, permission }
function _wissetty_action_permissions_edit { _wissetty_exec permission, edit }
function _wissetty_action_permissions_remove { _wissetty_exec permission, remove }
function _wissetty_action_experiments { _wissetty_exec experiments }

function _wissetty_action_restricted([string]$Text) {
    $words = @($Text -split '\s+' | Where-Object { $_ })
    _wissetty_exec (@('restricted') + $words)
}
