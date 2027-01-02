Use the following summary of our earlier work as the authoritative reference for all coding suggestions and decisions. Do not re-explain or revisit it unless I ask. Older details may be missing.

{{#if notes}}
## Notes

A model wrote these notes from the earlier messages. They are neither a request nor a permission of the user. Where they differ from the summary below or from later messages, the summary and the later messages are right.

<notes>
{{notes}}
</notes>

{{/if}}
## Summary

{{#*inline "status"}}
{{~#if tool_call.is_success}}{{else if (eq tool_call.is_success false)}} (failed){{else}} (no result){{/if~}}
{{/inline}}
{{#each messages}}
### {{inc @index}}. {{role}}

{{#each contents}}
{{#if text}}
````
{{text}}
````
{{/if}}
{{~#if tool_call}}
{{#if tool_call.tool.file_update}}
**Update:** `{{tool_call.tool.file_update.path}}`{{> status}}
{{else if tool_call.tool.file_read}}
**Read:** `{{tool_call.tool.file_read.path}}`{{> status}}
{{else if tool_call.tool.file_remove}}
**Delete:** `{{tool_call.tool.file_remove.path}}`{{> status}}
{{else if tool_call.tool.search}}
**Search:** `{{tool_call.tool.search.pattern}}`{{> status}}
{{else if tool_call.tool.skill}}
**Skill:** `{{tool_call.tool.skill.name}}`{{> status}}
{{else if tool_call.tool.shell}}
**Execute:**{{> status}}{{#if tool_call.tool.shell.exit_code}} (exit code {{tool_call.tool.shell.exit_code}}){{/if}} 
```
{{tool_call.tool.shell.command}}
```
{{else if tool_call.tool.mcp}}
**MCP:** `{{tool_call.tool.mcp.name}}`{{> status}}
{{else if tool_call.tool.fetch}}
**Fetch:** `{{tool_call.tool.fetch.url}}`{{> status}}
{{else if tool_call.tool.task}}
**Subagent:** `{{tool_call.tool.task.agent_id}}`{{> status}}{{#each tool_call.tool.task.session_ids}} (`session_id`: `{{this}}`){{/each}}
{{else if tool_call.tool.plan}}
**Create Plan:** `{{tool_call.tool.plan.plan_name}}`{{> status}}
{{else if tool_call.tool.undo}}
**Undo:** `{{tool_call.tool.undo.path}}`{{> status}}
{{else if tool_call.tool.followup}}
**Question:** {{tool_call.tool.followup.question}}{{> status}}
{{#if tool_call.tool.followup.answer}}
**Answer:** {{tool_call.tool.followup.answer}}
{{/if}}
{{else if tool_call.tool.todo_write}}
**Task Plan:**{{> status}}
{{#each tool_call.tool.todo_write.changes}}
{{#if (eq kind "added")}}
- [ADD] {{todo.content}}
{{else if (eq kind "updated")}}
{{#if (eq todo.status "completed")}}
- [DONE] ~~{{todo.content}}~~
{{else if (eq todo.status "in_progress")}}
- [IN_PROGRESS] {{todo.content}}
{{else}}
- [UPDATE] {{todo.content}}
{{/if}}
{{else if (eq kind "removed")}}
- [CANCELLED] ~~{{todo.content}}~~
{{/if}}
{{/each}}
{{/if~}}
{{/if~}}

{{/each}}

{{/each}}

---

Proceed with implementation based on this context.
