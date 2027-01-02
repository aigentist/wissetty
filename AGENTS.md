# Agent Guidelines

This document contains guidelines and best practices for AI agents working with this codebase.

## Error Management

- Use `anyhow::Result` for error handling in services and repositories.
- Create domain errors using `thiserror`.
- Never implement `From` for converting domain errors, manually convert them

## Writing Tests

- All tests should be written in three discrete steps:

  ```rust,ignore
  use pretty_assertions::assert_eq; // Always use pretty assertions

  fn test_foo() {
      let setup = ...; // Instantiate a fixture or setup for the test
      let actual = ...; // Execute the fixture to create an output
      let expected = ...; // Define a hand written expected result
      assert_eq!(actual, expected); // Assert that the actual result matches the expected result
  }
  ```

- Use `pretty_assertions` for better error messages.

- Use fixtures to create test data.

- Use `assert_eq!` for equality checks.

- Use `assert!(...)` for boolean checks.

- Use unwraps in test functions and anyhow::Result in fixtures.

- Keep the boilerplate to a minimum.

- Use words like `fixture`, `actual` and `expected` in test functions.

- Fixtures should be generic and reusable.

- Test should always be written in the same file as the source code.

- Use `new`, Default and derive_setters::Setters to create `actual`, `expected` and specially `fixtures`. For example:

  **Good:**

  ```rust,ignore
  User::default().age(12).is_happy(true).name("John")
  User::new("Job").age(12).is_happy()
  User::test() // Special test constructor
  ```

  **Bad:**

  ```rust,ignore
  User {name: "John".to_string(), is_happy: true, age: 12}
  User::with_name("Job") // Bad name, should stick to User::new() or User::test()
  ```

- Use `unwrap()` unless the error information is useful. Use `expect` instead of `panic!` when error message is useful. For example:

  **Good:**

  ```rust,ignore
  users.first().expect("List should not be empty")
  ```

  **Bad:**

  ```rust,ignore
  if let Some(user) = users.first() {
      // ...
  } else {
      panic!("List should not be empty")
  }
  ```

- Prefer using `assert_eq` on full objects instead of asserting each field:

  **Good:**

  ```rust,ignore
  assert_eq!(actual, expected);
  ```

  **Bad:**

  ```rust,ignore
  assert_eq!(actual.a, expected.a);
  assert_eq!(actual.b, expected.b);
  ```

## Verification

Always verify changes by running tests and linting the codebase

1. Run the checks of the CI with the script of the skill `run-quality-check`. It changes no file and reports only the failures. While working, run a single check or crate, and run all checks at the end:

   ```
   python3 .wissetty/skills/run-quality-check/scripts/quality_check.py test -p forge_app
   python3 .wissetty/skills/run-quality-check/scripts/quality_check.py
   ```

   When a snapshot test fails, look at the difference first. Accept the new snapshot with `cargo insta test --accept` only when the change is intended.

2. **Build Guidelines**:
   - **NEVER** run `cargo build --release` unless absolutely necessary (e.g., performance testing, creating binaries for distribution)
   - For verification, use `cargo check` (fastest), `cargo insta test`, or `cargo build` (debug mode)
   - Release builds take significantly longer and are rarely needed for development verification

3. **Trials by hand** ([docs/development.md](docs/development.md)):
   - After a change that users can see, tell the developer the exact `scripts/dev.sh` command to try it, with the path of your worktree, and what to look at.
   - For your own trials use `scripts/dev.sh --data` with a temporary directory, never the real data.

## Writing Domain Types

- Use `derive_setters` to derive setters and use the `strip_option` and the `into` attributes on the struct types.

## Documentation

- Write comments only where the code does not explain itself, such as an algorithm, a workaround or a non-obvious decision. Choose names so that plain code needs no comment. The `///` rules below apply to the public interface only.
- **Always** write Rust docs (`///`) for all public methods, functions, structs, enums, and traits.
- Document parameters with `# Arguments` and errors with `# Errors` sections when applicable.
- **Do not include code examples** - docs are for LLMs, not humans. Focus on clear, concise functionality descriptions.

### User documentation

A change that users can see must update the matching page in `docs/` in the same pull request:

