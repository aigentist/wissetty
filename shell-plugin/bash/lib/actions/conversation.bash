#!/usr/bin/env bash

# Conversation management action handlers
#
# - :conversation          - List and switch conversations (with interactive picker)
# - :conversation <id>     - Switch to specific conversation by ID
# - :conversation -        - Toggle between current and previous conversation (like cd -)
# - :conversation-tree     - Switch to a conversation spawned by current conversation
# - :conversation-clone [<id>] - Clone selected or given conversation (alias: :clone)
# - :copy                  - Copy last assistant message as raw markdown, over SSH with OSC 52
# - :conversation-rename   - Rename a conversation (interactive picker; aliases: :rename, :rn)
# - :conversation-rename <name> - Rename the current conversation
# - :conversation-rename <id> <name> - Rename specific conversation by ID
# - :conversation-delete [<id>] - Delete selected or given conversation (alias: :delete)
# - :worktree [leave|remove] - Show, leave or remove the worktree of the agent

# Switches to a conversation and tracks the previous one (like cd -)
_wissetty_switch_conversation() {
    if [[ -n "$_WISSETTY_CONVERSATION_ID" && "$_WISSETTY_CONVERSATION_ID" != "$1" ]]; then
        _WISSETTY_PREVIOUS_CONVERSATION_ID="$_WISSETTY_CONVERSATION_ID"
    fi
    _WISSETTY_CONVERSATION_ID="$1"
}

# Clears the conversation and tracks it as the previous one (like cd -)
_wissetty_clear_conversation() {
    if [[ -n "$_WISSETTY_CONVERSATION_ID" ]]; then
        _WISSETTY_PREVIOUS_CONVERSATION_ID="$_WISSETTY_CONVERSATION_ID"
    fi
    _WISSETTY_CONVERSATION_ID=""
}

# Shows the content and the details of a conversation that became active
_wissetty_show_switched() {
    printf '\n'
    _wissetty_exec conversation show "$1"
    _wissetty_exec conversation info "$1"
    _wissetty_log success "Switched to conversation $_WISSETTY_BOLD$1$_WISSETTY_RESET"
}

# Action handler: List/switch conversations
_wissetty_action_conversation() {
    local conversation_id="$1"

    if [[ "$conversation_id" == "-" ]]; then
        if [[ -n "$_WISSETTY_PREVIOUS_CONVERSATION_ID" ]]; then
            # Swap current and previous
            conversation_id="$_WISSETTY_PREVIOUS_CONVERSATION_ID"
            _WISSETTY_PREVIOUS_CONVERSATION_ID="$_WISSETTY_CONVERSATION_ID"
            _WISSETTY_CONVERSATION_ID="$conversation_id"
            _wissetty_show_switched "$conversation_id"
            return 0
        fi
        # No previous conversation tracked, show the list like :conversation
        conversation_id=""
    fi

    if [[ -z "$conversation_id" ]]; then
        conversation_id="$(_wissetty_select conversation)"
    fi
    if [[ -n "$conversation_id" ]]; then
        _wissetty_switch_conversation "$conversation_id"
        _wissetty_show_switched "$conversation_id"
    fi
}

# Action handler: Switch to a conversation spawned by current conversation
_wissetty_action_conversation_tree() {
    local conversation_id

    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _wissetty_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi

    conversation_id="$(_wissetty_select conversation --parent "$_WISSETTY_CONVERSATION_ID")"
    if [[ -n "$conversation_id" ]]; then
        _wissetty_switch_conversation "$conversation_id"
        _wissetty_show_switched "$conversation_id"
    fi
}

# Action handler: Clone conversation
_wissetty_action_clone() {
    local conversation_id="$1"
    if [[ -z "$conversation_id" ]]; then
        conversation_id="$(_wissetty_select conversation)"
    fi
    if [[ -n "$conversation_id" ]]; then
        _wissetty_clone_and_switch "$conversation_id"
    fi
}

# Copies a text with the first clipboard program that exists
_wissetty_copy_native() {
    local -a program
    if type -P pbcopy >/dev/null; then
        program=(pbcopy)
    elif type -P xclip >/dev/null; then
        program=(xclip -selection clipboard)
    elif type -P xsel >/dev/null; then
        program=(xsel --clipboard --input)
    else
        return 1
    fi
    printf '%s' "$1" | command "${program[@]}" &>/dev/null
}

# Sends a text to the clipboard of the terminal with OSC 52
_wissetty_copy_to_terminal() {
    local encoded
    [[ -t 1 ]] || return 1
    encoded="$(printf '%s' "$1" | command base64 | command tr -d '\n')"
    [[ -n "$encoded" ]] || return 1
    printf '\e]52;c;%s\a' "$encoded"
}

# Action handler: Copy last assistant message as raw markdown
_wissetty_action_copy() {
    local content line_count byte_count copied=false message="Copied to clipboard"

    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _wissetty_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi

    content="$(command "$_WISSETTY_BIN" conversation show --md "$_WISSETTY_CONVERSATION_ID" 2>/dev/null)"
    if [[ -z "$content" ]]; then
        _wissetty_log error "No assistant message found in the current conversation"
        return 0
    fi

    _wissetty_copy_native "$content" && copied=true
    # Over SSH the native clipboard may be the one of the remote machine
    if [[ "$copied" == false || -n "$SSH_CONNECTION$SSH_TTY" ]] && _wissetty_copy_to_terminal "$content"; then
        copied=true
        message="Sent to the terminal with OSC 52"
    fi
    if [[ "$copied" == false ]]; then
        _wissetty_log error "Failed to copy: needs pbcopy, xclip or xsel, or a terminal for OSC 52"
        return 0
    fi

    line_count="$(printf '%s\n' "$content" | command wc -l)"
    byte_count="$(printf '%s' "$content" | command wc -c)"
    _wissetty_log success "$message $_WISSETTY_GRAY[$((line_count)) lines, $((byte_count)) bytes]"
}

