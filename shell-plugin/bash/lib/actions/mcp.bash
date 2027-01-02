#!/usr/bin/env bash

# MCP server action handlers

# Runs an `mcp` command on a server picked from a list. The remaining arguments
# go to the picker.
_wissetty_mcp_with_server() {
    local action="$1" query="$2" name
    shift 2
    name="$(_wissetty_select_with_query "$query" mcp "$@")"
    if [[ -n "$name" ]]; then
        _wissetty_exec_interactive mcp "$action" -- "$name"
    fi
}

# Action handler: List the MCP servers
_wissetty_action_mcp() {
    _wissetty_exec_interactive mcp list
}

# Action handler: Show the settings and the error of an MCP server
_wissetty_action_mcp_show() {
    _wissetty_mcp_with_server show "$1"
}

# Action handler: Sign in to an MCP server
_wissetty_action_mcp_login() {
    _wissetty_mcp_with_server login "$1" --remote
}

# Action handler: Remove the credentials of an MCP server
_wissetty_action_mcp_logout() {
    _wissetty_mcp_with_server logout "$1" --remote
}

# Action handler: Read the MCP servers and tools again
_wissetty_action_mcp_reload() {
    # The reload only drops the stored tools, the list loads them
    _wissetty_exec_interactive mcp reload && _wissetty_exec_interactive mcp list
}

# Action handler: Open a file with MCP servers in an editor
_wissetty_action_mcp_edit() {
    _wissetty_exec_interactive mcp edit
}

# Action handler: Turn the MCP servers of the user on or off
_wissetty_action_mcp_toggle() {
    _wissetty_exec_interactive mcp toggle
}
