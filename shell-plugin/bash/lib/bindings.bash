#!/usr/bin/env bash

# Key bindings of the wissetty plugin for Readline
#
# Bash cannot run a function and submit the line with one key. A key is
# therefore bound to a macro of two private sequences: the first one runs a
# function of the plugin (bind -x), the second one is bound to the function that
# the key had before. The actions themselves run from PROMPT_COMMAND, because
# the terminal is in raw mode while a bind -x function runs.
#
#   C-x C-] a   Enter handler               C-x C-] b   accept-line
#   C-x C-] o   Ctrl+O handler              C-x C-] p   operate-and-get-next
#   C-x C-] e   editor handler              C-x C-] f   editor or accept-line
#   C-x C-] g   editor handler for any line
#   C-x C-] h   prefix handler              C-x C-] i   nothing
#   C-x C-] t   Tab handler                 C-x C-] u   completion or nothing
#   C-x C-] v   image handler

_WISSETTY_KEYMAPS=(emacs-standard vi-insert vi-command)
# Bindings replaced by the plugin as "keymap key function"
_WISSETTY_REPLACED_KEYS=()
_WISSETTY_SEQUENCES=(a b o p e f g h i t u v)
_WISSETTY_PS0_MARKS='\e]133;B\a\e]133;C\a'

# Binds a private sequence in every keymap
# Usage: _wissetty_bind_sequence <letter> <function>
_wissetty_bind_sequence() {
    local keymap
    for keymap in "${_WISSETTY_KEYMAPS[@]}"; do
        builtin bind -m "$keymap" "\"\\C-x\\C-]$1\": $2"
    done
}

# Binds a private sequence to a function of the plugin in every keymap
_wissetty_bind_function() {
    local keymap
    for keymap in "${_WISSETTY_KEYMAPS[@]}"; do
        builtin bind -m "$keymap" -x "\"\\C-x\\C-]$1\": $2"
    done
}

# Stores all bindings of a keymap for _wissetty_key_function
_wissetty_read_keymap() {
    _WISSETTY_KEYMAP_DUMP=$'\n'"$(
        builtin bind -m "$1" -p
        builtin bind -m "$1" -s
        builtin bind -m "$1" -X
    )"$'\n'
}

# Sets _WISSETTY_KEY_FUNCTION to what a key is bound to in the stored keymap.
# Macros and shell functions appear in quotes, so they never equal the name of
# a Readline function.
_wissetty_key_function() {
    local start=$'\n'"\"$1\""
    _WISSETTY_KEY_FUNCTION=""
    if [[ "$_WISSETTY_KEYMAP_DUMP" == *"$start"* ]]; then
        _WISSETTY_KEY_FUNCTION="${_WISSETTY_KEYMAP_DUMP#*"$start"}"
        _WISSETTY_KEY_FUNCTION="${_WISSETTY_KEY_FUNCTION%%$'\n'*}"
        _WISSETTY_KEY_FUNCTION="${_WISSETTY_KEY_FUNCTION#:}"
        _WISSETTY_KEY_FUNCTION="${_WISSETTY_KEY_FUNCTION# }"
    fi
}

# Replaces a key by two private sequences, but only if it still has one of the
# given functions, where "" stands for none. A key that the user bound to something else stays as it is.
# Usage: _wissetty_replace_key <keymap> <key> <letters> <function>...
_wissetty_replace_key() {
    local keymap="$1" key="$2" letters="$3" name
    shift 3
    _wissetty_key_function "$key"
    for name in "$@"; do
        if [[ "$_WISSETTY_KEY_FUNCTION" == "$name" ]]; then
            _WISSETTY_REPLACED_KEYS+=("$keymap $key $name")
            builtin bind -m "$keymap" "\"$key\": \"\\C-x\\C-]${letters:0:1}\\C-x\\C-]${letters:1:1}\""
            return 0
        fi
    done
    return 1
}

