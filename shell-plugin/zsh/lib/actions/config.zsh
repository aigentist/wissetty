#!/usr/bin/env zsh

# Configuration action handlers (agent, provider, model, tools, skill)

# Action handler: Select agent
function _forge_action_agent() {
    local input_text="$1"
    
    echo
    
    # If an agent ID is provided directly, use it
    if [[ -n "$input_text" ]]; then
        local agent_id="$input_text"
        
        # Validate that the agent exists (skip header line)
        local agent_exists=$($_WISSETTY_BIN list agents --porcelain 2>/dev/null | tail -n +2 | grep -q "^${agent_id}\b" && echo "true" || echo "false")
        if [[ "$agent_exists" == "false" ]]; then
            _forge_log error "Agent '\033[1m${agent_id}\033[0m' not found"
            return 0
        fi
        
        # Set the agent as active
        _WISSETTY_ACTIVE_AGENT="$agent_id"
        
        # Print log about agent switching
        _forge_log success "Switched to agent \033[1m${agent_id}\033[0m"
        
        return 0
    fi
    
    # Use wissetty select agent for interactive picking
    local agent_id
    agent_id=$(_forge_select_with_query "$input_text" agent)
    
    if [[ -n "$agent_id" ]]; then
        _WISSETTY_ACTIVE_AGENT="$agent_id"
        _forge_log success "Switched to agent \033[1m${agent_id}\033[0m"
    fi
}

# Action handler: Select model for the current session only.
# When the selected model belongs to a different provider, switches it first.
function _forge_action_model() {
    local input_text="$1"
    echo

    local model_id provider_id
    if _forge_select_model_pair_global "$input_text"; then
        model_id="${reply[1]}"
        provider_id="${reply[2]}"
        _forge_exec config set model "$provider_id" "$model_id"
    fi
}

# Action handler: Select model for commit message generation
# Calls `wissetty config set commit <provider_id> <model_id>` on selection.
function _forge_action_commit_model() {
    local input_text="$1"
    echo

    local model_id provider_id
    if _forge_select_model_pair "$input_text"; then
        model_id="${reply[1]}"
        provider_id="${reply[2]}"
        _forge_exec config set commit "$provider_id" "$model_id"
    fi
}

# Action handler: Select model for command suggestion generation
# Calls `wissetty config set suggest <provider_id> <model_id>` on selection.
function _forge_action_suggest_model() {
    local input_text="$1"
    echo

    local model_id provider_id
    if _forge_select_model_pair "$input_text"; then
        model_id="${reply[1]}"
        provider_id="${reply[2]}"
        _forge_exec config set suggest "$provider_id" "$model_id"
    fi
}

# Action handler: Select model for the current session only.
# Sets _WISSETTY_SESSION_MODEL and _WISSETTY_SESSION_PROVIDER in the shell environment
# so that every subsequent wissetty invocation uses those values via
# WISSETTY_SESSION__MODEL_ID and WISSETTY_SESSION__PROVIDER_ID without touching
# the permanent global configuration.
function _forge_action_session_model() {
    local input_text="$1"
    echo

    if _forge_select_model_pair "$input_text"; then
        _WISSETTY_SESSION_MODEL="${reply[1]}"
        _WISSETTY_SESSION_PROVIDER="${reply[2]}"
        _forge_log success "Session model set to \033[1m${_WISSETTY_SESSION_MODEL}\033[0m (provider: \033[1m${_WISSETTY_SESSION_PROVIDER}\033[0m)"
    fi
}

# Action handler: Reload config by resetting all session-scoped overrides.
# Clears _WISSETTY_SESSION_MODEL, _WISSETTY_SESSION_PROVIDER, and
# _WISSETTY_SESSION_REASONING_EFFORT so that every subsequent wissetty invocation
# falls back to the permanent global configuration.
function _forge_action_config_reload() {
    echo

    if [[ -z "$_WISSETTY_SESSION_MODEL" && -z "$_WISSETTY_SESSION_PROVIDER" && -z "$_WISSETTY_SESSION_REASONING_EFFORT" ]]; then
        _forge_log info "No session overrides active (already using global config)"
        return 0
    fi

    _WISSETTY_SESSION_MODEL=""
    _WISSETTY_SESSION_PROVIDER=""
    _WISSETTY_SESSION_REASONING_EFFORT=""

    _forge_log success "Session overrides cleared — using global config"
}

