#!/usr/bin/env bash

# Editor and command suggestion action handlers

# Action handler: Open external editor for command composition
# An editor key passes the whole line in _WISSETTY_EDIT_LINE. A `:command` or `:.`
# before the text is kept out of the editor and put back afterwards.
_wissetty_action_editor() {
    local initial_text="$1" line="$_WISSETTY_EDIT_LINE" prefix=":"
    local directory=".wissetty" file content editor_status

    _WISSETTY_EDIT_LINE=""
    if [[ "$line" =~ ^(:([a-zA-Z][a-zA-Z0-9_-]*|\.))(\ (.*))?$ ]]; then
        prefix="${BASH_REMATCH[1]}"
        initial_text="${BASH_REMATCH[4]}"
        # With `:edit` in front, Enter would open the editor again
        [[ "$prefix" != :edit && "$prefix" != :ed ]] || prefix=":"
    elif [[ -n "$line" ]]; then
        initial_text="${line#:}"
        [[ "$line" != :* ]] || initial_text="${initial_text# }"
    fi
    if [[ -n "$line" ]]; then
        _wissetty_expand_pastes "$initial_text"
        initial_text="$_WISSETTY_EXPANDED"
    fi
    # The line comes back when the editor fails
    _WISSETTY_PREFILL="${line:-${initial_text:+: $initial_text}}"

    # Git-like naming, in the directory of the project
    file="$directory/WISSETTY_EDITMSG.md"
    if [[ ! -d "$directory" ]] && ! command mkdir -p "$directory"; then
        _wissetty_log error "Failed to create .wissetty directory"
        return 1
    fi
    # Written even without text, since an interrupted edit may have left a file
    if ! printf '%s' "${initial_text:+$initial_text$'\n'}" >|"$file"; then
        _wissetty_log error "Failed to create temporary file"
        return 1
    fi

    _wissetty_open_editor "$file"
    editor_status=$?
    content="$(<"$file")"
    command rm -f "$file"
    [[ $editor_status -eq 0 ]] || return 1

    content="${content//$'\r'/}"
    if [[ -z "$content" ]]; then
        _WISSETTY_PREFILL=""
        _wissetty_log info "Editor closed with no content"
        return 0
    fi
    _WISSETTY_PREFILL="$prefix $content"
}

# Action handler: Generate shell command from natural language
# Usage: :suggest <description>
_wissetty_action_suggest() {
    local generated_command

    if [[ -z "$1" ]]; then
        _wissetty_log error "Please provide a command description"
        return 0
    fi

    generated_command="$(FORCE_COLOR=true CLICOLOR_FORCE=1 _wissetty_exec suggest "$1")"
    if [[ -n "$generated_command" ]]; then
        _WISSETTY_PREFILL="$generated_command"
    else
        _wissetty_log error "Failed to generate command"
    fi
}
