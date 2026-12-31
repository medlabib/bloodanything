//! Embedded deterministic automatic translator and orchestration.
//! Feed the bundled Python AST frontend on stdin, avoiding temporary source
//! files and operating-system command-line length limits.
use std::io::Write;
use std::process::{Command, Output, Stdio};

pub fn autoport_command(args: &[String]) -> Result<Output, String> {
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let python = std::env::var_os("BLOOD_ANYTHING_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python".into() } else { "python3".into() });
    let mut child = Command::new(python)
        .args(["-I", "-", "--bin"])
        .arg(binary)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("auto-port requires Python 3.10+: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("missing Python subprocess stdin")?;
    stdin.write_all(include_bytes!("../../../scripts/autoport.py")).map_err(|e| e.to_string())?;
    drop(stdin);
    child.wait_with_output().map_err(|e| e.to_string())
}