# Action handler: Select reasoning effort for the current session only.
# Sets _WISSETTY_SESSION_REASONING_EFFORT in the shell environment so that
# every subsequent wissetty invocation uses the selected value via the
# WISSETTY_REASONING__EFFORT env var without modifying the permanent config.
function _forge_action_reasoning_effort() {
    local input_text="$1"
    echo

    local selected
    selected=$(_forge_select_with_query "$input_text" reasoning-effort)

    if [[ -n "$selected" ]]; then
        _WISSETTY_SESSION_REASONING_EFFORT="$selected"
        _forge_log success "Session reasoning effort set to \033[1m${selected}\033[0m"
    fi
}

# Action handler: Set reasoning effort in global config.
# Calls `wissetty config set reasoning-effort <effort>` on selection,
# writing the chosen effort level permanently to the global config file.
function _forge_action_config_reasoning_effort() {
    local input_text="$1"
    echo

    local selected
    selected=$(_forge_select_with_query "$input_text" reasoning-effort)

    if [[ -n "$selected" ]]; then
        _forge_exec config set reasoning-effort "$selected"
    fi
}

# Action handler: Show config list
function _forge_action_config() {
    echo
    _forge_exec config list
}

# Action handler: Open the global wissetty config file in an editor
function _forge_action_config_edit() {
    echo

    # Determine editor in order of preference: WISSETTY_EDITOR > EDITOR > nano
    local editor_cmd="${WISSETTY_EDITOR:-${FORGE_EDITOR:-${EDITOR:-nano}}}"

    # Validate editor exists
    if ! command -v "${editor_cmd%% *}" &>/dev/null; then
        _forge_log error "Editor not found: $editor_cmd (set WISSETTY_EDITOR or EDITOR)"
        return 1
    fi

    # Resolve config file path via the wissetty binary (honours WISSETTY_CONFIG
    # and falls back to a directory from before the rename automatically)
    local config_file
    config_file=$($_WISSETTY_BIN config path 2>/dev/null)
    if [[ -z "$config_file" ]]; then
        _forge_log error "Failed to resolve config path from '$_WISSETTY_BIN config path'"
        return 1
    fi

    local config_dir
    config_dir=$(dirname "$config_file")

    # Ensure the config directory exists
    if [[ ! -d "$config_dir" ]]; then
        mkdir -p "$config_dir" || {
            _forge_log error "Failed to create $config_dir directory"
            return 1
        }
    fi

    # Create the config file if it does not yet exist
    if [[ ! -f "$config_file" ]]; then
        touch "$config_file" || {
            _forge_log error "Failed to create $config_file"
            return 1
        }
    fi

    # Open editor with its own TTY session
    (eval "$editor_cmd '$config_file'" </dev/tty >/dev/tty 2>&1)
    local exit_code=$?

    if [[ $exit_code -ne 0 ]]; then
        _forge_log error "Editor exited with error code $exit_code"
    fi

    _forge_reset
}

# Action handler: Show tools
function _forge_action_tools() {
    echo
    # Ensure WISSETTY_ACTIVE_AGENT always has a value, default to "wissetty"
    local agent_id="${_WISSETTY_ACTIVE_AGENT:-wissetty}"
    _forge_exec list tools "$agent_id"
}

# Action handler: Show skills
function _forge_action_skill() {
    echo
    _forge_exec list skill
}

# Action handler: Show hooks
function _forge_action_hooks() {
    echo
    _forge_exec list hook
}

# Action handler: Open a file with hooks in the editor
function _forge_action_hooks_edit() {
    echo
    _forge_exec_interactive hook edit
}

# Action handler: Show the permission rules
function _forge_action_permissions() {
    echo
    _forge_exec list permission
}

# Action handler: Open the permission rules in the editor
function _forge_action_permissions_edit() {
    echo
    _forge_exec_interactive permission edit
}

# Action handler: Choose a permission rule and remove it
function _forge_action_permissions_remove() {
    echo
    _forge_exec_interactive permission remove
}

# Action handler: Show experiments and turn them on or off
function _forge_action_experiments() {
    echo
    _forge_exec_interactive experiments
}

# Action handler: Turn restricted mode on or off
function _forge_action_restricted() {
    echo
    _forge_exec restricted ${=1}
}