# Runs before a line is submitted with Enter or Ctrl+J, and with the argument
# `next` for Ctrl+O. Takes over a line for wissetty and submits an empty line
# instead. Lines that a command reads with `read -e` and continuation lines pass
# unchanged, because accepting an ordinary line switches the handler off until
# the next prompt.
_wissetty_on_submit() {
    if [[ "${_WISSETTY_SUBMIT_DISABLED-}" == 1 ]]; then
        _WISSETTY_SUBMIT_DISABLED=0
        _wissetty_bind_sequence b accept-line
    fi
    if [[ $_WISSETTY_AT_PROMPT != 1 ]]; then
        _wissetty_context_typed next
    elif [[ "$READLINE_LINE" =~ $_WISSETTY_LINE_PATTERN ]]; then
        _wissetty_take_line "$READLINE_LINE"
    elif [[ -z "$READLINE_LINE" && -n "$_WISSETTY_PREFILL" && "${1-}" != next ]]; then
        # The terminal did not answer the status request
        _wissetty_on_prefill
        _WISSETTY_SUBMIT_DISABLED=1
        _wissetty_bind_sequence b '""'
    else
        _WISSETTY_AT_PROMPT=0
        _wissetty_context_typed first
    fi
}

# Stores a line for the next prompt hook and empties the edited line. The
# history gets the complete text of long pastes in one line.
_wissetty_take_line() {
    _WISSETTY_PENDING_LINE="${1//$_WISSETTY_LINE_BREAK/$'\n'}"
    _wissetty_expand_pastes "$_WISSETTY_PENDING_LINE"
    builtin history -s -- "${_WISSETTY_EXPANDED//$'\n'/$_WISSETTY_LINE_BREAK}"
    READLINE_LINE=""
    READLINE_POINT=0
}

# Runs before the external editor is opened. A line for wissetty goes to the
# `:edit` action. With the argument `any` every line does.
_wissetty_on_edit() {
    if [[ $_WISSETTY_AT_PROMPT == 1 ]] &&
        [[ "${1-}" == any || "$READLINE_LINE" =~ $_WISSETTY_LINE_PATTERN ]]; then
        _WISSETTY_EDIT_LINE="$READLINE_LINE"
        [[ "$READLINE_LINE" != :* ]] ||
            _WISSETTY_EDIT_LINE="${READLINE_LINE//$_WISSETTY_LINE_BREAK/$'\n'}"
        _WISSETTY_PENDING_LINE=":edit"
        READLINE_LINE=""
        READLINE_POINT=0
        _wissetty_bind_sequence f accept-line
    elif [[ "${1-}" == any ]]; then
        _wissetty_bind_sequence f '""'
    else
        if [[ $_WISSETTY_AT_PROMPT == 1 ]]; then
            _WISSETTY_AT_PROMPT=0
        fi
        _wissetty_bind_sequence f edit-and-execute-command
    fi
}

# Puts `: ` in front of the typed text, so that Enter sends it to wissetty
_wissetty_on_prefix() {
    [[ $_WISSETTY_AT_PROMPT == 1 && "$READLINE_LINE" != :* ]] || return 0
    _wissetty_set_line ": $READLINE_LINE" ""
}

# Adds the image of the clipboard to _WISSETTY_LEFT. The output is its @[path], or
# a message, or nothing while the experiment is off.
_wissetty_paste_image() {
    local text
    text="$(command "$_WISSETTY_BIN" bash paste-image 2>/dev/null </dev/null)"
    if [[ "$text" == '@['* ]]; then
        _WISSETTY_LEFT+="$text"
    elif [[ -n "$text" ]]; then
        _wissetty_log error "$text"
    fi
}

_wissetty_on_paste_image() {
    _wissetty_split_line
    _wissetty_paste_image
    _wissetty_set_line "$_WISSETTY_LEFT" "$_WISSETTY_RIGHT"
}

