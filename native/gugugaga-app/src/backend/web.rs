//! Requests to web services, made by the `curl` that comes with macOS.
#![allow(dead_code)]

use serde_json::Value;
use std::io::Write;
use std::process::Stdio;

use super::programs::command;

/// Services answer within this many seconds, or not at all.
const LIMIT: u32 = 60;

pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(&'a str, String)>,
    pub body: Option<String>,
    seconds: u32,
    /// The most bytes an answer may have, where that matters.
    most: Option<u64>,
    follow: bool,
}

pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl<'a> Request<'a> {
    pub fn get(url: &'a str) -> Self {
        Self {
            method: "GET",
            url,
            headers: Vec::new(),
            body: None,
            seconds: LIMIT,
            most: None,
            follow: true,
        }
    }

    pub fn post(url: &'a str, body: &Value) -> Self {
        Self {
            method: "POST",
            ..Self::get(url)
        }
        .json(body)
    }

    /// Waits for no longer than this, and takes no more than so many bytes.
    pub fn within(mut self, seconds: u32, most: u64) -> Self {
        (self.seconds, self.most) = (seconds, Some(most));
        self
    }

    pub(super) fn direct(mut self) -> Self {
        self.follow = false;
        self
    }

    pub fn header(mut self, name: &'a str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub fn json(mut self, body: &Value) -> Self {
        self.body = Some(body.to_string());
        self.header("Content-Type", "application/json")
    }

    /// Waits for the answer, whatever its status. Fails only when there is none.
    pub fn send(&self) -> Result<Response, String> {
        // What is secret goes in through the pipe: anyone can read a program's arguments.
        let mut settings = format!(
            "url = {}\nrequest = {}\n",
            quoted(self.url),
            quoted(self.method)
        );
        for (name, value) in &self.headers {
            settings.push_str(&format!(
                "header = {}\n",
                quoted(&format!("{name}: {value}"))
            ));
        }
        if let Some(body) = &self.body {
            settings.push_str(&format!("data-raw = {}\n", quoted(body)));
        }
        let seconds = self.seconds.to_string();
        let most = self.most.map(|it| it.to_string());
        let most = most.iter().flat_map(|it| ["--max-filesize", it.as_str()]);
        // What was asked for in secret is not looked for in the open, wherever the answer leads.
        let ways = if self.url.starts_with("https:") {
            "=https"
        } else {
            "=http,https"
        };
        let mut curl = command(if cfg!(windows) {
            "curl"
        } else {
            "/usr/bin/curl"
        })
        .args(most)
        .args(self.follow.then_some("--location"))
        .args([
            "--silent",
            "--show-error",
            "--compressed",
            "--include",
            // Brackets in an address are letters like others, not a thousand addresses.
            "--globoff",
        ])
        .arg("--suppress-connect-headers")
        .args(["--proto", ways, "--max-time", &seconds, "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
        if let Some(mut input) = curl.stdin.take() {
            input
                .write_all(settings.as_bytes())
                .map_err(|error| error.to_string())?;
        }
        let output = curl.wait_with_output().map_err(|error| error.to_string())?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            return Err(reason.trim().trim_start_matches("curl: ").to_owned());
        }
        parse(output.stdout).ok_or_else(|| "The answer could not be read".into())
    }

    /// The JSON a service answers with, or its message when it refuses.
    pub fn read(&self) -> Result<Value, String> {
        let response = self.send()?;
        let value: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        if response.is_ok() {
            return Ok(value);
        }
        let told = ["/message", "/error/message", "/error_description", "/error"]
            .iter()
            .find_map(|it| value.pointer(it)?.as_str());
        Err(told.map_or_else(|| format!("HTTP {}", response.status), Into::into))
    }
}

impl Response {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|it| it.0.eq_ignore_ascii_case(name))
            .map(|it| it.1.as_str())
    }
}

fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    quoted + "\""
}

/// Redirects have headers of their own before the last answer's.
fn parse(mut rest: Vec<u8>) -> Option<Response> {
    loop {
        let end = rest.windows(4).position(|it| it == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest.drain(..end + 4);
        let mut lines = head.lines();
        let status: u16 = lines.next()?.split(' ').nth(1)?.parse().ok()?;
        if (status < 200 || (300..400).contains(&status)) && rest.starts_with(b"HTTP/") {
            continue;
        }
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect();
        return Some(Response {
            status,
            headers,
            body: rest,
        });
    }
}

/// A value inside an address.
pub fn escaped(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;

    #[test]
    fn asks_a_server_and_reads_its_answer() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a?[1-9]", server.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut asked = vec![0; 4096];
            let read = stream.read(&mut asked).unwrap();
            stream.write_all(b"HTTP/1.1 400 No\r\nX-Left: 7\r\nContent-Length: 17\r\n\r\n{\"message\":\"why\"}").unwrap();
            String::from_utf8_lossy(&asked[..read]).into_owned()
        });
        let body = json!({ "text": "a \"b\"\n中" });
        let request = Request::post(&url, &body).header("Authorization", "Bearer x\\y");
        assert_eq!(request.read(), Err("why".into()));
        let asked = served.join().unwrap();
        assert!(asked.starts_with("POST /a?[1-9] HTTP/1.1"));
        assert!(asked.contains("Authorization: Bearer x\\y"));
        assert!(asked.ends_with(&body.to_string()));
    }

    #[test]
    fn skips_the_headers_of_redirects() {
        let answer = b"HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\nHTTP/2 200 \r\nA: b\r\n\r\nHTTP/ in the text".to_vec();
        let response = parse(answer).unwrap();
        assert_eq!((response.status, response.header("a")), (200, Some("b")));
        assert_eq!(response.body, b"HTTP/ in the text");
        assert_eq!(escaped("a b/中"), "a%20b%2F%E4%B8%AD");
    }
}
