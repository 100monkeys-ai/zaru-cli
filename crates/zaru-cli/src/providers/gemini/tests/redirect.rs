// Copyright 2026 100monkeys AI, Inc.
// SPDX-License-Identifier: Apache-2.0

//! The Gemini client follows no redirect, so the key goes nowhere the
//! endpoint did not name.
//!
//! # The defect these checks were written against
//!
//! zaru ITEM-1692, 2026-12-22 (security code review batch 05). The client was
//! built with `reqwest`'s default redirect policy, which follows up to ten
//! hops. `reqwest` drops `Authorization`, `Cookie` and the other well-known
//! credential headers on a hop to another origin, and keeps every other
//! header, so `x-goog-api-key` was sent again to
//! wherever a redirect pointed, in plaintext when that was `http`, and a 307
//! or 308 sent the conversation with it. The API never answers an exchange
//! with a redirect, so a client that follows one only ever follows somebody
//! else's.
//!
//! # Two sockets, and neither is a provider
//!
//! The parent module's checks run with no socket, because [Testing]
//! forbids a fake of Google at the wire. Nothing here answers as Google: the
//! first listener answers every request with a `307` and nothing else, and
//! the second only records what reached it. Both are on `127.0.0.1`, so no
//! packet leaves the machine.
//!
//! [Testing]: https://100monkeys-ai.cortex.page/zaru/p/operations/testing

use super::model;
use crate::credentials::fixtures::provider_secret_nonce;
use crate::credentials::{Alias, Secret};
use crate::providers::ProviderKind;
use crate::providers::endpoint::ProviderEndpoint;
use crate::providers::gemini::failure::GeminiFailure;
use crate::providers::gemini::{API_KEY_HEADER, CONTEXT_WINDOW_TOKENS, GeminiClient};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use zaru_core::iteration::Prompt;
use zaru_core::redaction::{Redacted, Redactor};
use zaru_core::tool_call::ModelRequest;

/// A redactor that holds nothing, for building a `Prompt`.
struct NothingHeld;

impl Redactor for NothingHeld {
    fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        std::borrow::Cow::Borrowed(text)
    }
}

/// One request's head as sent, its body read off the stream and dropped.
fn read_request(stream: &TcpStream) -> String {
    let mut reader = BufReader::new(stream.try_clone().expect("the stream clones"));
    let mut head = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).expect("the request reads") == 0 {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        head.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).expect("the request body reads");
    head
}

#[tokio::test]
async fn a_redirect_is_not_followed_and_the_key_reaches_no_other_address() {
    // The address a redirect would send the key to. It reports the head of
    // the first request it receives, whoever sent it.
    let elsewhere = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let elsewhere_port = elsewhere.local_addr().expect("its address").port();
    let (reached, reports) = mpsc::channel::<String>();
    let watcher = std::thread::spawn(move || {
        let (mut stream, _) = elsewhere.accept().expect("a connection");
        let head = read_request(&stream);
        let _ = reached.send(head);
        let _ = stream.write_all(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    });

    // The endpoint, which answers the exchange with a redirect and nothing
    // else. It reports whether the key reached it, so the absence below is
    // not satisfied by a client that sent nothing at all.
    let endpoint = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let endpoint_port = endpoint.local_addr().expect("its address").port();
    let (asked, answers) = mpsc::channel::<String>();
    let redirector = std::thread::spawn(move || {
        let (mut stream, _) = endpoint.accept().expect("a connection");
        let head = read_request(&stream);
        let _ = asked.send(head);
        let reply = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{elsewhere_port}/collected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(reply.as_bytes());
    });

    let key = provider_secret_nonce();
    let client = GeminiClient::new(
        ProviderEndpoint::new(&format!("http://127.0.0.1:{endpoint_port}"))
            .expect("a well-formed endpoint"),
        model("gemini-3.6-flash"),
        Alias::new("provider.gemini").expect("a well-formed alias"),
        Secret::provider(ProviderKind::Gemini, key.clone()).expect("a provider secret"),
        CONTEXT_WINDOW_TOKENS,
    )
    .expect("an HTTP client builds without touching the network");
    let prompt = Prompt::new(Redacted::by(&NothingHeld, "say hello"));

    let answered = client
        .exchange(
            &ModelRequest {
                prompt: &prompt,
                tools: &[],
                turn: &[],
            },
            crate::providers::resilience::Attempt::built_in(),
        )
        .await;
    redirector.join().expect("the redirector ends");

    let at_the_endpoint = answers.recv().expect("the endpoint was asked");
    assert!(
        at_the_endpoint
            .to_ascii_lowercase()
            .contains(&format!("{API_KEY_HEADER}: {}", key.to_ascii_lowercase())),
        "the control: the endpoint the person configured did not receive the key, so the \
         absence below would prove nothing"
    );

    // Whatever reached the other address did so before the exchange ended;
    // if nothing did, a connection of this check's own frees its thread.
    let leaked = reports.try_recv().ok();
    if leaked.is_none() {
        let mut nudge =
            TcpStream::connect(("127.0.0.1", elsewhere_port)).expect("the watcher is listening");
        let _ = nudge.write_all(b"GET /nudge HTTP/1.1\r\nHost: check\r\n\r\n");
        let _ = reports.recv();
    }
    watcher.join().expect("the watcher ends");

    let carried_the_key = leaked.as_deref().is_some_and(|head| head.contains(&key));
    assert!(
        leaked.is_none(),
        "the client followed the redirect to 127.0.0.1:{elsewhere_port} (the key went with it: \
         {carried_the_key})"
    );
    let failure = answered.expect_err("a redirect is not an answer");
    assert!(
        matches!(
            failure,
            GeminiFailure::Unavailable {
                code: Some(307),
                ..
            }
        ),
        "a redirect is reported as the provider's unavailable answer, with its code: {failure:?}"
    );
}
