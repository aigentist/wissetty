# Providers and models

Wissetty talks directly to the provider you choose. You need your own account or API key there, or a model server that you run yourself.

## Supported providers

| Provider | ID | What the login asks for |
| --- | --- | --- |
| AdaL | `adal` | API key |
| Alibaba Cloud Coding Plan | `alibaba_coding` | API key, base URL |
| Alibaba Cloud Token Plan | `alibaba_token_plan` | API key |
| Amazon Bedrock | `bedrock` | API key or AWS profile, region |
| Ambient | `ambient` | API key |
| Anthropic | `anthropic` | API key |
| Azure OpenAI | `azure` | API key, resource, deployment, API version |
| Cerebras | `cerebras` | API key |
| Claude Code | `claude_code` | Claude account in the browser |
| Codex | `codex` | ChatGPT account in the browser or with a device code |
| DeepSeek | `deepseek` | API key |
| Fireworks AI | `fireworks-ai` | API key |
| Fireworks AI Fire Pass | `fireworks-ai-firepass` | API key |
| GitHub Copilot | `github_copilot` | GitHub account with a device code |
| Google AI Studio | `google_ai_studio` | API key |
| Google Vertex AI, Claude models | `vertex_ai_anthropic` | Google Cloud login, project, location |
| Google Vertex AI, Gemini models | `vertex_ai` | Google Cloud login or token, project, location |
| IO Intelligence | `io_intelligence` | API key |
| Kimi coding plan | `kimi_coding` | API key |
| Meta | `meta` | API key |
| MiniMax | `minimax` | API key, host |
| Modal | `modal` | API key |
| Moonshot AI | `moonshot` | API key |
| Neuralwatt | `neuralwatt` | API key |
| Novita AI | `novita` | API key |
| NVIDIA | `nvidia` | API key |
| OpenAI | `openai` | API key |
| OpenCode Go | `opencode_go` | API key |
| OpenCode Zen | `opencode_zen` | API key |
| OpenRouter | `open_router` | API key |
| OrcaRouter | `orca_router` | API key |
| Requesty | `requesty` | API key |
| Vivgrid | `vivgrid` | API key |
| xAI | `xai` | API key |
| Xiaomi MiMo | `xiaomi_mimo` | API key, cluster |
| Z.ai | `zai` | API key |
| Z.ai coding plan | `zai_coding` | API key |
| Zhipu BigModel | `big_model` | API key |

Servers that run on your own computer or network ask for the scheme, host and port, and the API key is optional:

| Local server | ID |
| --- | --- |
| Jan | `jan_ai` |
| llama.cpp | `llama_cpp` |
| LM Studio | `lm_studio` |
| Ollama | `ollama` |
| vLLM | `vllm` |

