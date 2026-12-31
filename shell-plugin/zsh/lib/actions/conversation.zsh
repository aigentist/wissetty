#!/usr/bin/env zsh

# Conversation management action handlers
# 
# Features:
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
#
# Helper Functions:
# - _forge_switch_conversation <id>  - Switch to a conversation and track previous
# - _forge_clear_conversation        - Clear conversation and save as previous
# - _forge_read_line                 - Read a typed line into REPLY

# Helper function to switch to a conversation and track previous (like cd -)
function _forge_switch_conversation() {
    local new_conversation_id="$1"
    
    # Only update previous if we're switching to a different conversation
    if [[ -n "$_WISSETTY_CONVERSATION_ID" && "$_WISSETTY_CONVERSATION_ID" != "$new_conversation_id" ]]; then
        # Save current as previous
        _WISSETTY_PREVIOUS_CONVERSATION_ID="$_WISSETTY_CONVERSATION_ID"
    fi
    
    # Set the new conversation as active
    _WISSETTY_CONVERSATION_ID="$new_conversation_id"
}

# Helper function to reset/clear conversation and track previous (like cd -)
function _forge_clear_conversation() {
    # Save current as previous before clearing
    if [[ -n "$_WISSETTY_CONVERSATION_ID" ]]; then
        _WISSETTY_PREVIOUS_CONVERSATION_ID="$_WISSETTY_CONVERSATION_ID"
    fi
    
    # Clear the current conversation
    _WISSETTY_CONVERSATION_ID=""
}

# Helper function to read a line from the terminal into REPLY. Ctrl+D is no
# answer, even after typed text.
function _forge_read_line() {
    # The line editor turned off echo and line editing of the terminal
    local tty_state=$(stty -g </dev/tty)
    stty echo icanon icrnl </dev/tty
    read -r REPLY </dev/tty || REPLY=""
    stty "$tty_state" </dev/tty
}

# Action handler: List/switch conversations
function _forge_action_conversation() {
    local input_text="$1"
    
    echo
    
    # Handle toggling to previous conversation (like cd -)
    if [[ "$input_text" == "-" ]]; then
        # Check if there's a previous conversation
        if [[ -z "$_WISSETTY_PREVIOUS_CONVERSATION_ID" ]]; then
            # No previous conversation tracked, show conversation list like :conversation
            input_text=""
            # Fall through to the conversation list logic below
        else
            # Swap current and previous
            local temp="$_WISSETTY_CONVERSATION_ID"
            _WISSETTY_CONVERSATION_ID="$_WISSETTY_PREVIOUS_CONVERSATION_ID"
            _WISSETTY_PREVIOUS_CONVERSATION_ID="$temp"
            
            # Show conversation content
            echo
            _forge_exec conversation show "$_WISSETTY_CONVERSATION_ID"
            
            # Show conversation info
            _forge_exec conversation info "$_WISSETTY_CONVERSATION_ID"
            
            # Print log about conversation switching
            _forge_log success "Switched to conversation \033[1m${_WISSETTY_CONVERSATION_ID}\033[0m"
            
            return 0
        fi
    fi
    
    # If an ID is provided directly, use it
    if [[ -n "$input_text" ]]; then
        local conversation_id="$input_text"
        
        # Switch to conversation and track in history
        _forge_switch_conversation "$conversation_id"
        
        # Show conversation content
        echo
        _forge_exec conversation show "$conversation_id"
        
        # Show conversation info
        _forge_exec conversation info "$conversation_id"
        
        # Print log about conversation switching
        _forge_log success "Switched to conversation \033[1m${conversation_id}\033[0m"
        
        return 0
    fi
    
    # Use Rust's built-in conversation picker with preview
    local conversation_id
    conversation_id=$(_forge_select conversation)
    
    if [[ -n "$conversation_id" ]]; then
        # Switch to conversation and track in history
        _forge_switch_conversation "$conversation_id"
        
        # Show conversation content
        echo
        _forge_exec conversation show "$conversation_id"
        
        # Show conversation info
        _forge_exec conversation info "$conversation_id"
        
        # Print log about conversation switching
        _forge_log success "Switched to conversation \033[1m${conversation_id}\033[0m"
    fi
}


