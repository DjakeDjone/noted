use async_process::{Command, Stdio};
use futures::{AsyncRead, AsyncReadExt, AsyncWriteExt, try_join};
use std::{io, process::ExitStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    JavaScript,
    Python,
    Go,
}

impl Language {
    pub fn from_fence(lang: &str) -> Option<Self> {
        match lang.to_ascii_lowercase().as_str() {
            "javascript" | "js" => Some(Self::JavaScript),
            "python" | "py" | "python3" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Script {
    pub language: Language,
    pub source: String,
}

impl Script {
    pub async fn run(self) -> Result<(ExitStatus, String), String> {
        if !cfg!(target_os = "linux") {
            return Err("Running scripts requires Bubblewrap on Linux.".into());
        }
        let (program, tmp_size): (&[&str], &str) = match self.language {
            Language::JavaScript => (&["node", "-"], "67108864"),
            Language::Python => (&["python3", "-"], "67108864"),
            // `go run` reads no stdin and wants a `.go` file. It rebuilds the standard library into a fresh
            // cache under HOME on every run, which takes a few seconds and over 100 MB for `net/http`.
            Language::Go => (&["/usr/bin/sh", "-c", "cat > main.go && exec go run main.go"], "536870912"),
        };
        let mut child = Command::new("bwrap")
            .args([
                "--unshare-all",
                "--unshare-user",
                "--disable-userns",
                "--new-session",
                "--die-with-parent",
            ])
            .args(["--ro-bind", "/usr", "/usr"])
            .args([
                "--ro-bind-try",
                "/lib",
                "/lib",
                "--ro-bind-try",
                "/lib64",
                "/lib64",
            ])
            .args(["--proc", "/proc", "--dev", "/dev"])
            .args(["--size", tmp_size, "--tmpfs", "/tmp", "--remount-ro", "/"])
            .args(["--clearenv", "--setenv", "PATH", "/usr/local/bin:/usr/bin"])
            .args([
                "--setenv", "HOME", "/tmp", "--setenv", "LANG", "C.UTF-8", "--chdir", "/tmp",
            ])
            .arg("--")
            .args(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => "Install Bubblewrap (bwrap) to run scripts.".into(),
                _ => format!("Couldn't start Bubblewrap ({error})"),
            })?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let send_source = async move {
            // Dropping stdin signals EOF. A runtime that exits early may have an error to report.
            match stdin.write_all(self.source.as_bytes()).await {
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            }
        };
        let (status, (), mut output, errors) = try_join!(
            child.status(),
            send_source,
            capture(stdout),
            capture(stderr)
        )
        .map_err(|error| format!("Couldn't collect script output ({error})"))?;
        if !output.is_empty() && !errors.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&errors);
        Ok((status, output))
    }
}

async fn capture(mut pipe: impl AsyncRead + Unpin) -> io::Result<String> {
    const LIMIT: usize = 32 * 1024;
    let mut buffer = Vec::new();
    (&mut pipe)
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut buffer)
        .await?;
    let truncated = buffer.len() > LIMIT;
    buffer.truncate(LIMIT);
    // Keep draining so a noisy script can still finish.
    futures::io::copy(pipe, &mut futures::io::sink()).await?;
    let mut text = String::from_utf8_lossy(&buffer).into_owned();
    if truncated {
        text.push_str("\n[Output truncated]\n");
    }
    Ok(text)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Bubblewrap with user namespaces and system Node.js, Python and Go"]
    fn both_runtimes_execute_in_isolated_temp_directories() {
        let python = Script {
            language: Language::Python,
            source: r#"
import os, socket
from pathlib import Path
assert Path.cwd() == Path('/tmp')
assert not Path('/home').exists()
assert os.getenv('HOME') == '/tmp'
assert all(name == 'lo' for _, name in socket.if_nameindex())
Path('noted-sandbox-test').write_text('private')
print(21 * 2)
"#
            .into(),
        };
        let javascript = Script {
            language: Language::JavaScript,
            source: r#"
const assert = require('node:assert/strict');
const fs = require('node:fs');
assert.equal(process.cwd(), '/tmp');
assert.equal(fs.existsSync('noted-sandbox-test'), false);
assert.equal(fs.existsSync('/home'), false);
assert(Object.keys(require('node:os').networkInterfaces()).every(name => name === 'lo'));
console.log(21 * 2);
"#
            .into(),
        };
        let go = Script {
            language: Language::Go,
            source: r#"
package main

import (
	"fmt"
	"os"
)

func main() {
	if _, err := os.Stat("/home"); err == nil {
		panic("/home is visible")
	}
	fmt.Println(21 * 2)
}
"#
            .into(),
        };
        for script in [python, javascript, go] {
            let (status, output) = futures::executor::block_on(script.run()).unwrap();
            assert!(status.success(), "{output}");
            assert_eq!(output, "42\n");
        }
    }
}
