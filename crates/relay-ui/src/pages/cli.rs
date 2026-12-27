//! The `nats` command that sends the same message, for a POSIX shell and for
//! PowerShell 7.3 or newer.
//!
//! Every argument is single quoted, which both shells take as it stands. Templates
//! are switched off, or `nats` would read `{{` in a body as its own.

use relay_api::Blob;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shell {
    Posix,
    PowerShell,
}

/// A message as it goes out.
pub(super) struct Sent<'a> {
    pub subject: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

fn quote(shell: Shell, text: &str) -> String {
    let mut quoted = String::from('\'');
    for c in text.chars() {
        match (shell, c) {
            // Ends the quote, a quote by itself, and begins it again.
            (Shell::Posix, '\'') => quoted.push_str("'\\''"),
            // PowerShell takes the curly quotes for this one too, and each is
            // written twice.
            (Shell::PowerShell, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') => {
                quoted.push(c);
                quoted.push(c);
            }
            _ => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// `None` where the body is not text and the shell cannot carry bytes.
pub(super) fn command(shell: Shell, sent: &Sent, request: Option<u32>) -> Option<String> {
    let text = std::str::from_utf8(sent.body)
        .ok()
        .filter(|text| !text.contains('\0'));
    let mut command = String::new();
    if text.is_none() {
        if shell == Shell::PowerShell {
            return None;
        }
        let base64 = serde_json::to_value(Blob(sent.body.to_vec())).ok()?;
        let base64 = quote(shell, base64.as_str()?);
        command = format!("printf '%s' {base64} | base64 -d | ");
    }
    match request {
        None => command.push_str("nats pub --no-templates"),
        Some(seconds) => {
            command.push_str(&format!("nats request --no-templates --timeout={seconds}s"))
        }
    }
    for (name, value) in sent.headers {
        command.push_str(" -H ");
        // `nats` reads templates in headers whatever it is told, so what opens one
        // is written as a template that says just that.
        let header = format!("{name}:{value}").replace("{{", "{{\"{{\"}}");
        command.push_str(&quote(shell, &header));
    }
    if text.is_none() {
        command.push_str(" --force-stdin");
    }
    // After `--` nothing is taken for a flag, also a body that begins with one.
    command.push_str(" -- ");
    command.push_str(&quote(shell, sent.subject));
    if let Some(text) = text {
        command.push(' ');
        command.push_str(&quote(shell, text));
    }
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent<'a>(headers: &'a [(String, String)], body: &'a [u8]) -> Sent<'a> {
        Sent {
            subject: "orders.new",
            headers,
            body,
        }
    }

    #[test]
    fn each_shell_has_its_own_quoting() {
        let headers = [("Note".to_owned(), "it's $HOME".to_owned())];
        let message = sent(&headers, "{\"a\": \"b’s\"}".as_bytes());
        assert_eq!(
            command(Shell::Posix, &message, None).unwrap(),
            "nats pub --no-templates -H 'Note:it'\\''s $HOME' -- 'orders.new' '{\"a\": \"b’s\"}'"
        );
        assert_eq!(
            command(Shell::PowerShell, &message, Some(5)).unwrap(),
            "nats request --no-templates --timeout=5s -H 'Note:it''s $HOME' -- 'orders.new' \
             '{\"a\": \"b’’s\"}'"
        );
    }

    #[test]
    fn bytes_go_through_a_pipe_or_not_at_all() {
        let message = sent(&[], &[0, 255, 10]);
        assert_eq!(
            command(Shell::Posix, &message, None).unwrap(),
            "printf '%s' 'AP8K' | base64 -d | nats pub --no-templates --force-stdin -- 'orders.new'"
        );
        assert_eq!(command(Shell::PowerShell, &message, None), None);
    }

    /// Runs the commands in the real shells with the real `nats` and compares what
    /// arrives. Needs `RELAY_TEST_NATS_SERVER`, and `nats` on the PATH.
    #[test]
    fn the_real_shells_and_nats_send_exactly_the_message() {
        let Ok(program) = std::env::var("RELAY_TEST_NATS_SERVER") else {
            eprintln!("RELAY_TEST_NATS_SERVER is not set: no command is run.");
            return;
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(real::commands_arrive(&program));
    }

    mod real {
        use super::*;
        use futures_util::StreamExt as _;
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};

        /// Stops the server, also when the test fails.
        struct Server(Child);

        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        /// On Windows `bash` may be the one of WSL, which has no `nats`: Git's is
        /// looked for first.
        fn bash() -> &'static str {
            let git = r"C:\Program Files\Git\bin\bash.exe";
            if std::path::Path::new(git).exists() {
                git
            } else {
                "bash"
            }
        }

        fn run(shell: Shell, command: &str, url: &str) {
            // Only the server is added: the command is run as it is shown.
            let command = command.replacen("nats ", &format!("nats -s {url} --no-context "), 1);
            // Run from a file, as if typed: passed as an argument of the shell it would
            // be read once more on Windows.
            let folder = tempfile::tempdir().unwrap();
            let (program, args, name): (&str, &[&str], &str) = match shell {
                Shell::Posix => (bash(), &[], "send.sh"),
                Shell::PowerShell => (
                    "pwsh",
                    &["-NoProfile", "-NonInteractive", "-File"],
                    "send.ps1",
                ),
            };
            let script = folder.path().join(name);
            std::fs::write(&script, &command).unwrap();
            let mut process = Command::new(program);
            process.args(args).arg(&script);
            let output = process
                .stdin(Stdio::null())
                .output()
                .expect("the shell runs");
            assert!(
                output.status.success(),
                "{command}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        pub(super) async fn commands_arrive(program: &str) {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let store = std::env::temp_dir().join(format!("relay-cli-{port}"));
            let process = Command::new(program)
                .args(["-a", "127.0.0.1", "-p", &port.to_string(), "-sd"])
                .arg(&store)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("the server starts");
            let _server = Server(process);
            let url = format!("127.0.0.1:{port}");
            let started = Instant::now();
            while std::net::TcpStream::connect(&url).is_err() {
                assert!(started.elapsed() < Duration::from_secs(10), "no server");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let client = async_nats::connect(&url).await.unwrap();
            let mut all = client.subscribe("relay.>").await.unwrap();
            client.flush().await.unwrap();

            let bodies: &[&[u8]] = &[
                b"",
                b"plain words",
                b"{\"id\": 1, \"note\": \"it's \\\"quoted\\\"\"}",
                "$HOME `id` $(whoami) ; & | < > %PATH% !x ^ \\ \\\\ \"".as_bytes(),
                "two\nlines\n\ttab \u{2018}curly\u{2019} é ✓".as_bytes(),
                b"{{Count}} and @file",
                b"--not-a-flag",
                b"trailing backslash \\",
                &[0, 1, 2, 254, 255, 10, 0],
            ];
            let headers = vec![
                ("Tag".to_owned(), "a b".to_owned()),
                ("Tag".to_owned(), "it's \"x\": $y {{Count}}".to_owned()),
            ];
            for shell in [Shell::Posix, Shell::PowerShell] {
                for (at, body) in bodies.iter().enumerate() {
                    let subject = format!("relay.t{at}.$x-'y");
                    let sent = Sent {
                        subject: &subject,
                        headers: &headers,
                        body,
                    };
                    let Some(command) = command(shell, &sent, None) else {
                        assert_eq!(shell, Shell::PowerShell);
                        continue;
                    };
                    let (run_url, text) = (url.clone(), command.clone());
                    tokio::task::spawn_blocking(move || run(shell, &text, &run_url))
                        .await
                        .unwrap();
                    let got = tokio::time::timeout(Duration::from_secs(5), all.next())
                        .await
                        .unwrap_or_else(|_| panic!("nothing arrived from {command}"))
                        .unwrap();
                    assert_eq!(got.subject.as_str(), subject, "{command}");
                    assert_eq!(&got.payload[..], *body, "{shell:?}: {command}");
                    let tags: Vec<_> = got
                        .headers
                        .as_ref()
                        .expect("headers")
                        .get_all("Tag")
                        .map(|v| v.as_str())
                        .collect();
                    assert_eq!(tags, ["a b", "it's \"x\": $y {{Count}}"], "{command}");
                }
            }

            // A request is answered, and `nats` waits for the answer.
            let mut echo = client.subscribe("echo").await.unwrap();
            client.flush().await.unwrap();
            let answer = client.clone();
            let echoed = tokio::spawn(async move {
                let mut bodies = Vec::new();
                for _ in 0..2 {
                    let message = echo.next().await.unwrap();
                    bodies.push(message.payload.to_vec());
                    answer
                        .publish(message.reply.unwrap(), "ok".into())
                        .await
                        .unwrap();
                }
                bodies
            });
            for shell in [Shell::Posix, Shell::PowerShell] {
                let sent = Sent {
                    subject: "echo",
                    headers: &[],
                    body: b"it's {\"a\": 1}",
                };
                let command = command(shell, &sent, Some(3)).unwrap();
                let run_url = url.clone();
                tokio::task::spawn_blocking(move || run(shell, &command, &run_url))
                    .await
                    .unwrap();
            }
            let bodies = tokio::time::timeout(Duration::from_secs(5), echoed)
                .await
                .expect("both requests arrived")
                .unwrap();
            assert_eq!(
                bodies,
                [b"it's {\"a\": 1}".to_vec(), b"it's {\"a\": 1}".to_vec()]
            );
            drop(_server);
            let _ = std::fs::remove_dir_all(store);
        }
    }
}