# Action handler: Switch to a conversation spawned by current conversation
function _forge_action_conversation_tree() {
    echo

    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _forge_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi

    local conversation_id
    conversation_id=$(_forge_select conversation --parent "$_WISSETTY_CONVERSATION_ID")

    if [[ -n "$conversation_id" ]]; then
        _forge_switch_conversation "$conversation_id"
        echo
        _forge_exec conversation show "$conversation_id"
        _forge_exec conversation info "$conversation_id"
        _forge_log success "Switched to conversation \033[1m${conversation_id}\033[0m"
    fi
}

# Action handler: Clone conversation
function _forge_action_clone() {
    local input_text="$1"
    local clone_target="$input_text"
    
    echo
    
    # Handle explicit clone target if provided
    if [[ -n "$clone_target" ]]; then
        _forge_clone_and_switch "$clone_target"
        return 0
    fi
    
    # Use Rust's built-in conversation picker
    local conversation_id
    conversation_id=$(_forge_select conversation)
    
    if [[ -n "$conversation_id" ]]; then
        _forge_clone_and_switch "$conversation_id"
    fi
}

# Copies a text with the first clipboard program that exists
function _forge_copy_native() {
    local -a program
    if command -v pbcopy &>/dev/null; then
        program=(pbcopy)
    elif command -v xclip &>/dev/null; then
        program=(xclip -selection clipboard)
    elif command -v xsel &>/dev/null; then
        program=(xsel --clipboard --input)
    else
        return 1
    fi
    print -rn -- "$1" | "${program[@]}" &>/dev/null
}

# Sends a text to the clipboard of the terminal with OSC 52
function _forge_copy_to_terminal() {
    [[ -t 1 ]] || return 1
    local encoded
    encoded=$(print -rn -- "$1" | base64 | tr -d '\n')
    [[ -n "$encoded" ]] || return 1
    printf '\e]52;c;%s\a' "$encoded"
}

# Action handler: Copy last assistant message as raw markdown
# Usage: :copy
function _forge_action_copy() {
    echo

    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _forge_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi

    # Fetch raw markdown from the last assistant message
    local content
    content=$($_WISSETTY_BIN conversation show --md "$_WISSETTY_CONVERSATION_ID" 2>/dev/null)

    if [[ -z "$content" ]]; then
        _forge_log error "No assistant message found in the current conversation"
        return 0
    fi

    local copied=false message="Copied to clipboard"
    _forge_copy_native "$content" && copied=true
    # Over SSH the native clipboard may be the one of the remote machine
    if [[ "$copied" == false || -n "$SSH_CONNECTION$SSH_TTY" ]] && _forge_copy_to_terminal "$content"; then
        copied=true
        message="Sent to the terminal with OSC 52"
    fi
    if [[ "$copied" == false ]]; then
        _forge_log error "Failed to copy: needs pbcopy, xclip or xsel, or a terminal for OSC 52"
        return 0
    fi

    # Count lines and bytes for the confirmation message
    local line_count byte_count
    line_count=$(print -r -- "$content" | wc -l | tr -d ' ')
    byte_count=$(print -rn -- "$content" | wc -c | tr -d ' ')

    _forge_log success "${message} \033[90m[${line_count} lines, ${byte_count} bytes]\033[0m"
}

