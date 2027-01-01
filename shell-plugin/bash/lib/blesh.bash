#!/usr/bin/env bash

# ble.sh support of the wissetty plugin
#
# ble.sh replaces Readline, so the key bindings in bindings.bash have no use
# there. The plugin extends the functions behind the keys instead of the keys.
# Every key that submits a line, opens the editor or completes works, in the
# Emacs and Vi modes, and also when the user has moved it.

# "" without ble.sh, "active", or "failed" when ble.sh lacks a function
_WISSETTY_BLESH_STATE=""

# Functions of ble.sh that the plugin calls or extends
_WISSETTY_BLESH_FUNCTIONS=(
    blehook bleopt
    ble/function#push ble/function#push/call-top
    ble/widget/default/accept-line ble-edit/is-single-complete-line
    ble/widget/edit-and-execute-command.impl ble/widget/batch-insert
    ble/widget/.EDIT_COMMAND ble/widget/.newline ble/textarea#render
    ble-edit/content/clear-arg ble-edit/content/reset-and-check-dirty
    ble-edit/exec/register ble/history/add ble/widget/complete
    ble/util/idle.push ble/decode/keymap#registered
    ble-decode-kbd ble-decode-key/bind
)

# Switches the plugin to ble.sh. Runs when both are loaded, in any order, and
# again when ble.sh reloads itself.
_wissetty_blesh_init() {
    local name

    # The Readline variant would run actions while ble.sh holds the terminal
    if [[ -z "$_WISSETTY_BLESH_STATE" ]]; then
        # The bindings of an attached ble.sh must stay
        if [[ -z "${BLE_ATTACHED-}${_ble_attached-}" ]]; then
            _wissetty_unbind_keys
        fi
        _wissetty_remove_hooks
    fi

    for name in "${_WISSETTY_BLESH_FUNCTIONS[@]}"; do
        if ! declare -F "$name" >/dev/null; then
            if [[ "$_WISSETTY_BLESH_STATE" != failed ]]; then
                _wissetty_blesh_message "wissetty: ble.sh 0.4 or later is required, this is ${BLE_VERSION-}. The : commands are off."
            fi
            _WISSETTY_BLESH_STATE=failed
            return 0
        fi
    done
    _WISSETTY_BLESH_STATE=active
    # A ble.sh that was loaded again has new keymaps
    _WISSETTY_BLESH_KEYMAPS=""

    if [[ "$(declare -f ble/widget/default/accept-line)" != *_wissetty_* ]]; then
        ble/function#push ble/widget/default/accept-line \
            '_wissetty_blesh_submit || ble/function#push/call-top "$@"'
        # A line such as `: it is what it's` is not a complete Bash command
        ble/function#push ble-edit/is-single-complete-line \
            '[[ "$_ble_edit_str" =~ $_WISSETTY_LINE_PATTERN ]] || ble/function#push/call-top "$@"'
        ble/function#push ble/widget/edit-and-execute-command.impl \
            '_wissetty_blesh_edit "$1" || ble/function#push/call-top "$@"'
        ble/function#push ble/widget/batch-insert \
            'local _wissetty_left="${_ble_edit_str:0:_ble_edit_ind}"
            ble/function#push/call-top "$@"
            _wissetty_blesh_format "${FUNCNAME[*]}" "$_wissetty_left"'
        # The file with the completion replaces its function when it is read
        blehook/eval-after-load complete _wissetty_blesh_extend_complete
    fi
    blehook PREEXEC-=_wissetty_blesh_preexec PRECMD-=_wissetty_blesh_precmd
    # The first keymap is loaded after the first prompt
    ble/util/idle.push _wissetty_blesh_bind_keys
    blehook PREEXEC+=_wissetty_blesh_preexec PRECMD+=_wissetty_blesh_precmd
}

# Prints to the terminal, because ble.sh redirects the standard error
_wissetty_blesh_message() {
    { printf '%s\n' "$1" >/dev/tty; } 2>/dev/null || printf '%s\n' "$1" >&2
}