| Change | Page |
| --- | --- |
| CLI commands and flags | `docs/cli.md` |
| `:` commands and `shell-plugin/` | `docs/zsh.md`, `docs/bash.md`, `docs/powershell.md` |
| Config keys and `WISSETTY_*` variables | `docs/configuration.md` |
| Providers and login | `docs/providers.md` |
| Agents, skills and custom commands | `docs/customization.md` |
| MCP | `docs/mcp.md` |
| Permissions, stored data and data sent out | `docs/security-and-privacy.md` |
| Experimental features | a page for each in `docs/experimental/` |
| A new, renamed or removed page | `docs/README.md` |

- Update other pages when the change makes them wrong, for example `docs/usage.md` or `docs/troubleshooting.md`.
- Change `README.md` only when installation, the quickstart or the main features change. Keep it short and link to `docs/`.
- Write in English and check every statement against the code.
- Describe each topic on one page and link to it from the others.
- An experimental feature is off by default and has its own setting. Add it to the enum `Experiment` in `crates/forge_domain/src/experiment.rs`, otherwise `:experiments` does not show it; `docs/decisions/0027` says how an experiment ends. Describe it completely on its own page in `docs/experimental/`: what it does, how to turn it on, examples and limits. Add a row to the table in `docs/experimental/README.md`, and give its issue and pull request the label `type: experimental`. When it is no longer an experiment, move the content to the matching page in `docs/` and remove its page and row.
- Start each page with one `# ` title and use relative links between pages.
- Add changes that users notice to the notes of the next release in `docs/releases/`, if that file exists. End each point with a link to its pull request, as in the notes of earlier releases. The number is known only after you open the pull request, so add the link in a second commit. A test in `crates/forge_ci/tests/docs.rs` fails when a link is missing. The draft release on GitHub shows this file after the merge. Put experimental features there under their own heading `**Experimental (off by default)**` with a link to the page of each.

## Plans

`CONTRIBUTING.md` describes how plans are used. When you work on a branch:

- Look in `plans/` first. If the branch has a plan, continue from its `Status` section.
- For a change with several steps, commit a plan before the code. Use the `create-plan` skill. It is built into Wissetty; if your build or your tool does not have it, follow `crates/forge_repo/src/skills/create-plan/SKILL.md`.
- Update the plan in the same commit as the code. Edit the existing file instead of adding a new version.
- Keep the plan small: at most 10 tasks and 1200 words, otherwise split the change. No task, setting or mechanism that the request does not need. A rare case is one line as a known limit.
- A review of a plan follows the review rules in `create-plan`: only a blocking finding must be fixed, removing comes before adding, and after three rounds the user decides.
- Record decisions and rejected approaches when they are made, so the next agent does not repeat the work.
- Before the merge, move lasting decisions to `docs/decisions/` (its `README.md` says how to name a record), behaviour to `docs/` and unfinished work to an issue. Then remove the plan. Never remove it without moving its content.
- Never put credentials, private data or details of an unfixed vulnerability in a plan.

## Pull requests

- **Always** use the `create-pull-request` skill to open or edit a pull request, also for a small change. If your tool does not find it, follow `.wissetty/skills/create-pull-request/SKILL.md`.
- The title has the form `type: description` without a scope, and the description has the sections of `.github/PULL_REQUEST_TEMPLATE.md`. The Title check blocks the merge otherwise. The script of the skill runs the same check before you publish.
- `gh pr create` does not add the template when you pass `--body` or `--body-file`.

## Issues

- When you start work on an issue, also when you only plan it, set its status first: `gh api -X PATCH repos/aigentist/wissetty/issues/<number> -f status='In progress' --jq .status.name`. GitHub sets `In review` and `Done` itself when the pull request has `Closes #<number>`.
- Use the `create-issue` skill to report a bug or propose a feature. If your tool does not find it, follow `.wissetty/skills/create-issue/SKILL.md`.
- Never describe an unfixed vulnerability in a public issue. Follow `SECURITY.md`.
- Use the `fix-vulnerability` skill for a vulnerability, from the finding to the published advisory. If your tool does not find it, follow `.wissetty/skills/fix-vulnerability/SKILL.md`.

## Refactoring

- If asked to fix failing tests, always confirm whether to update the implementation or the tests.

## Git Operations