# Action handler: Rename the current, a given or a selected conversation
_wissetty_action_conversation_rename() {
    local new_name="" conversation_id="$_WISSETTY_CONVERSATION_ID"
    local pattern='^([0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([[:space:]]+(.*))?$'

    # Spaces around the text must not hide an ID or become part of the name
    if [[ "$1" =~ ^[[:space:]]*(.*[^[:space:]]) ]]; then
        new_name="${BASH_REMATCH[1]}"
    fi

    if [[ -z "$new_name" ]]; then
        conversation_id="$(_wissetty_select conversation)"
        if [[ -z "$conversation_id" ]]; then
            return 0
        fi
        # Put the command with the current name into the command line to edit it
        local line title_pattern='^conversation +title +(.*)$'
        while IFS= read -r line; do
            if [[ "$line" =~ $title_pattern ]]; then
                new_name="${BASH_REMATCH[1]}"
                break
            fi
        done <<<"$("$_WISSETTY_BIN" conversation stats "$conversation_id" --porcelain </dev/null 2>/dev/null)"
        _WISSETTY_PREFILL=":conversation-rename $conversation_id $new_name"
        return 0
    elif [[ "$new_name" =~ $pattern ]]; then
        # Only a first word in the form of an ID selects another conversation
        conversation_id="${BASH_REMATCH[1]}"
        new_name="${BASH_REMATCH[4]}"
        if [[ -z "$new_name" ]]; then
            _wissetty_log error "Usage: :conversation-rename [[<id>] <name>]"
            return 0
        fi
    elif [[ -z "$conversation_id" ]]; then
        _wissetty_log error "No active conversation. Start a conversation first or use :conversation to select one"
        return 0
    fi

    _wissetty_exec conversation rename "$conversation_id" "$new_name"
}

# Action handler: Delete a conversation (interactive picker or by ID)
_wissetty_action_conversation_delete() {
    # An ID may be typed in upper case, so compare in lower case
    local conversation_id="${1,,}" answer

    if [[ -z "$conversation_id" ]]; then
        conversation_id="$(_wissetty_select conversation)"
    fi
    if [[ -z "$conversation_id" ]]; then
        return 0
    fi

    printf 'Delete conversation %s permanently? [y/N] ' "$conversation_id"
    # Ctrl+D is no answer, even after a typed letter
    read -r answer </dev/tty || answer=""
    if [[ "$answer" != [yY] && "$answer" != [yY][eE][sS] ]]; then
        _wissetty_log info "Conversation kept"
        return 0
    fi

    # Keep the active conversation if it was not deleted
    _wissetty_exec conversation delete "$conversation_id" || return $?

    # Forget the ID, so that no prompt or `:c -` uses it again
    if [[ "${_WISSETTY_CONVERSATION_ID,,}" == "$conversation_id" ]]; then
        _WISSETTY_CONVERSATION_ID=""
    fi
    if [[ "${_WISSETTY_PREVIOUS_CONVERSATION_ID,,}" == "$conversation_id" ]]; then
        _WISSETTY_PREVIOUS_CONVERSATION_ID=""
    fi
}

# Clones a conversation and switches to the clone
_wissetty_clone_and_switch() {
    local clone_target="$1" original_id="$_WISSETTY_CONVERSATION_ID"
    local clone_output new_id="" pattern='[a-f0-9-]{36}' rest

    _wissetty_log info "Cloning conversation $_WISSETTY_BOLD$clone_target$_WISSETTY_RESET"
    if ! clone_output="$(command "$_WISSETTY_BIN" conversation clone "$clone_target" 2>&1)"; then
        _wissetty_log error "Failed to clone conversation: $clone_output"
        return 0
    fi

    # The last ID in the output is the new conversation
    rest="$clone_output"
    while [[ "$rest" =~ $pattern ]]; do
        new_id="${BASH_REMATCH[0]}"
        rest="${rest#*"$new_id"}"
    done
    if [[ -z "$new_id" ]]; then
        _wissetty_log error "Failed to extract new conversation ID from clone output"
        return 0
    fi

    _wissetty_switch_conversation "$new_id"
    _wissetty_log success "└─ Switched to conversation $_WISSETTY_BOLD$new_id$_WISSETTY_RESET"

    # Show content and info only if cloning a different conversation
    if [[ "$clone_target" != "$original_id" ]]; then
        printf '\n'
        _wissetty_exec conversation show "$new_id"
        printf '\n'
        _wissetty_exec conversation info "$new_id"
    fi
}

# Action handler: Show, leave or remove the worktree in which the agent works
_wissetty_action_worktree() {
    local -a words
    # The setting may have changed since the list was loaded
    _WISSETTY_COMMANDS=""
    _wissetty_load_commands
    if grep -qE "^worktree +CUSTOM" <<<"$_WISSETTY_COMMANDS" && ! grep -qE "^worktree +COMMAND" <<<"$_WISSETTY_COMMANDS"; then
        # The experiment is off and the user has a command with this name
        _wissetty_action_default worktree "$1"
        return
    fi
    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _wissetty_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi
    read -ra words <<<"$1"
    _wissetty_exec_interactive conversation worktree "$_WISSETTY_CONVERSATION_ID" "${words[@]}"
}
