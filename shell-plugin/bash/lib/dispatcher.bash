#!/usr/bin/env bash

# Main command dispatcher and the prompt hooks that run it

# Creates a conversation when there is none. The previous conversation is not
# tracked for this one.
_wissetty_ensure_conversation() {
    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _WISSETTY_CONVERSATION_ID="$(command "$_WISSETTY_BIN" conversation new)"
    fi
}

# Action handler: Set the active agent or execute a command
# Flow:
# 1. A CUSTOM command is executed with the `cmd` subcommand
# 2. Without text the agent becomes active (for commands of type AGENT)
# 3. With text the prompt is sent to the agent
_wissetty_action_default() {
    local user_action="$1"
    local input_text="$2"
    # Further arguments are options of the prompt
    local prompt_options=("${@:3}")
    local command_type="" name type rest

    if [[ -n "$user_action" ]]; then
        _wissetty_load_commands
        if [[ -n "$_WISSETTY_COMMANDS" ]]; then
            # Format: "COMMAND_NAME    TYPE    DESCRIPTION"
            while read -r name type rest; do
                if [[ "$name" == "$user_action" ]]; then
                    command_type="${type,,}"
                    break
                fi
            done <<<"$_WISSETTY_COMMANDS"
            if [[ -z "$command_type" ]]; then
                _wissetty_log error "Command '$_WISSETTY_BOLD$user_action$_WISSETTY_RESET' not found"
                return 0
            fi
            if [[ "$command_type" == "custom" ]]; then
                _wissetty_ensure_conversation
                if [[ -n "$input_text" ]]; then
                    _wissetty_exec_interactive cmd execute --cid "$_WISSETTY_CONVERSATION_ID" -- "$user_action" "$input_text"
                else
                    _wissetty_exec_interactive cmd execute --cid "$_WISSETTY_CONVERSATION_ID" -- "$user_action"
                fi
                return 0
            fi
        fi
    fi

    if [[ -z "$input_text" ]]; then
        if [[ -n "$user_action" ]]; then
            if [[ "$command_type" != "agent" ]]; then
                _wissetty_log error "Command '$_WISSETTY_BOLD$user_action$_WISSETTY_RESET' not found"
                return 0
            fi
            _WISSETTY_ACTIVE_AGENT="$user_action"
            _wissetty_log info "$_WISSETTY_BOLD${user_action^^}$_WISSETTY_RESET ${_WISSETTY_GRAY}is now the active agent"
        fi
        return 0
    fi

    _wissetty_ensure_conversation
    # Only set the agent if the user named one
    if [[ -n "$user_action" ]]; then
        _WISSETTY_ACTIVE_AGENT="$user_action"
    fi
    _wissetty_exec_interactive -p "$input_text" --cid "$_WISSETTY_CONVERSATION_ID" "${prompt_options[@]}"
}