- Safely assume git is pre-installed
- Safely assume github cli (gh) is pre-installed
- Several agents may use the same clone at the same time. Keep its main directory on `main` and never switch branches there
- Give every branch its own worktree next to the main directory and work only there: `git worktree add -b fix/topic ../wissetty-topic origin/main`. With an issue, start the topic with its number, such as `fix/304-topic`, because development builds show the branch in their version
- Never change, switch or remove a worktree that you did not create, unless the user asks for it
- After the merge of your pull request, offer to clean up with the `clean-up-work` skill. If your tool does not find it, follow `.wissetty/skills/clean-up-work/SKILL.md`
- Always use `Co-Authored-By: Wissetty <noreply@wissetty.dev>` for git commits and Github comments
- Never add a "Generated with" line, such as `🤖 Generated with [Claude Code](https://claude.com/claude-code)`, to pull request descriptions, commit messages, issues or comments. This applies even if your tool adds it by default

## Service Implementation Guidelines

Services should follow clean architecture principles and maintain clear separation of concerns:

### Core Principles

- **No service-to-service dependencies**: Services should never depend on other services directly
- **Infrastructure dependency**: Services should depend only on infrastructure abstractions when needed
- **Single type parameter**: Services should take at most one generic type parameter for infrastructure
- **No trait objects**: Avoid `Box<dyn ...>` - use concrete types and generics instead
- **Constructor pattern**: Implement `new()` without type bounds - apply bounds only on methods that need them
- **Compose dependencies**: Use the `+` operator to combine multiple infrastructure traits into a single bound
- **Arc<T> for infrastructure**: Store infrastructure as `Arc<T>` for cheap cloning and shared ownership
- **Tuple struct pattern**: For simple services with single dependency, use tuple structs `struct Service<T>(Arc<T>)`

### Examples

#### Simple Service (No Infrastructure)

```rust,ignore
pub struct UserValidationService;

impl UserValidationService {
    pub fn new() -> Self { ... }

    pub fn validate_email(&self, email: &str) -> Result<()> {
        // Validation logic here
        ...
    }

    pub fn validate_age(&self, age: u32) -> Result<()> {
        // Age validation logic here
        ...
    }
}
```

#### Service with Infrastructure Dependency

```rust,ignore
// Infrastructure trait (defined in infrastructure layer)
pub trait UserRepository {
    fn find_by_email(&self, email: &str) -> Result<Option<User>>;
    fn save(&self, user: &User) -> Result<()>;
}

// Service with single generic parameter using Arc
pub struct UserService<R> {
    repository: Arc<R>,
}

impl<R> UserService<R> {
    // Constructor without type bounds, takes Arc<R>
    pub fn new(repository: Arc<R>) -> Self { ... }
}

impl<R: UserRepository> UserService<R> {
    // Business logic methods have type bounds where needed
    pub fn create_user(&self, email: &str, name: &str) -> Result<User> { ... }
    pub fn find_user(&self, email: &str) -> Result<Option<User>> { ... }
}
```

#### Tuple Struct Pattern for Simple Services

```rust,ignore
// Infrastructure traits
pub trait FileReader {
    async fn read_file(&self, path: &Path) -> Result<String>;
}

pub trait Environment {
    fn max_file_size(&self) -> u64;
}

// Tuple struct for simple single dependency service
pub struct FileService<F>(Arc<F>);

impl<F> FileService<F> {
    // Constructor without bounds
    pub fn new(infra: Arc<F>) -> Self { ... }
}

impl<F: FileReader + Environment> FileService<F> {
    // Business logic methods with composed trait bounds
    pub async fn read_with_validation(&self, path: &Path) -> Result<String> { ... }
}
```

### Anti-patterns to Avoid

```rust,ignore
// BAD: Service depending on another service
pub struct BadUserService<R, E> {
    repository: R,
    email_service: E, // Don't do this!
}

// BAD: Using trait objects
pub struct BadUserService {
    repository: Box<dyn UserRepository>, // Avoid Box<dyn>
}

// BAD: Multiple infrastructure dependencies with separate type parameters
pub struct BadUserService<R, C, L> {
    repository: R,
    cache: C,
    logger: L, // Too many generic parameters - hard to use and test
}

impl<R: UserRepository, C: Cache, L: Logger> BadUserService<R, C, L> {
    // BAD: Constructor with type bounds makes it hard to use
    pub fn new(repository: R, cache: C, logger: L) -> Self { ... }
}

// BAD: Usage becomes cumbersome
let service = BadUserService::<PostgresRepo, RedisCache, FileLogger>::new(...);
```
