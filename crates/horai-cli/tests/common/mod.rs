//! A real `horai serve` with its own data directory, and `horai` commands against it.

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    net::UdpSocket,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    thread,
    time::Duration,
};

pub struct Server {
    process: Child,
    pub url: String,
    pub dir: PathBuf,
}

/// `horai` without the settings of whoever runs the tests.
fn horai(dir: &PathBuf) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_horai"));
    for name in [
        "HORAI_URL",
        "HORAI_API_TOKEN",
        "HORAI_ADDR",
        "HORAI_NO_AUTH",
        "HORAI_HTTP_TIMEOUT_MS",
    ] {
        command.env_remove(name);
    }
    command.env("HORAI_DATA_DIR", dir);
    command
}

impl Server {
    #[allow(dead_code)]
    pub fn start(name: &str) -> Self {
        Self::start_with(name, &["--addr", "127.0.0.1:0"], &[])
    }

    pub fn start_with(name: &str, options: &[&str], env: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("horai-cli-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut process = horai(&dir)
            .arg("serve")
            .args(options)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let first = lines.next().unwrap().unwrap();
        // Keeps the pipe open, so that the server can go on printing.
        thread::spawn(move || lines.for_each(drop));
        let url = first.strip_prefix("HORAI ").unwrap().to_owned();
        Self { process, url, dir }
    }

    pub fn command(&self) -> Command {
        let mut command = horai(&self.dir);
        command.env("HORAI_URL", &self.url);
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    /// The output of a command that has to succeed.
    #[allow(dead_code)]
    pub fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {errors}");
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }

    #[allow(dead_code)]
    pub fn json(&self, args: &[&str]) -> Value {
        let args = [&["--json"], args].concat();
        serde_json::from_str(&self.ok(&args)).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Returns every datagram, until the test process ends.
pub fn udp_echo() -> String {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap().to_string();
    thread::spawn(move || {
        let mut buffer = [0; 2048];
        loop {
            // Windows reports a closed peer as an error of the next receive.
            match socket.recv_from(&mut buffer) {
                Ok((size, peer)) => drop(socket.send_to(&buffer[..size], peer)),
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
    });
    address
}