_wissetty_blesh_extend_complete() {
    if [[ "$(declare -f ble/widget/complete)" != *_wissetty_* ]]; then
        ble/function#push ble/widget/complete '_wissetty_blesh_tab || ble/function#push/call-top "$@"'
    fi
}

# Takes over a line for wissetty. The action runs like a command, so ble.sh
# hands over the terminal for it.
_wissetty_blesh_submit() {
    [[ "$_ble_edit_str" =~ $_WISSETTY_LINE_PATTERN ]] || return 1
    _wissetty_expand_pastes "$_ble_edit_str"
    ble/history/add "$_WISSETTY_EXPANDED"
    _wissetty_blesh_take "$_ble_edit_str"
}

# Opens the `:edit` action for a line for wissetty
_wissetty_blesh_edit() {
    [[ "$1" =~ $_WISSETTY_LINE_PATTERN ]] || return 1
    _WISSETTY_EDIT_LINE="$1"
    _wissetty_blesh_take ":edit"
}

# Widgets for Alt+:, Alt+E and Alt+V
ble/widget/wissetty-prefix() {
    ble-edit/content/clear-arg
    [[ "$_ble_edit_str" != :* ]] || return 0
    ble-edit/content/reset-and-check-dirty ": $_ble_edit_str"
    _ble_edit_ind=${#_ble_edit_str}
}
ble/widget/wissetty-edit() {
    _WISSETTY_EDIT_LINE="$_ble_edit_str"
    _wissetty_blesh_take ":edit"
}
ble/widget/wissetty-paste-image() {
    ble/widget/.EDIT_COMMAND _wissetty_blesh_paste_image
}

# Binds the widgets once ble.sh has loaded a keymap, which it does when the
# keymap is first used. Keys that already have a function stay as they are.
_wissetty_blesh_bind_keys() {
    local keymap key widget ret
    for keymap in emacs vi_imap vi_nmap; do
        [[ "$_WISSETTY_BLESH_KEYMAPS" != *" $keymap "* ]] || continue
        ble/decode/keymap#registered "$keymap" || continue
        _WISSETTY_BLESH_KEYMAPS+=" $keymap "
        for key in "M-:" "M-;" M-e M-v; do
            widget=wissetty-prefix
            [[ "$key" != M-e ]] || widget=wissetty-edit
            [[ "$key" != M-v ]] || widget=wissetty-paste-image
            ble-decode-kbd "$key"
            key="_ble_decode_${keymap}_kmap_[$ret]"
            [[ -n "${!key-}" ]] || ble-decode-key/bind "$keymap" "$ret" "ble/widget/$widget"
        done
    done
}

_wissetty_blesh_take() {
    _WISSETTY_PENDING_LINE="$1"
    ble-edit/content/clear-arg
    ble/textarea#render leave
    ble-edit/exec/register _wissetty_blesh_run
    ble/widget/.newline
}

# Runs the pending line. The status of the last command is kept for the prompt,
# since ble.sh would show it as the status of the action.
_wissetty_blesh_run() {
    _WISSETTY_BLESH_LAST_STATUS=$?
    # A new action replaces a text that was not used
    _WISSETTY_PREFILL=""
    _wissetty_run_pending
    return 0
}

# Notes a command before it runs, but only if the user keeps it in the history
_wissetty_blesh_preexec() {
    [[ "$_WISSETTY_TERM" == "true" && -z "$_WISSETTY_PENDING_LINE" ]] || return 0
    _wissetty_osc133_emit "B"
    _wissetty_osc133_emit "C"
    _WISSETTY_BLESH_COMMAND=""
    _wissetty_read_history
    if [[ -n "$1" && "$_WISSETTY_ENTRY_TEXT" == "$1" ]]; then
        _WISSETTY_BLESH_COMMAND="$1"
        printf -v _WISSETTY_TYPED_TIME '%(%s)T' -1
    fi
}

# Runs before each prompt, and also when the size of the terminal has changed
_wissetty_blesh_precmd() {
    local last_status=$?
    if [[ -n "$_WISSETTY_BLESH_LAST_STATUS" ]]; then
        last_status="$_WISSETTY_BLESH_LAST_STATUS"
        _WISSETTY_BLESH_LAST_STATUS=""
        _ble_edit_exec_lastexit="$last_status"
    elif [[ "$_WISSETTY_TERM" == "true" ]]; then
        _wissetty_osc133_emit "D;$last_status"
    fi
    if [[ -n "$_WISSETTY_BLESH_COMMAND" ]]; then
        _wissetty_context_add "$_WISSETTY_BLESH_COMMAND" "$last_status"
        _WISSETTY_BLESH_COMMAND=""
    fi

    _wissetty_blesh_bind_keys
    if [[ -n "${_WISSETTY_THEME_LOADED-}" ]]; then
        _wissetty_theme_update
        if [[ "${WISSETTY_PROMPT_LAYOUT-}" != off && "${bleopt_prompt_rps1-}" != *'${_WISSETTY_STATUS-}'* ]]; then
            bleopt prompt_rps1='${_WISSETTY_STATUS-}'"${bleopt_prompt_rps1:+ $bleopt_prompt_rps1}"
        fi
    fi
    if [[ -n "$_WISSETTY_PREFILL" ]]; then
        ble-edit/content/reset-and-check-dirty "$_WISSETTY_PREFILL"
        _ble_edit_ind=${#_WISSETTY_PREFILL}
        _WISSETTY_PREFILL=""
    fi
    if [[ "$_WISSETTY_TERM" == "true" ]]; then
        _wissetty_osc133_emit "A"
    fi
    return "$last_status"
}

# Opens a picker if one fits the text before the cursor
_wissetty_blesh_tab() {
    _WISSETTY_LEFT="${_ble_edit_str:0:_ble_edit_ind}"
    _wissetty_has_picker || return 1
    ble/widget/.EDIT_COMMAND _wissetty_blesh_pick
    return 0
}

_wissetty_blesh_pick() {
    _wissetty_blesh_change_line _wissetty_complete
}

_wissetty_blesh_paste_image() {
    _wissetty_blesh_change_line _wissetty_paste_image
}

# Calls $1, which changes the text before the cursor. Runs with the terminal in
# its normal state. Unlike Bash 4.4, ble.sh always counts the cursor position in
# characters.
_wissetty_blesh_change_line() {
    _WISSETTY_LEFT="${READLINE_LINE:0:READLINE_POINT}"
    _WISSETTY_RIGHT="${READLINE_LINE:READLINE_POINT}"
    "$1"
    READLINE_LINE="$_WISSETTY_LEFT$_WISSETTY_RIGHT"
    READLINE_POINT=${#_WISSETTY_LEFT}
}

# Wraps dropped file paths in @[] and shows a placeholder for a long text after a
# paste on a line for wissetty.
# $1 names the calling functions, because other input is inserted in the same way.
# $2 is the text that was before the cursor.
_wissetty_blesh_format() {
    local left="${_ble_edit_str:0:_ble_edit_ind}" right="${_ble_edit_str:_ble_edit_ind}" text
    [[ "$1" == *bracketed-paste.proc* && "$_ble_edit_str" == :* && "$left" == "$2"?* ]] || return 0
    text="${left#"$2"}"
    _wissetty_format_paste "$2" "$text" "$right"
    if [[ "$_WISSETTY_FORMATTED" != "$text" ]]; then
        ble-edit/content/reset-and-check-dirty "$2$_WISSETTY_FORMATTED$right"
        _ble_edit_ind=$((${#2} + ${#_WISSETTY_FORMATTED}))
    fi
}

_WISSETTY_BLESH_COMMAND=""
_WISSETTY_BLESH_KEYMAPS=""
_WISSETTY_BLESH_LAST_STATUS=""