Your provider is not here? Most services with an OpenAI-compatible or Anthropic-compatible API work as a [custom endpoint](#configure-custom-endpoints).

## Sign in and out

```bash
wissetty provider login             # choose a provider from a list
wissetty provider login anthropic   # or name it by its ID
wissetty provider list              # all providers and which ones are configured
wissetty provider logout
```

Use `/login` in the interactive mode and `:login` in ZSH, Bash or PowerShell. Credentials are saved in `.credentials.json` in the data directory, readable only by you. They are not encrypted. After the first login and choice of a model, Wissetty asks once about [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules).

Depending on the provider, the login asks for an API key, opens a page in your browser or shows a code to enter there.

If the browser does not open, for example over SSH, open the address shown in the terminal on your own computer. When the login asks for an authorization code, the address stays visible above the input.

**Google Vertex AI.** Choose Google ADC as the login method and enter the project ID and location. Create the credentials first with the Google Cloud CLI:

```bash
gcloud auth application-default login
```

**Amazon Bedrock.** Enter the AWS region (default `us-east-1`) and either a Bedrock API key or the name of an AWS profile from your AWS configuration, including SSO profiles. For an SSO profile, run `aws sso login --profile <name>` first.

**Azure OpenAI.** Enter the resource name, the deployment name and the API version.

**Local servers.** Enter `http` or `https`, the host and the port. Leave the API key empty if the server does not need one.

## Choose a provider and model

```bash
wissetty list model
wissetty config set model anthropic <model-id>
wissetty config get model
```

`/model` in the interactive mode sets the same default. In ZSH, Bash and PowerShell, `:model` changes only the current session and `:config-model` the default.

`wissetty list model` shows the models of every provider you are signed in to. The lists come from the providers each time. Only when a provider answers slowly is a remembered list used, and if one provider fails, the others are still listed.

You can use other models for commit messages and command suggestions, for example a cheaper one:

```bash
wissetty config set commit <provider> <model-id>
wissetty config set suggest <provider> <model-id>
```

The reasoning effort applies to all agents. Values are `none`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max`; not every model accepts all of them:

```bash
wissetty config set reasoning-effort high
```

With vLLM, Ollama, llama.cpp and Jan only `none` has an effect. With the other levels, the model uses its own default. LM Studio receives every level. vLLM needs version 0.18 or newer for `none`, and gpt-oss on vLLM cannot turn thinking off.

Z.AI can only turn thinking on or off: `none` turns it off, the other levels have no effect. GLM-5.3 and GLM-5.4 always think, so `none` has no effect for them.

Some providers let a model think by default, so Wissetty tells them when you choose `none`:

| Provider | Models that are told |
| --- | --- |
| DeepSeek | all |
| OpenCode Go | DeepSeek V4 Flash |
| Requesty | models whose entry in the model list of Requesty names the effort `none`, except Claude |
| GitHub Copilot | models for which GitHub lists the effort `none` |
| NVIDIA | Nemotron 3 Ultra, Nemotron 3.5 Super VL, Nemotron 3.5 Bolt, Nemotron 3.5 Lightning, Nemotron 3 Nano Omni, Laguna XS 2.1 and Qwen4 35B A3B |

Other models of these providers get no reasoning setting with `none`, so their own default applies and they may still think:

- **OpenCode Go:** it is not confirmed that DeepSeek V4 Pro accepts `none` there.
- **Requesty:** the name of a routing policy does not show which model answers, and for Claude `none` would turn thinking on with a small budget.
- **Requesty and GitHub Copilot:** a model that does not list `none` can refuse the request or use another effort.
- **NVIDIA:** the other models have no documented switch, or always think, such as Step 5 Preview.

An [agent](customization.md#define-an-agent) can have its own provider and model.

## Configure custom endpoints

For a service with an OpenAI-compatible or Anthropic-compatible API, sign in to one of these and enter the base URL:

| Provider ID | API |
| --- | --- |
| `openai_compatible` | OpenAI Chat Completions, for example `https://api.groq.com/openai/v1` |
| `openai_responses_compatible` | OpenAI Responses |
| `anthropic_compatible` | Anthropic Messages |

To keep several such services side by side, define each as a provider in the [configuration file](configuration.md#find-your-configuration):

```toml
[[providers]]
id = "groq"
url = "https://api.groq.com/openai/v1/chat/completions"
models = "https://api.groq.com/openai/v1/models"
response_type = "OpenAI"
api_key_var = "GROQ_API_KEY"
```

Then run `wissetty provider login groq`.

| Field | Meaning |
| --- | --- |
| `id` | Name of the provider. The ID of a built-in provider overrides that provider. Of the fields `models`, `response_type`, `api_key_var` and `custom_headers`, only `response_type` is then kept when you leave it out. |
| `url` | Address for requests. `{{NAME}}` is replaced by a value from `url_param_vars`. |
| `models` | Address of the model list, or the list itself: `[{ id = "my-model", context_length = 32000 }]`. Set it also when you override a built-in provider. |
| `response_type` | API format: `OpenAI`, `OpenAIResponses`, `Anthropic`, `Bedrock`, `Google` or `OpenCode`. Set it for a new provider, and when you override a built-in one with an address that uses another format. |
| `api_key_var` | Name of the API key variable. It is read only by the one-time import described below. |
| `url_param_vars` | Values the login asks for: `[{ name = "REGION", options = ["eu", "us"] }]` |
| `custom_headers` | [Extra HTTP headers](#extra-http-headers): `{ "X-Team" = "docs" }` |
| `auth_methods` | `["api_key"]` (default) or `["google_adc"]` |

If you override `vertex_ai` with `response_type = "OpenAI"`, set `models` to a list of models or to the address of a compatible model list. Wissetty no longer adds a list of its own in this case, and a list that you had already set, which used to be ignored, now takes effect.

In a list of models, `input_modalities = ["text"]` or `["text", "image"]` says whether a model accepts [images](tools.md#read).

An existing `provider.json` in the data directory is read too. Entries in the configuration file win.

### Extra HTTP headers

`custom_headers` are sent with every request to a provider with the `response_type` `OpenAI` or `Anthropic`. They win over the headers that Wissetty sets itself, such as `User-Agent`, `X-Title` and `HTTP-Referer`. With `Anthropic`:

- The values of `anthropic-beta` are added to the ones that Wissetty needs.
- An own `Authorization` or `x-api-key` header is sent instead of the credential from the login.

The log shows `[REDACTED]` instead of the value if the name of the header contains `auth`, `key`, `token`, `secret`, `password`, `credential` or `cookie`. Use such a name for a header with a secret. The value itself is stored in the configuration file as plain text.

## Legacy provider environment variables

Earlier versions of ForgeCode read API keys from variables such as `OPENAI_API_KEY`. Wissetty does this only once: if there is no `.credentials.json` yet, it imports the keys of all providers whose variables are set, in the shell or in a [`.env` file](configuration.md#environment-variables-and-env). After that it ignores the variables. To change a key, sign in again.

If `OPENAI_URL` is set, `OPENAI_API_KEY` is imported for the OpenAI-compatible providers instead of `openai`. `ANTHROPIC_URL` works the same way for `anthropic_compatible`.

For most providers with an API key the variable is the ID in capitals with `_` for `-` and `_API_KEY` at the end, such as `DEEPSEEK_API_KEY` for `deepseek`. The others:

| Provider ID | Variable for the key |
| --- | --- |
| `google_ai_studio` | `GEMINI_API_KEY` |
| `kimi_coding` | `KIMI_API_KEY` |
| `open_router` | `OPENROUTER_API_KEY` |
| `opencode_go` | `OPENCODE_API_KEY` |
| `orca_router` | `ORCAROUTER_API_KEY` |
| `vertex_ai`, `vertex_ai_anthropic` | `VERTEX_AI_AUTH_TOKEN` |
| `vivgrid` | `VIVGRID_KEY` |

These providers are imported only if the variables for their address are set too:

| Provider ID | Variables |
| --- | --- |
| `alibaba_coding` | `ANTHROPIC_COMPACT_URL` |
| `azure` | `AZURE_RESOURCE_NAME`, `AZURE_DEPLOYMENT_NAME`, `AZURE_API_VERSION` |
| `minimax` | `HOSTNAME` |
| `vertex_ai`, `vertex_ai_anthropic` | `PROJECT_ID`, `LOCATION` |
| `xiaomi_mimo` | `CLUSTER` |
| `jan_ai`, `llama_cpp`, `lm_studio`, `ollama`, `vllm` | `<ID>_HOST` and `<ID>_PORT`, for example `OLLAMA_HOST`. `<ID>_SSL_SCHEME` is `http` if it is not set. `VLLM_PORT` is optional. |

## Diagnose authentication and model errors

- **`Provider … is not available`:** you are not signed in to the provider of your default model, or it no longer exists. Sign in, or choose another model.
- **`No default provider and model configured.`:** run `wissetty config set model <provider> <model-id>`.
- **401 or 403 from the provider:** the key is wrong, expired or has no access to the model. Run `wissetty provider login <provider>` again.
- **The provider does not know the model:** providers switch old models off. Wissetty usually takes a model off its list shortly before that day, and one that you have already configured works until then. Choose another one from `wissetty list model`.
- **A new model is missing from the list:** the provider probably answered slowly and Wissetty showed the remembered list. Run `wissetty list model` again.
- **A local server does not answer:** check the scheme, host and port with `wissetty provider list`.

Wissetty repeats requests that fail with a temporary error such as 429 or 503. The [`[retry]` settings](configuration.md#toml-and-schema) control this. More help is in [Troubleshooting](troubleshooting.md#provider-and-model-failures).