# Action handler: Rename the current, a given or a selected conversation
# Usage: :conversation-rename [[<id>] <name>]
function _forge_action_conversation_rename() {
    local new_name=""
    local conversation_id="$_WISSETTY_CONVERSATION_ID"

    # Spaces around the text must not hide an ID or become part of the name
    if [[ "$1" =~ "^[[:space:]]*(.*[^[:space:]])" ]]; then
        new_name="${match[1]}"
    fi

    echo

    if [[ -z "$new_name" ]]; then
        # Use Rust's built-in conversation picker
        conversation_id=$(_forge_select conversation)
        if [[ -z "$conversation_id" ]]; then
            return 0
        fi
        # Put the command with the current name into the command line to edit it
        local line
        for line in "${(@f)$($_WISSETTY_BIN conversation stats "$conversation_id" --porcelain </dev/null 2>/dev/null)}"; do
            if [[ "$line" =~ "^conversation +title +(.*)$" ]]; then
                new_name="${match[1]}"
                break
            fi
        done
        BUFFER=":conversation-rename $conversation_id $new_name"
        CURSOR=${#BUFFER}
        return 0
    elif [[ "$new_name" =~ "^([0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([[:space:]]+(.*))?$" ]]; then
        # Only a first word in the form of an ID selects another conversation
        conversation_id="${match[1]}"
        new_name="${match[4]}"
        if [[ -z "$new_name" ]]; then
            _forge_log error "Usage: :conversation-rename [[<id>] <name>]"
            return 0
        fi
    elif [[ -z "$conversation_id" ]]; then
        _forge_log error "No active conversation. Start a conversation first or use :conversation to select one"
        return 0
    fi

    _forge_exec conversation rename "$conversation_id" "$new_name"
}

# Action handler: Delete a conversation (interactive picker or by ID)
# Usage: :conversation-delete [<id>]
function _forge_action_conversation_delete() {
    # An ID may be typed in upper case, so compare in lower case
    local conversation_id="${(L)1}"
    local REPLY

    echo

    if [[ -z "$conversation_id" ]]; then
        conversation_id=$(_forge_select conversation)
    fi
    if [[ -z "$conversation_id" ]]; then
        return 0
    fi

    echo -n "Delete conversation $conversation_id permanently? [y/N] "
    _forge_read_line
    if [[ "$REPLY" != [yY] && "$REPLY" != [yY][eE][sS] ]]; then
        _forge_log info "Conversation kept"
        return 0
    fi

    # Keep the active conversation if it was not deleted
    _forge_exec conversation delete "$conversation_id" || return $?

    # Forget the ID, so that no prompt or `:c -` uses it again
    if [[ "${(L)_WISSETTY_CONVERSATION_ID}" == "$conversation_id" ]]; then
        _WISSETTY_CONVERSATION_ID=""
    fi
    if [[ "${(L)_WISSETTY_PREVIOUS_CONVERSATION_ID}" == "$conversation_id" ]]; then
        _WISSETTY_PREVIOUS_CONVERSATION_ID=""
    fi
}

# Helper function to clone and switch to conversation
function _forge_clone_and_switch() {
    local clone_target="$1"
    
    # Store original conversation ID to check if we're cloning current conversation
    local original_conversation_id="$_WISSETTY_CONVERSATION_ID"
    
    # Execute clone command
    _forge_log info "Cloning conversation \033[1m${clone_target}\033[0m"
    local clone_output
    clone_output=$($_WISSETTY_BIN conversation clone "$clone_target" 2>&1)
    local clone_exit_code=$?
    
    if [[ $clone_exit_code -eq 0 ]]; then
        # Extract new conversation ID from output
        local new_id=$(echo "$clone_output" | grep -oE '[a-f0-9-]{36}' | tail -1)
        
        if [[ -n "$new_id" ]]; then
            # Switch to cloned conversation and track previous
            _forge_switch_conversation "$new_id"
            
            _forge_log success "└─ Switched to conversation \033[1m${new_id}\033[0m"
            
            # Show content and info only if cloning a different conversation (not current one)
            if [[ "$clone_target" != "$original_conversation_id" ]]; then
                echo
                _forge_exec conversation show "$new_id"
                
                # Show new conversation info
                echo
                _forge_exec conversation info "$new_id"
            fi
        else
            _forge_log error "Failed to extract new conversation ID from clone output"
        fi
    else
        _forge_log error "Failed to clone conversation: $clone_output"
    fi
}

# Action handler: Show, leave or remove the worktree in which the agent works
function _forge_action_worktree() {
    # The setting may have changed since the list was loaded
    _WISSETTY_COMMANDS=""
    local available="$(_forge_get_commands)"
    if grep -qE "^worktree +CUSTOM" <<<"$available" && ! grep -qE "^worktree +COMMAND" <<<"$available"; then
        # The experiment is off and the user has a command with this name
        _forge_action_default worktree "$1"
        return
    fi

    echo
    if [[ -z "$_WISSETTY_CONVERSATION_ID" ]]; then
        _forge_log error "No active conversation. Start a conversation first or use :conversation to see existing ones"
        return 0
    fi
    _forge_exec_interactive conversation worktree "$_WISSETTY_CONVERSATION_ID" ${=1}
}
