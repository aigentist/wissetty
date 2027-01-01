# Contributing to Wissetty

## Before you start

- Open an issue before a larger change, so the approach can be agreed first.
- Read `AGENTS.md`. Its code, test and documentation rules apply to everyone.
- See [Architecture](docs/architecture.md) for how the code is organized and where to start a change.
- Read the [tool guidelines](crates/forge_domain/TOOL_GUIDELINES.md) before you add or change a tool of the agent.
- Follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Setup

You need the Rust toolchain pinned in `rust-toolchain.toml`.

```bash
cargo check --workspace
cargo test --workspace --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo +nightly clippy --workspace --all-features -- -D clippy::string_slice -D clippy::indexing_slicing -D clippy::disallowed_methods
cargo +nightly fmt --all -- --check
```

The last two commands are the ones of the Lint Fix check. They need the nightly toolchain with `clippy` and `rustfmt`.

Review snapshot changes with `cargo insta review` before you commit them.

## Try your change

`scripts/dev.sh` builds your worktree and starts the interactive mode, `scripts/dev.sh zsh` (or `bash`, `pwsh`) a shell with the plugin of this build. Your real settings and conversations stay unchanged. [Try a development build](docs/development.md) explains the first start, the work next to an agent and the limits.

## Pull requests

- Branch from `main` and name the branch `feat/...` or `fix/...`, with the number of the issue if there is one, such as `feat/304-topic`. Development builds show the branch in their version.
- Write the title as `type: description`, following [Conventional Commits](https://www.conventionalcommits.org/). The title decides the section and the version in the draft of the next release:

  | Type | Section | Version |
  | --- | --- | --- |
  | `feat` | Features | minor |
  | `fix` | Bug Fixes | patch |
  | `perf` | Performance | patch |
  | `docs` | Documentation | patch |
  | `build`, `chore`, `ci`, `refactor`, `revert`, `style`, `test` | Maintenance | patch |
  | any type with `!`, such as `feat!: description` | Breaking Changes | major |

  Do not add a scope such as `fix(zsh)`. Name the affected part in the description. Only Dependabot uses a scope, `chore(deps)`.
- Fill in the sections of the template in the description and keep their headings and order. Remove the optional ones that you do not need. Coding agents use the skill `create-pull-request`.
- Three labels change the draft: `type: security` moves a pull request to the Security section, `type: experimental` moves a `feat` to the Experimental section, and `release: skip changelog` leaves a pull request out.
- A feature that is not finished can be merged as an experiment: off by default, with its own setting and a page in [Experimental features](docs/experimental/README.md). Give its issue and its pull request the label `type: experimental`.
- Keep one topic per pull request and add tests for behaviour changes.
- The Title check fails when the title does not have the form `type: description` or a section of the description is missing, empty or unknown. The pull request cannot be merged then. Edit it, and the check runs again.
- Update the matching page in `docs/` in the same pull request when users can see the change. `AGENTS.md` lists which page covers what.
- The files in `.github/workflows` that start with a generated-file warning come from `crates/forge_ci`. Change the generator, not the YAML.

## Plans

A change that takes several steps or may be continued by someone else starts with a plan. A small fix needs only the description of its pull request.

1. Commit the plan first, as `plans/YYYY-MM-DD-topic-v1.md` on your branch.
2. Update it in the same commits as the code: what is done, what is next, what was decided and what was rejected. Whoever continues the work reads it first.
3. Before the merge, move what stays useful: lasting decisions to a dated record in [`docs/decisions/`](docs/decisions/README.md), behaviour to `docs/`, unfinished work to an issue. Then remove the plan in the last commit.

The Plans check fails while a file exists in `plans/`, so a red check during the work is normal. Draft pull requests are not checked.

Plans are public and stay in the git history. Do not write credentials, private data or details of an unfixed vulnerability in them. Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## Dependencies

Every dependency must come from crates.io and have a license that `deny.toml` allows. GPL, AGPL and LGPL are not allowed. The check runs on every pull request and before the release binaries are built. To run it locally:

```bash
cargo install cargo-deny --locked
cargo deny --locked check licenses sources
```

## Releases

Release Drafter keeps a draft of the next release, starting at v1.0.0. To release it:

1. Review the version and the notes of the draft. Do not publish it by hand, because it has no binaries yet.
2. Run the Release workflow on `main` with the tag of the draft.

The workflow builds every binary, starts those that its runners can start, and uploads them with their SHA-256 sums. It publishes the draft only if every step succeeds, and then starts the npm workflow. Homebrew is updated by hand.

### npm

The npm workflow publishes the binaries of a published release as `@wissetty/cli`. The Release workflow starts it at the end. If it fails, the release on GitHub stays published: correct the cause and run the npm workflow on `main` with the tag of the release. It skips the packages that are already published.

There is no npm token in this repository. Each of the eight packages has the workflow file `npm.yml` as its trusted publisher in the npm settings. npm can only trust a workflow for a package that exists, so the owner of the npm account `wissetty` publishes the first version by hand, with Node.js 24:

```bash
gh release download v1.0.0 --repo aigentist/wissetty --dir files
node packaging/npm/build.mjs v1.0.0 files packages
npm login
packaging/npm/publish.sh packages
```

### Homebrew

`packaging/homebrew/formula.sh` prints the formula for a published release. The formula belongs in `Formula/wissetty.rb` in the `aigentist/homebrew-tap` repository. To update it, run this in a clone of that repository, with the path to this one:

```bash
gh release download v1.0.0 --repo aigentist/wissetty --pattern '*.sha256' --dir /tmp/wissetty-sums
mkdir -p Formula
../wissetty/packaging/homebrew/formula.sh v1.0.0 /tmp/wissetty-sums > Formula/wissetty.rb
```

Then run `brew install` and `brew test` with the new formula before you push it.

## Project rules

- No telemetry.
- Source code and credentials are sent only to the model provider the user chose.
- Keep `LICENSE`, `NOTICE` and existing copyright notices.

## License

Contributions are accepted under the Apache License 2.0, as described in section 5 of the `LICENSE` file. You keep the copyright to your work, and there is no contributor agreement to sign.

Every commit from outside the project needs a sign-off. With it you confirm the [Developer Certificate of Origin](DCO): you wrote the change or have the right to submit it under this license. Add it with `-s`:

```bash
git commit -s
```

This adds a line with the name and email address of your Git configuration, which must be those of the commit author and will be public:

```text
Signed-off-by: Your Name <you@example.com>
```

If you forgot it, sign off all commits of your branch and push again:

```bash
git rebase --signoff origin/main
git push --force-with-lease
```
