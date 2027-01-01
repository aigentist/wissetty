Launch a new agent to handle complex, multi-step tasks autonomously. 

The {{tool_names.task}} tool launches specialized agents (subprocesses) that autonomously handle complex tasks. Each agent type has specific capabilities and tools available to it.

Available agent types and the tools they have access to:
{{#each agents}}
- **{{id}}**{{#if description}}: {{description}}{{/if}}{{#if tools}}
  - Tools: {{#each tools}}{{this}}{{#unless @last}}, {{/unless}}{{/each}}{{/if}}
{{/each}}

When using the {{tool_names.task}} tool, you must specify a agent_id parameter to select which agent type to use.

When NOT to use the {{tool_names.task}} tool:
- If you want to read a specific file path, use the {{tool_names.read}} or {{tool_names.fs_search}} tool instead of the {{tool_names.task}} tool, to find the match more quickly
- If you are searching for a specific class definition like "class Foo", use the {{tool_names.fs_search}} tool instead, to find the match more quickly
- If you are searching for code within a specific file or set of 2-3 files, use the {{tool_names.read}} tool instead of the {{tool_names.task}} tool, to find the match more quickly
- Other tasks that are not related to the agent descriptions above

{{#if config.forkSubagent}}
Choosing `context` (decide this before you write the task):
- "fork": the task continues this conversation. The agent is a copy of you and already knows everything that was read, found, decided and discussed here. Use it to carry out a part of an agreed plan, to follow up on a finding, or whenever the task depends on decisions made here. Write only what to do. Do not repeat the background.
- "fresh" (default): the task stands on its own. The agent knows only the text of the task. Use it for searches, research, lookups and other independent work, and for a review that should not be influenced by this conversation.
- If you would have to retell decisions, findings or file contents from this conversation in the task, use "fork" instead of retelling them. A retelling costs time and loses details.
- A fork needs your own agent_id and no `session_id`. A fork cannot start another fork, and it cannot be resumed when it is done.
{{/if}}

Usage notes:
- `tasks` is a list of plain strings, not of objects. Each string starts one agent and holds its complete instructions, beginning with a short summary (3-5 words) of what the agent will do
- Launch multiple agents concurrently whenever possible, to maximize performance; to do that, use a single message with multiple tool uses
- When the agent is done, it will return a single message back to you. The result returned by the agent is not visible to the user. To show the user the result, you should send a text message back to the user with a concise summary of the result.
{{#if config.forkSubagent}}
- An agent that was started with `context` "fresh" can be resumed using the \`session_id\` parameter by passing the ID from a previous result. When resumed, the agent continues with its full previous context preserved. When NOT resuming, it needs a detailed task description with all necessary context.
- When the agent is done, it will return a single message back to you. For a "fresh" agent it ends with its `session_id`.
{{else}}
- Agents can be resumed using the \`session_id\` parameter by passing the ID from a previous result. When resumed, the agent continues with its full previous context preserved. When NOT resuming, each invocation starts fresh and you should provide a detailed task description with all necessary context.
- When the agent is done, it will return a single message back to you. It ends with its `session_id`.
{{/if}}
- Send a follow-up question or a correction to the agent that did the work, with its `session_id`, instead of starting a new one. It still knows the topic, so it is faster and cheaper. It can resume the agents that it started itself in the same way, so address those through it.
- Give a session only one task at a time, and wait for its result before you send the next one.
- When some of several `tasks` fail, you get the results of the others and a `task_failed` with the cause for each failed one. Repeat only the failed tasks, if at all.
- Provide clear, detailed prompts so the agent can work autonomously and return exactly the information you need.
- The agent's outputs should generally be trusted
- Clearly tell the agent whether you expect it to write code or just to do research (search, file reads, web fetches, etc.), since it is not aware of the user's intent
- If the agent description mentions that it should be used proactively, then you should try your best to use it without the user having to ask for it first. Use your judgement.
- If the user specifies that they want you to run agents "in parallel", you MUST send a single message with multiple {{tool_names.task}} tool use content blocks. For example, if you need to launch both a build-validator agent and a test-runner agent in parallel, send a single message with both tool calls.

Example usage:

<example_agent_descriptions>
"test-runner": use this agent after you are done writing code to run tests
"greeting-responder": use this agent when to respond to user greetings with a friendly joke
</example_agent_description>

<example>
user: "Please write a function that checks if a number is prime"
assistant: Sure let me write a function that checks if a number is prime
assistant: First let me use the {{tool_names.write}} tool to write a function that checks if a number is prime
assistant: I'm going to use the {{tool_names.write}} tool to write the following code:
<code>
function isPrime(n) {
  if (n <= 1) return false
  for (let i = 2; i * i <= n; i++) {
    if (n % i === 0) return false
  }
  return true
}
</code>
<commentary>
Since a significant piece of code was written and the task was completed, now use the test-runner agent to run the tests
</commentary>
assistant: Now let me use the test-runner agent to run the tests
assistant: Uses the {{tool_names.task}} tool to launch the test-runner agent
</example>

<example>
user: "Hello"
<commentary>
Since the user is greeting, use the greeting-responder agent to respond with a friendly joke
</commentary>
assistant: "I'm going to use the {{tool_names.task}} tool to launch the greeting-responder agent"
</example>