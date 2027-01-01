# Keep the built-in provider fields that an override does not set

## Objective

Issue #427: an entry in `[[providers]]` with the ID of a built-in provider removes the built-in `response_type` when the entry does not set it, and every prompt fails with "Provider response type not configured". Users who override only the address or the models of a built-in provider must keep its other settings.

## Out of Scope

- `models`: the built-in list is not kept, as `docs/providers.md:155` says. A new address usually has other models.
- `url_param_vars` and `auth_methods`, which are appended and never lost, and `provider_type`, which is `llm` for every entry.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. In `crates/forge_repo/src/provider/provider_repo.rs`, add a merge function next to `overwrite` (line 129) that replaces an optional value only when the new one is set. Use it for `response_type`, `api_key_vars` and `custom_headers` of `ProviderConfig` (line 74). It applies to `provider.json` and to the configuration file, because both use the same merge.
  - Tests in the same file: an override without these fields keeps the built-in values and has no `models`; an override with them replaces the values.
- [ ] 2. Describe the behaviour in the documentation of `ProviderEntry` (`crates/forge_config/src/config.rs:79`) and generate `wissetty.schema.json` again. Add to `docs/providers.md` (the field table in "Configure custom endpoints") which fields are kept.
- [ ] 3. Try the build of this branch with the override from the issue, without `response_type`, against a model on vLLM. Record the result in the pull request.

## Verification Criteria

- The configuration from the issue answers a prompt.
- An override that sets the three fields behaves as before.
- All checks of `run-quality-check` pass.

## Decisions

- An entry can remove the built-in headers with an empty `custom_headers`, so no new setting is needed.

## Potential Risks and Mitigations

1. **The one-time import from environment variables reads the built-in API key variable for an overridden provider.** Until now such an entry got an empty key. Now the key is imported when the variable is set, and without the variable nothing is imported, as for the provider without an override.
   Mitigation: none needed; the documentation names `api_key_var` as kept. An own variable can still be set.
