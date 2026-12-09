// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The translation request and answer, against a service on this computer: two chat requests,
//! a bearer key from the credential store, and answers kept as plain text.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use mailcraft_host::secrets::{SecretError, SecretStore};
use mailcraft_ui_egui::translation::{TranslateError, TranslateJob};

use crate::translate;

/// A store with one key (or none), or one that can't be read.
struct Store {
    key: Option<String>,
    broken: bool,
}

impl SecretStore for Store {
    fn get(&self, key: &str) -> Option<String> {
        if key.starts_with("translation-api-key:") { self.key.clone() } else { None }
    }
    fn set(&self, _key: &str, _secret: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn delete(&self, _key: &str) {}
    fn read(&self, key: &str) -> Result<Option<String>, SecretError> {
        if self.broken {
            Err(SecretError::Refused)
        } else if key.starts_with("translation-api-key:") {
            Ok(self.key.clone())
        } else {
            Ok(None)
        }
    }
}

fn store(key: &str) -> Store {
    Store { key: Some(key.to_string()), broken: false }
}

/// A service on this computer that answers `answer`'s status and body to each of its first two
/// requests, and keeps what it was asked.
fn service(answer: impl Fn(usize) -> (u16, String) + Send + 'static) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let requests = kept.clone();
    std::thread::spawn(move || {
        for (n, mut stream) in listener.incoming().flatten().take(2).enumerate() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0u8; length.min(1 << 20)];
            let _ = reader.read_exact(&mut body);
            request.push_str(&String::from_utf8_lossy(&body));
            let (status, answer) = answer(n);
            if let Ok(mut kept) = requests.lock() {
                kept.push(request);
            }
            let reply = format!(
                "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (port, kept)
}

fn translation(text: &str) -> (u16, String) {
    (200, serde_json::json!({"choices": [{"message": {"role": "assistant", "content": text}}]}).to_string())
}

fn job(port: u16) -> TranslateJob {
    TranslateJob {
        endpoint: format!("http://127.0.0.1:{port}/v1"),
        model: "test-model".into(),
        target: "French".into(),
        subject: "Hello".into(),
        text: "Hi there".into(),
    }
}

#[test]
fn the_subject_and_the_body_are_asked_for_one_after_the_other() {
    let (port, kept) = service(|n| translation(if n == 0 { "Sujet" } else { "Bonjour" }));
    let translated = translate::run(&store("sk-test"), &job(port)).unwrap();
    assert_eq!(translated.subject, "Sujet");
    assert_eq!(translated.body, "Bonjour");
    let requests = kept.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"), "{request}");
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer sk-test"), "{request}");
        assert!(request.contains("\"model\":\"test-model\""), "{request}");
        assert!(request.contains("\"temperature\":0"), "{request}");
        assert!(request.contains("French"), "the target language is named: {request}");
    }
    assert!(requests[0].contains("Hello"), "the subject goes first");
    assert!(requests[0].contains("subject"));
    assert!(requests[1].contains("Hi there"));
    // The key is in the header, never in the body.
    let body = requests[1].split_once("\r\n\r\n").map(|(_, body)| body).unwrap_or("");
    assert!(!body.contains("sk-test"));
}

#[test]
fn the_answer_is_cleaned_for_drawing() {
    let (port, _) = service(|n| if n == 0 { translation("  Sujet\r\nsur deux lignes  ") } else { translation("Bonjour\r\n\r\nMonde\r\n") });
    let translated = translate::run(&store("sk-test"), &job(port)).unwrap();
    assert_eq!(translated.subject, "Sujet sur deux lignes", "a subject stays on one line");
    assert_eq!(translated.body, "Bonjour\n\nMonde", "the body keeps its paragraphs");
    assert!(!translated.body.contains('\r'));
}

#[test]
fn a_refusal_is_a_status_and_a_status_is_no_translation() {
    let (port, _) = service(|_| (401, "{}".into()));
    assert_eq!(translate::run(&store("sk-test"), &job(port)).unwrap_err(), TranslateError::Service(401));
    let (port, _) = service(|_| (200, "{}".into()));
    assert_eq!(translate::run(&store("sk-test"), &job(port)).unwrap_err(), TranslateError::Answer);
}

#[test]
fn no_key_no_request() {
    let no_key = Store { key: None, broken: false };
    // (The port is never reached: there is no key to send.)
    let request = TranslateJob { endpoint: "http://127.0.0.1:9/v1".into(), ..job(9) };
    assert_eq!(translate::run(&no_key, &request).unwrap_err(), TranslateError::NoKey);
    let broken = Store { key: Some("sk-test".into()), broken: true };
    assert_eq!(translate::run(&broken, &request).unwrap_err(), TranslateError::Store);
}

#[test]
fn an_address_that_is_no_service_address_is_refused() {
    let store = store("sk-test");
    let request = TranslateJob { endpoint: "ftp://api.example.org/v1".into(), ..job(9) };
    assert_eq!(translate::run(&store, &request).unwrap_err(), TranslateError::BadEndpoint);
    // A plain address elsewhere than this computer is refused by the connection's own rules.
    let request = TranslateJob { endpoint: "http://api.example.org/v1".into(), ..job(9) };
    assert_eq!(translate::run(&store, &request).unwrap_err(), TranslateError::BadEndpoint);
    let request = TranslateJob { endpoint: String::new(), ..job(9) };
    assert_eq!(translate::run(&store, &request).unwrap_err(), TranslateError::NotConfigured);
}

#[test]
fn the_chat_address_is_built_once() {
    assert_eq!(translate::chat_url("https://api.example.org/v1/"), "https://api.example.org/v1/chat/completions");
    assert_eq!(translate::chat_url("https://api.example.org/v1/chat/completions"), "https://api.example.org/v1/chat/completions");
    assert_eq!(translate::chat_url(" https://api.example.org/v1 "), "https://api.example.org/v1/chat/completions");
}
