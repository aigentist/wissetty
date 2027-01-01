# Keep the built-in API format of a provider that an entry overrides

## Objective

Issue #427: an entry in `[[providers]]` with the ID of a built-in provider removes the built-in `response_type` when the entry does not set it, and every prompt fails with "Provider response type not configured". Users who override the address or the models of a built-in provider must keep its API format.

## Out of Scope

- `models`: the built-in list is not kept, as `docs/providers.md:155` says. A new address usually has other models.
- `api_key_vars` and `custom_headers`: they still have to be set in the entry, see Decisions.
- `url_param_vars` and `auth_methods`, which are appended and never lost, and `provider_type`, which is `llm` for every entry.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. In `crates/forge_repo/src/provider/provider_repo.rs`, add a merge function next to `overwrite` (line 129) that replaces an optional value only when the new one is set. Use it for `response_type` of `ProviderConfig` (line 74). It applies to `provider.json` and to the configuration file, because both use the same merge.
  - Tests in the same file: an override without `response_type` keeps the built-in value, and one with it replaces the value. The first also shows that `models`, `api_key_vars` and `custom_headers` are not kept.
- [ ] 2. Correct the documentation of `ProviderEntry` (`crates/forge_config/src/config.rs:79`), which promises an override "field-by-field": `response_type` is kept, `models`, `api_key_var` and `custom_headers` are not. Generate `wissetty.schema.json` again with the test in `crates/forge_config/tests/schema.rs`. Say the same in `docs/providers.md` (the field table in "Configure custom endpoints").
- [ ] 3. Try the build of this branch with the override from the issue, without `response_type`, against a model on vLLM. Record the result in the pull request.

## Verification Criteria

- The configuration from the issue answers a prompt.
- An override that sets `response_type` behaves as before.
- All checks of `run-quality-check` pass.

## Decisions

- The issue proposes to keep `api_key_vars` and `custom_headers` too. Rejected: an entry usually changes the address, and the import from the environment would then store the key of the original provider for the new address. Headers with a secret from `provider.json` would also go to the new address. Entries without a key, which are imported with an empty one today, would no longer be imported. The expected behaviour of the issue needs only `response_type`.

## Potential Risks and Mitigations

1. **An entry changes the address to a service with another API format and does not set `response_type`.** The built-in format is then used and the service reports an error.
   Mitigation: such an entry fails today too; the documentation says that the built-in format is kept.