# Runs the action for a line that matches _WISSETTY_LINE_PATTERN
_wissetty_dispatch() {
    local user_action="" input_text="" prompt_options=() IFS=$' \t\n'

    if [[ "$1" =~ $_WISSETTY_COMMAND_PATTERN ]]; then
        # Action with or without parameters: :foo or :foo bar baz
        user_action="${BASH_REMATCH[1]}"
        input_text="${BASH_REMATCH[3]}"
    elif [[ "$1" =~ $_WISSETTY_PROMPT_PATTERN ]]; then
        # Default action with parameters: : something
        input_text="${BASH_REMATCH[2]}"
        # With a dot, the next prompt can follow after the answer
        [[ -z "${BASH_REMATCH[1]}" ]] || prompt_options=(--follow-up)
    else
        return 0
    fi

    # Handle aliases - convert to their actual agent names
    case "$user_action" in
        ask)
            user_action="sage"
        ;;
        plan)
            user_action="muse"
        ;;
        forge|act)
            # forge is the name of the default agent before the rename
            user_action="wissetty"
        ;;
    esac

    # `:commit preview [hint]` is the same as `:commit-preview [hint]`
    if [[ "$user_action" == "commit" && "$input_text" =~ ^[[:space:]]*preview([[:space:]]+(.*))?$ ]]; then
        user_action="commit-preview"
        input_text="${BASH_REMATCH[2]}"
    fi

    # Not before this line, so that a pasted text never chooses the action
    _wissetty_expand_pastes "$input_text"
    input_text="$_WISSETTY_EXPANDED"

    if _wissetty_mcp_is_off "$user_action"; then
        _wissetty_action_default "$user_action" "$input_text"
        return
    fi

    # Keep this list in step with shell-plugin/zsh/lib/dispatcher.zsh. A test
    # compares the names and actions of both files.
    case "$user_action" in
        conversation-new|new|n)
            _wissetty_action_new "$input_text"
        ;;
        info|i)
            _wissetty_action_info
        ;;
        conversation-dump|dump|d)
            _wissetty_action_dump "$input_text"
        ;;
        conversation-compact|compact)
            _wissetty_action_compact
        ;;
        retry|r)
            _wissetty_action_retry
        ;;
        help)
            _wissetty_action_help
        ;;
        agent|a)
            _wissetty_action_agent "$input_text"
        ;;
        conversation|c)
            _wissetty_action_conversation "$input_text"
        ;;
        conversation-tree|ct)
            _wissetty_action_conversation_tree
        ;;
        config-model|cm)
            _wissetty_action_model "$input_text"
        ;;
        model|m)
            _wissetty_action_session_model "$input_text"
        ;;
        config-reload|cr|model-reset|mr)
            _wissetty_action_config_reload
        ;;
        reasoning-effort|re)
            _wissetty_action_reasoning_effort "$input_text"
        ;;
        config-reasoning-effort|cre)
            _wissetty_action_config_reasoning_effort "$input_text"
        ;;
        config-commit-model|ccm)
            _wissetty_action_commit_model "$input_text"
        ;;
        config-suggest-model|csm)
            _wissetty_action_suggest_model "$input_text"
        ;;
        tools|t)
            _wissetty_action_tools
        ;;
        config|env|e)
            _wissetty_action_config
        ;;
        config-edit|ce)
            _wissetty_action_config_edit
        ;;
        skill)
            _wissetty_action_skill
        ;;
        hooks)
            _wissetty_action_hooks
        ;;
        hooks-edit)
            _wissetty_action_hooks_edit
        ;;
        permissions)
            _wissetty_action_permissions
        ;;
        permissions-edit)
            _wissetty_action_permissions_edit
        ;;
        permissions-remove)
            _wissetty_action_permissions_remove
        ;;
        mcp)
            _wissetty_action_mcp
        ;;
        mcp-show)
            _wissetty_action_mcp_show "$input_text"
        ;;
        mcp-login)
            _wissetty_action_mcp_login "$input_text"
        ;;
        mcp-logout)
            _wissetty_action_mcp_logout "$input_text"
        ;;
        mcp-reload)
            _wissetty_action_mcp_reload
        ;;
        mcp-edit)
            _wissetty_action_mcp_edit
        ;;
        mcp-toggle)
            _wissetty_action_mcp_toggle
        ;;
        worktree)
            _wissetty_action_worktree "$input_text"
        ;;
        experiments)
            _wissetty_action_experiments
        ;;
        restricted)
            _wissetty_action_restricted "$input_text"
        ;;
        edit|ed)
            _wissetty_action_editor "$input_text"
        ;;
        commit)
            _wissetty_action_commit "$input_text"
        ;;
        commit-preview)
            _wissetty_action_commit_preview "$input_text"
        ;;
        suggest|s)
            _wissetty_action_suggest "$input_text"
        ;;
        conversation-clone|clone)
            _wissetty_action_clone "$input_text"
        ;;
        conversation-rename|rename|rn)
            _wissetty_action_conversation_rename "$input_text"
        ;;
        conversation-delete|delete)
            _wissetty_action_conversation_delete "$input_text"
        ;;
        copy)
            _wissetty_action_copy
        ;;
        provider-login|login|provider)
            _wissetty_action_login "$input_text"
        ;;
        logout)
            _wissetty_action_logout "$input_text"
        ;;
        *)
            _wissetty_action_default "$user_action" "$input_text" "${prompt_options[@]}"
        ;;
    esac
}

