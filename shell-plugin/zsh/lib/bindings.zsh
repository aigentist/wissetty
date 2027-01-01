#!/usr/bin/env zsh

# Key bindings and widget registration for wissetty plugin

# Register ZLE widgets
zle -N forge-accept-line
zle -N forge-completion
zle -N forge-colon-prefix
zle -N forge-edit-line
zle -N forge-paste-image

# zsh-autosuggestions clears its grey suggestion only for the widgets in this
# list. Without the entry the suggestion stays on the screen after Enter. The list
# exists only when zsh-autosuggestions is loaded before this plugin. It must not be
# created here, because zsh-autosuggestions would then skip its default entries.
if (( ${+ZSH_AUTOSUGGEST_CLEAR_WIDGETS} )) &&
    (( ! ${ZSH_AUTOSUGGEST_CLEAR_WIDGETS[(Ie)forge-accept-line]} )); then
    ZSH_AUTOSUGGEST_CLEAR_WIDGETS+=(forge-accept-line)
fi

# Custom bracketed-paste handler that wraps dropped file paths in @[] syntax,
# shows a placeholder for a long text and fixes syntax highlighting after paste.
#
# Both are delegated to `wissetty zsh format` (Rust) so that all parsing logic
# and the limits live in one well-tested place.
function forge-bracketed-paste() {
    local left="$LBUFFER" pasted formatted number
    local -a placeholder

    # Call the built-in bracketed-paste widget first
    zle .$WIDGET "$@"
    
    # Only auto-wrap when the line is a wissetty command (starts with ':').
    # This avoids mangling paths pasted into normal shell commands like
    # 'vim /some/path' or 'cat /some/path'.
    # Only the pasted text is sent, because a long one keeps its paths.
    if [[ "$BUFFER" == :* && "$LBUFFER" == "$left"?* ]]; then
        pasted="${LBUFFER#"$left"}"
        number=$(( ${#_WISSETTY_PASTES} + 1 ))
        # A placeholder at the start of the line would hide the ":"
        [[ -z "$left" ]] || placeholder=(--placeholder=$number)
        formatted="$("$_WISSETTY_BIN" zsh format "${placeholder[@]}" --buffer="$pasted" 2>/dev/null </dev/null)"
        if [[ -n "$left" && "$formatted" != "$pasted" && "$formatted" == "$_WISSETTY_PASTE_START$number,"* ]]; then
            _WISSETTY_PASTES+=("$formatted")
            _WISSETTY_PASTE_TEXTS+=("$pasted")
            # Without a space, ":", ":." or ":command" would become another word
            [[ "$left" =~ "^:([a-zA-Z][a-zA-Z0-9_-]*|\\.)?$" ]] && left+=" "
            LBUFFER="$left$formatted"
        # A paste directly after other text, such as "@[", is a part of that word
        elif [[ -n "$formatted" && ( -z "$left" || "$left" == *[[:space:]\]] ) ]]; then
            # The substitution drops line breaks at the end
            [[ -z "$RBUFFER" ]] || formatted+="${pasted##*[^$'\n']}"
            LBUFFER="$left$formatted"
        fi
    fi
    
    # Draw the prompt and the pasted text again, which also refreshes the syntax
    # highlighting. A `zle redisplay` before it would erase the lines above a
    # prompt with several lines.
    zle reset-prompt
}

# Sets REPLY to the text $1 with the pasted texts instead of their placeholders.
# Goes from left to right, so a placeholder inside a pasted text stays as it is.
function _forge_expand_pastes() {
    local rest="$1" first
    local -i index found
    REPLY=""
    while true; do
        first="$rest" found=0
        for (( index = 1; index <= ${#_WISSETTY_PASTES}; index++ )); do
            [[ "$first" == *"${_WISSETTY_PASTES[index]}"* ]] || continue
            first="${first%%"${_WISSETTY_PASTES[index]}"*}"
            found=$index
        done
        (( found )) || break
        REPLY+="$first${_WISSETTY_PASTE_TEXTS[found]}"
        rest="${rest#"$first${_WISSETTY_PASTES[found]}"}"
    done
    REPLY+="$rest"
}

# Puts ": " before the typed text, so that it is sent as a prompt. A line that
# already starts with ":" stays as it is.
function forge-colon-prefix() {
    [[ "$BUFFER" == :* ]] && return 0
    BUFFER=": $BUFFER"
    CURSOR=${#BUFFER}
}

# Opens the typed text in the editor. A ":command" or ":." before it is kept out
# of the editor and put back afterwards. The line is restored if the editor fails.
function forge-edit-line() {
    local original_buffer="$BUFFER" original_cursor=$CURSOR
    local input_text="$BUFFER" prefix=":" REPLY
    local match mbegin mend

    if [[ "$BUFFER" =~ "^(:([a-zA-Z][a-zA-Z0-9_-]*|\\.))( (.*))?$" ]]; then
        prefix="${match[1]}"
        input_text="${match[4]}"
        # With ":edit" in front, Enter would open the editor again
        [[ "$prefix" == (:edit|:ed) ]] && prefix=":"
    elif [[ "$BUFFER" == :* ]]; then
        input_text="${${BUFFER#:}# }"
    fi

    _forge_osc133_emit "B"
    _forge_osc133_emit "C"
    _forge_begin_output
    _forge_expand_pastes "$input_text"
    _forge_action_editor "$REPLY" "$prefix"
    local action_status=$?
    _forge_osc133_emit "D;$action_status"
    _forge_osc133_emit "A"

    if (( action_status != 0 )); then
        BUFFER="$original_buffer"
        CURSOR=$original_cursor
    fi
    return $action_status
}

# Attaches the image of the clipboard at the cursor. The output is its @[path], or
# a message, or nothing while the experiment is off.
function forge-paste-image() {
    local text="$("$_WISSETTY_BIN" zsh paste-image 2>/dev/null </dev/null)"
    if [[ "$text" == '@['* ]]; then
        LBUFFER+="$text"
        # Removes the message of an earlier try
        zle -M ""
    elif [[ -n "$text" ]]; then
        zle -M -- "$text"
    fi
}

# Widget that Tab started before this plugin was loaded, for example fzf-tab
typeset -g _WISSETTY_TAB_WIDGET

# Remembers the widget on Tab. Only the first one counts: later the key belongs to
# forge-completion, or to a widget that calls it, and both would start a loop.
function _forge_capture_tab_widget() {
    [[ -n "$_WISSETTY_TAB_WIDGET" ]] && return 0

    # bindkey prints: "^I" <widget>
    local binding="$(bindkey '^I')"
    local widget="${binding#* }"
    [[ "$widget" == (forge-completion|undefined-key) ]] && return 0

    # A key can also be bound to a text, which is not a widget
    if (( ${+widgets[$widget]} )); then
        _WISSETTY_TAB_WIDGET="$widget"
    fi
    return 0
}

# Re-applied after zsh-vi-mode's `zvm_init` precmd hook, which rebuilds the
# main/viins/vicmd keymaps and otherwise silently clobbers these bindings.
function _forge_apply_keybindings() {
    _forge_capture_tab_widget
    zle -N bracketed-paste forge-bracketed-paste
    bindkey '^M' forge-accept-line
    bindkey '^J' forge-accept-line
    bindkey '^I' forge-completion

    # Alt+: needs Shift on most keyboards, so Alt+; works too
    local keymap
    for keymap in main vicmd; do
        bindkey -M "$keymap" '^[:' forge-colon-prefix
        bindkey -M "$keymap" '^[;' forge-colon-prefix
        bindkey -M "$keymap" '^[e' forge-edit-line
        # An experiment does not take the key from the user
        if [[ "$(bindkey -M "$keymap" '^[v')" == *' undefined-key' ]]; then
            bindkey -M "$keymap" '^[v' forge-paste-image
        fi
    done
}

_forge_apply_keybindings

# Harmless no-op when zsh-vi-mode (jeffreytse/zsh-vi-mode) isn't loaded.
typeset -ga zvm_after_init_commands
zvm_after_init_commands+=('_forge_apply_keybindings')
