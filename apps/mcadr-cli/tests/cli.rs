//! The built CLI binary keeps its usage contract (it is also what the checks run).

#[test]
fn unknown_command_prints_usage() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mcadr")).arg("--not-a-command").output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage:"));
    Ok(())
}