# Runs when the terminal answers the status request. Places the text of an
# action before anything the user has typed in the meantime.
_wissetty_on_prefill() {
    [[ -n "$_WISSETTY_PREFILL" && $_WISSETTY_AT_PROMPT == 1 ]] || return 0
    _wissetty_split_line
    _wissetty_set_line "$_WISSETTY_PREFILL$_WISSETTY_LEFT" "$_WISSETTY_RIGHT"
    _WISSETTY_PREFILL=""
    # The next command may copy the prompt, as `activate` of a Python venv does
    _wissetty_remove_request
}

# Sets _WISSETTY_FORMATTED to what the line shows for the pasted text $2 between
# the texts $1 and $3: a placeholder for a long text, otherwise the text with its
# file paths in @[]. Only the pasted text is sent, because a long one keeps its
# paths.
_wissetty_format_paste() {
    local formatted placeholder=() number=$((${#_WISSETTY_PASTES[@]} + 1))
    _WISSETTY_FORMATTED="$2"
    # A placeholder at the start of the line would hide the `:`
    [[ -z "$1" ]] || placeholder=(--placeholder="$number")
    formatted="$(command "$_WISSETTY_BIN" bash format "${placeholder[@]}" --buffer="$2" 2>/dev/null </dev/null)"
    [[ -n "$formatted" ]] || return 0
    if [[ -n "$1" && "$formatted" != "$2" && "$formatted" == "$_WISSETTY_PASTE_START$number,"* ]]; then
        _WISSETTY_PASTES+=("$formatted")
        _WISSETTY_PASTE_TEXTS+=("$2")
        _WISSETTY_FORMATTED="$formatted"
        # Without a space, `:`, `:.` or `:command` would become another word
        [[ "$1" != ":." && ! "$1" =~ $_WISSETTY_COMMAND_PREFIX_PATTERN ]] || _WISSETTY_FORMATTED=" $formatted"
    # A paste directly after other text, such as "@[", is a part of that word
    elif [[ -z "$1" || "$1" == *[[:space:]\]] ]]; then
        # The substitution drops line breaks at the end
        [[ -z "$3" ]] || formatted+="${2##*[!$'\n']}"
        _WISSETTY_FORMATTED="$formatted"
    fi
}

# Sets _WISSETTY_EXPANDED to the text $1 with the pasted texts instead of their
# placeholders. Goes from left to right, so a placeholder inside a pasted text
# stays as it is.
_wissetty_expand_pastes() {
    local rest="$1" first index found
    _WISSETTY_EXPANDED=""
    while true; do
        first="$rest" found=""
        for index in "${!_WISSETTY_PASTES[@]}"; do
            [[ "$first" == *"${_WISSETTY_PASTES[index]}"* ]] || continue
            first="${first%%"${_WISSETTY_PASTES[index]}"*}"
            found=$index
        done
        [[ -n "$found" ]] || break
        _WISSETTY_EXPANDED+="$first${_WISSETTY_PASTE_TEXTS[found]}"
        rest="${rest#"$first${_WISSETTY_PASTES[found]}"}"
    done
    _WISSETTY_EXPANDED+="$rest"
}

# Reads a bracketed paste to its end and inserts it. On a line for wissetty,
# `wissetty bash format` wraps dropped file paths in @[] and gives a long text a
# placeholder. Other lines are not changed, so that `vim /some/path` stays as it
# is.
_wissetty_on_paste() {
    local text="" chunk
    while IFS= read -r -d '~' chunk; do
        if [[ "$chunk" == *$'\e[201' ]]; then
            text+="${chunk%$'\e[201'}"
            break
        fi
        text+="$chunk~"
    done
    text="${text//$'\r\n'/$'\n'}"
    text="${text//$'\r'/$'\n'}"
    _wissetty_split_line
    _wissetty_set_line "$_WISSETTY_LEFT$text" "$_WISSETTY_RIGHT"

    if [[ $_WISSETTY_AT_PROMPT == 1 && "$READLINE_LINE" == :* ]]; then
        _wissetty_format_paste "$_WISSETTY_LEFT" "$text" "$_WISSETTY_RIGHT"
        _wissetty_set_line "$_WISSETTY_LEFT$_WISSETTY_FORMATTED" "$_WISSETTY_RIGHT"
    fi
}

# Binds all keys of the plugin
_wissetty_bind_keys() {
    local keymap variables

    # With Ctrl+O the terminal of macOS discards all output. Readline switches
    # this off only for a key that is bound to a function, not to a macro.
    if [[ "${OSTYPE-}" == darwin* ]]; then
        command stty discard undef 2>/dev/null </dev/tty
    fi

    _wissetty_bind_function a _wissetty_on_submit
    _wissetty_bind_sequence b accept-line
    _wissetty_bind_function o '_wissetty_on_submit next'
    _wissetty_bind_sequence p operate-and-get-next
    _wissetty_bind_function e _wissetty_on_edit
    _wissetty_bind_sequence f edit-and-execute-command
    _wissetty_bind_function g '_wissetty_on_edit any'
    _wissetty_bind_function h _wissetty_on_prefix
    _wissetty_bind_sequence i '""'
    _wissetty_bind_function t _wissetty_on_tab
    _wissetty_bind_sequence u complete
    _wissetty_bind_function v _wissetty_on_paste_image

    variables="$(builtin bind -v)"
    for keymap in "${_WISSETTY_KEYMAPS[@]}"; do
        _wissetty_read_keymap "$keymap"
        _wissetty_replace_key "$keymap" '\C-m' ab accept-line
        _wissetty_replace_key "$keymap" '\C-j' ab accept-line
        _wissetty_replace_key "$keymap" '\C-o' op operate-and-get-next
        _wissetty_replace_key "$keymap" '\C-x\C-e' ef edit-and-execute-command
        # Alt+: needs Shift on most keyboards, so Alt+; works too
        _wissetty_replace_key "$keymap" '\e:' hi ""
        _wissetty_replace_key "$keymap" '\e;' hi ""
        _wissetty_replace_key "$keymap" '\ee' gf ""
        _wissetty_replace_key "$keymap" '\ev' vi ""
        if [[ "$keymap" == vi-command ]]; then
            _wissetty_replace_key "$keymap" v ef edit-and-execute-command vi-edit-and-execute-command
        else
            # Other functions keep the key, since they depend on being called
            # twice in a row. The picker is then on Ctrl+X Tab.
            _wissetty_replace_key "$keymap" '\C-i' tu complete ||
                builtin bind -m "$keymap" -x '"\C-x\C-i": _wissetty_on_tab'
        fi
        builtin bind -m "$keymap" -x '"\e[0n": _wissetty_on_prefill'
        # The binding must not switch on what the user switched off
        if [[ "$variables" == *"enable-bracketed-paste on"* ]]; then
            _wissetty_key_function '\e[200~'
            if [[ "$_WISSETTY_KEY_FUNCTION" == "bracketed-paste-begin" ]]; then
                _WISSETTY_REPLACED_KEYS+=("$keymap \\e[200~ bracketed-paste-begin")
                builtin bind -m "$keymap" -x '"\e[200~": _wissetty_on_paste'
            fi
        fi
    done
}

# Restores the bindings from before the plugin
_wissetty_unbind_keys() {
    local entry keymap key name letter
    for entry in "${_WISSETTY_REPLACED_KEYS[@]}"; do
        read -r keymap key name <<<"$entry"
        # An entry that starts a function must be removed before the key gets
        # another meaning
        builtin bind -m "$keymap" -r "$key"
        [[ -z "$name" ]] || builtin bind -m "$keymap" "\"$key\": $name"
    done
    _WISSETTY_REPLACED_KEYS=()
    for keymap in "${_WISSETTY_KEYMAPS[@]}"; do
        for letter in "${_WISSETTY_SEQUENCES[@]}"; do
            builtin bind -m "$keymap" -r "\\C-x\\C-]$letter"
        done
        builtin bind -m "$keymap" -r '\e[0n'
    done
}

# Adds the hooks around the existing value of PROMPT_COMMAND. Does nothing when
# they are already there, so it can be repeated after .bashrc was read again.
_wissetty_install_hooks() {
    # ble.sh has its own hooks
    [[ -z "$_WISSETTY_BLESH_STATE" ]] || return 0
    if [[ "${PROMPT_COMMAND[*]-}" != *_wissetty_prompt_first* ]]; then
        if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]] &&
            ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501)); then
            PROMPT_COMMAND=(_wissetty_prompt_first "${PROMPT_COMMAND[@]}" _wissetty_prompt_last)
        else
            # Older versions run only the first entry of an array, which is
            # also what this assignment changes
            PROMPT_COMMAND=$'_wissetty_prompt_first\n'"${PROMPT_COMMAND-}"$'\n_wissetty_prompt_last'
        fi
    fi
    if [[ "$_WISSETTY_TERM" == "true" && "$_WISSETTY_TERM_OSC133_ACTIVE" == 1 && "${PS0-}" != *'133;C'* ]]; then
        PS0="${PS0-}$_WISSETTY_PS0_MARKS"
    fi
}