# Runs the pending line. Its text is cleared first, so that an interrupted
# action does not start again.
_wissetty_run_pending() {
    local line="$_WISSETTY_PENDING_LINE" action_status
    _WISSETTY_PENDING_LINE=""
    _wissetty_osc133_emit "B"
    _wissetty_osc133_emit "C"
    _wissetty_dispatch "$line"
    action_status=$?
    _wissetty_osc133_emit "D;$action_status"
}

# Sets $? for a prompt that shows it
_wissetty_return() {
    return "$1"
}

# Replaces the empty prompt line, which the Enter handler submitted, with the
# line that the user typed. $2 is the exit status the prompt may show.
_wissetty_reprint_line() {
    local prompt line="${1//$'\e'/^[}"
    _wissetty_return "$2"
    prompt="${PS1@P}"
    prompt="${prompt##*$'\n'}"
    prompt="${prompt//[$'\001\002']/}"
    printf '\e[1A\r\e[J%s%s\n' "$prompt" "$line"
}

# Takes the status request out of the prompt
_wissetty_remove_request() {
    if [[ -n "$_WISSETTY_PREFILL_REQUEST" ]]; then
        PS1="${PS1/"$_WISSETTY_PREFILL_REQUEST"/}"
        _WISSETTY_PREFILL_REQUEST=""
    fi
}

# First entry of PROMPT_COMMAND. Returns the status it received, so that the
# hooks of the user see the status of the last command.
_wissetty_prompt_first() {
    local last_status=$?
    if [[ -n "${BLE_VERSION-}" && -z "$_WISSETTY_BLESH_STATE" ]]; then
        # Versions before 0.4 do not run BLE_ONLOAD
        _wissetty_blesh_init
        return "$last_status"
    fi
    # Only a changed prompt is a reason to move the hook. Tools like
    # bash-preexec want to be the last one too, but leave the prompt alone.
    if [[ "${PS1-}" != "${_WISSETTY_LAST_PS1-}" ]]; then
        _wissetty_move_last_hook
    fi
    _wissetty_remove_request
    if [[ -n "$_WISSETTY_PENDING_LINE" ]]; then
        # A new action replaces a text that was not used
        _WISSETTY_PREFILL=""
        _WISSETTY_AT_PROMPT=1
        _wissetty_reprint_line "$_WISSETTY_PENDING_LINE" "$last_status"
        _wissetty_run_pending
    else
        if [[ "$_WISSETTY_TERM" == "true" ]]; then
            _wissetty_osc133_emit "D;$last_status"
        fi
        _wissetty_context_record "$last_status"
    fi
    _WISSETTY_AT_PROMPT=1
    return "$last_status"
}

# Last entry of PROMPT_COMMAND
_wissetty_prompt_last() {
    local last_status=$?
    _WISSETTY_TAB_STATE=""
    if [[ -n "${_WISSETTY_THEME_LOADED-}" ]]; then
        _wissetty_theme_update
    fi
    if [[ -n "$_WISSETTY_PREFILL" ]]; then
        # Ask the terminal for its status. The answer is bound to a function
        # that inserts the text. The request is part of the prompt because the
        # terminal would show an answer that arrives before Readline is ready.
        # It has a line of its own, one line up, because Readline prints the
        # last line of the prompt again after each bound function. There, every
        # answer would cause the next request.
        _WISSETTY_PREFILL_REQUEST='\[\e[1A\e[5n\]\n'
        PS1="$_WISSETTY_PREFILL_REQUEST$PS1"
    fi
    _wissetty_context_mark
    if [[ "$_WISSETTY_TERM" == "true" ]]; then
        _wissetty_osc133_emit "A"
    fi
    _WISSETTY_LAST_PS1="${PS1-}"
    return "$last_status"
}

_WISSETTY_PREFILL_REQUEST=""
