use gh_workflow::*;
use serde_json::json;

use crate::actions;

/// Checks the program as a user on Windows gets it, without the feature
/// `powershell`: only PowerShell is supported, the setup changes the profile
/// once, and Windows PowerShell 5.1 can read the plugin and says that it is too
/// old
const TEST_INSTALLATION: &str = r#"cargo build --locked -p forge_main
if ($LASTEXITCODE) { throw 'The build failed' }
$env:PATH = "$PWD\target\debug;$env:RUNNER_TEMP\pwsh;$env:PATH"
$null | wissetty zsh plugin
if ($LASTEXITCODE -eq 0) { throw 'The program contains the ZSH plugin' }
foreach ($run in 1, 2) {
    $null | wissetty setup
    if ($LASTEXITCODE) { throw 'The setup failed' }
}
$file = pwsh -NoProfile -Command '$PROFILE'
$blocks = @(Select-String -LiteralPath $file -SimpleMatch '# >>> wissetty initialize >>>').Count
if ($blocks -ne 1) { throw "The profile contains $blocks blocks" }
$message = powershell.exe -NoProfile -Command '$null | wissetty powershell plugin | Out-String | Invoke-Expression' | Out-String
if ($message -notmatch 'needs PowerShell 7\.4') { throw "Windows PowerShell shows: $message" }"#;

/// Create a job that runs the PowerShell plugin in the oldest supported version
/// and in the newest one
///
/// Windows is the only system whose program contains the plugin, so the job
/// runs there for every pull request. The run on Linux shows whether a failure
/// comes from the plugin or from Windows.
pub fn powershell_test_job() -> Job {
    let mut download = Step::new("Download PowerShell")
        .run("./scripts/powershell-test-tools.sh \"$POWERSHELL_VERSION_TO_TEST\" \"$RUNNER_TEMP/pwsh\"")
        .add_env(("POWERSHELL_VERSION_TO_TEST", "${{ matrix.powershell }}"));
    // Git Bash on Windows
    download.value.shell = Some("bash".to_string());
    let on_windows = || Expression::new("runner.os == 'Windows'");
    Job::new("Test PowerShell Plugin")
        .name("Test PowerShell Plugin (${{ matrix.powershell }}, ${{ matrix.os }})")
        .strategy(Strategy {
            fail_fast: Some(json!(false)),
            max_parallel: None,
            matrix: Some(json!({
                "os": ["ubuntu-latest", "windows-latest"],
                "powershell": ["7.4.22", "7.7.1"],
            })),
        })
        .runs_on("${{ matrix.os }}")
        .permissions(Permissions::default().contents(Level::Read))
        .add_step(actions::checkout())
        .add_step(actions::stable_toolchain())
        .add_step(download)
        .add_step(
            Step::new("Test in a Terminal")
                .run("cargo test --locked -p forge_main --features powershell --test powershell")
                .add_env((
                    "WISSETTY_TEST_PWSH",
                    "${{ runner.temp }}/pwsh/pwsh${{ runner.os == 'Windows' && '.exe' || '' }}",
                )),
        )
        .add_step(
            Step::new("Test Setup and Previews")
                .run("cargo test --locked -p forge_main -p forge_select --lib -- shell:: completer:: conversation_selector:: preview::")
                .if_condition(on_windows()),
        )
        .add_step(
            Step::new("Test the Agent for Editors")
                .run("cargo test --locked -p forge_main --test acp")
                // Does not use PowerShell, so one version is enough
                .if_condition(Expression::new(
                    "runner.os == 'Windows' && matrix.powershell == '7.7.1'",
                )),
        )
        .add_step(
            Step::new("Test the Installation")
                .run(TEST_INSTALLATION)
                .if_condition(on_windows()),
        )
}