# Makes the last hook the last one again. A prompt theme that was loaded after
# the plugin adds its own hook behind it and rebuilds the prompt there. The
# change takes effect at the next prompt.
_wissetty_move_last_hook() {
    local index
    [[ "${PROMPT_COMMAND[*]-}" != *_wissetty_prompt_last ]] || return 0
    for index in "${!PROMPT_COMMAND[@]}"; do
        if [[ "${PROMPT_COMMAND[index]}" == _wissetty_prompt_last ]]; then
            unset "PROMPT_COMMAND[$index]"
        else
            PROMPT_COMMAND[index]="${PROMPT_COMMAND[index]/$'\n_wissetty_prompt_last'/}"
        fi
    done
    if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]] &&
        ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501)); then
        PROMPT_COMMAND+=(_wissetty_prompt_last)
    else
        PROMPT_COMMAND+=$'\n_wissetty_prompt_last'
    fi
}

# Removes the hooks and what they have added to the prompt
_wissetty_remove_hooks() {
    local index entry reference='${_WISSETTY_STATUS-}'
    for index in "${!PROMPT_COMMAND[@]}"; do
        entry="${PROMPT_COMMAND[index]}"
        entry="${entry/$'_wissetty_prompt_first\n'/}"
        entry="${entry/$'\n_wissetty_prompt_last'/}"
        if [[ "$entry" == _wissetty_prompt_first || "$entry" == _wissetty_prompt_last ]]; then
            unset "PROMPT_COMMAND[$index]"
        elif [[ "$entry" != "${PROMPT_COMMAND[index]}" ]]; then
            PROMPT_COMMAND[index]="$entry"
        fi
    done
    if [[ -n "${PS0-}" ]]; then
        PS0="${PS0/"$_WISSETTY_PS0_MARKS"/}"
    fi
    _wissetty_remove_request
    if [[ -n "${_WISSETTY_THEMED_PS1-}" && "${PS1-}" == "$_WISSETTY_THEMED_PS1" ]]; then
        PS1="$_WISSETTY_ORIGINAL_PS1"
    elif [[ -n "${PS1-}" ]]; then
        PS1="${PS1/"$reference"/}"
    fi
}

# Starts the plugin. Called once, after all files were read.
_wissetty_init() {
    _wissetty_osc133_detect
    if [[ -n "${BLE_VERSION-}" ]]; then
        _wissetty_blesh_init
    else
        _wissetty_bind_keys
        _wissetty_install_hooks
    fi
    # ble.sh runs these functions if it is loaded later or loaded again
    BLE_ONLOAD+=(_wissetty_blesh_init)
}
