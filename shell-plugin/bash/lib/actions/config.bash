#!/usr/bin/env bash

# Configuration action handlers (agent, model, reasoning effort, tools, skill)

# Action handler: Select agent
_wissetty_action_agent() {
    local agent_id="$1" name rest found=""

    if [[ -n "$agent_id" ]]; then
        # Validate that the agent exists
        while read -r name rest; do
            if [[ "$name" == "$agent_id" ]]; then
                found=1
                break
            fi
        done <<<"$(command "$_WISSETTY_BIN" list agents --porcelain 2>/dev/null | command tail -n +2)"
        if [[ -z "$found" ]]; then
            _wissetty_log error "Agent '$_WISSETTY_BOLD$agent_id$_WISSETTY_RESET' not found"
            return 0
        fi
    else
        agent_id="$(_wissetty_select agent)"
    fi

    if [[ -n "$agent_id" ]]; then
        _WISSETTY_ACTIVE_AGENT="$agent_id"
        _wissetty_log success "Switched to agent $_WISSETTY_BOLD$agent_id$_WISSETTY_RESET"
    fi
}

# Action handler: Select the model in the global configuration
_wissetty_action_model() {
    if _wissetty_select_model_pair_global "$1"; then
        _wissetty_exec config set model "$_WISSETTY_PICKED_PROVIDER" "$_WISSETTY_PICKED_MODEL"
    fi
}

# Action handler: Select model for commit message generation
_wissetty_action_commit_model() {
    if _wissetty_select_model_pair "$1"; then
        _wissetty_exec config set commit "$_WISSETTY_PICKED_PROVIDER" "$_WISSETTY_PICKED_MODEL"
    fi
}

# Action handler: Select model for command suggestion generation
_wissetty_action_suggest_model() {
    if _wissetty_select_model_pair "$1"; then
        _wissetty_exec config set suggest "$_WISSETTY_PICKED_PROVIDER" "$_WISSETTY_PICKED_MODEL"
    fi
}

# Action handler: Select model for the current session only, without touching
# the global configuration
_wissetty_action_session_model() {
    if _wissetty_select_model_pair "$1"; then
        _WISSETTY_SESSION_MODEL="$_WISSETTY_PICKED_MODEL"
        _WISSETTY_SESSION_PROVIDER="$_WISSETTY_PICKED_PROVIDER"
        _wissetty_log success "Session model set to $_WISSETTY_BOLD$_WISSETTY_SESSION_MODEL$_WISSETTY_RESET (provider: $_WISSETTY_BOLD$_WISSETTY_SESSION_PROVIDER$_WISSETTY_RESET)"
    fi
}

# Action handler: Reset all session-scoped overrides, so that the global
# configuration applies again
_wissetty_action_config_reload() {
    if [[ -z "$_WISSETTY_SESSION_MODEL$_WISSETTY_SESSION_PROVIDER$_WISSETTY_SESSION_REASONING_EFFORT" ]]; then
        _wissetty_log info "No session overrides active (already using global config)"
        return 0
    fi
    _WISSETTY_SESSION_MODEL=""
    _WISSETTY_SESSION_PROVIDER=""
    _WISSETTY_SESSION_REASONING_EFFORT=""
    _wissetty_log success "Session overrides cleared — using global config"
}

# Action handler: Select reasoning effort for the current session only
_wissetty_action_reasoning_effort() {
    local selected
    selected="$(_wissetty_select_with_query "$1" reasoning-effort)"
    if [[ -n "$selected" ]]; then
        _WISSETTY_SESSION_REASONING_EFFORT="$selected"
        _wissetty_log success "Session reasoning effort set to $_WISSETTY_BOLD$selected$_WISSETTY_RESET"
    fi
}

# Action handler: Set reasoning effort in the global configuration
_wissetty_action_config_reasoning_effort() {
    local selected
    selected="$(_wissetty_select_with_query "$1" reasoning-effort)"
    if [[ -n "$selected" ]]; then
        _wissetty_exec config set reasoning-effort "$selected"
    fi
}

# Action handler: Show config list
_wissetty_action_config() {
    _wissetty_exec config list
}

# Action handler: Open the global wissetty config file in an editor
_wissetty_action_config_edit() {
    local config_file config_dir

    # The binary honours WISSETTY_CONFIG and falls back to a directory from
    # before the rename
    config_file="$(command "$_WISSETTY_BIN" config path 2>/dev/null)"
    if [[ -z "$config_file" ]]; then
        _wissetty_log error "Failed to resolve config path from '$_WISSETTY_BIN config path'"
        return 1
    fi

    config_dir="$(command dirname "$config_file")"
    if [[ ! -d "$config_dir" ]] && ! command mkdir -p "$config_dir"; then
        _wissetty_log error "Failed to create $config_dir directory"
        return 1
    fi
    if [[ ! -f "$config_file" ]] && ! command touch "$config_file"; then
        _wissetty_log error "Failed to create $config_file"
        return 1
    fi

    _wissetty_open_editor "$config_file"
    return 0
}

# Action handler: Show tools of the active agent
_wissetty_action_tools() {
    _wissetty_exec list tools "${_WISSETTY_ACTIVE_AGENT:-wissetty}"
}

# Action handler: Show skills
_wissetty_action_skill() {
    _wissetty_exec list skill
}

# Action handler: Show hooks
_wissetty_action_hooks() {
    _wissetty_exec list hook
}

# Action handler: Open a file with hooks in the editor
_wissetty_action_hooks_edit() {
    _wissetty_exec_interactive hook edit
}

# Action handler: Show the permission rules
_wissetty_action_permissions() {
    _wissetty_exec list permission
}

# Action handler: Open the permission rules in the editor
_wissetty_action_permissions_edit() {
    _wissetty_exec_interactive permission edit
}

# Action handler: Choose a permission rule and remove it
_wissetty_action_permissions_remove() {
    _wissetty_exec_interactive permission remove
}

# Action handler: Show experiments and turn them on or off
_wissetty_action_experiments() {
    _wissetty_exec_interactive experiments
}

# Action handler: Turn restricted mode on or off
_wissetty_action_restricted() {
    local -a words
    read -ra words <<<"$1"
    _wissetty_exec restricted "${words[@]}"
}
