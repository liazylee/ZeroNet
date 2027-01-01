//! What the admin's page does. Not in `mod.rs`, which the agent's tests use too.
#![allow(dead_code)] // each test program uses a part of this

use meshnet_control::seal::{self, Signer};
use meshnet_control_domain::{Join, Nonce, request::Asked};
use sha2::{Digest, Sha256};

use crate::common::client::{Answer, now, send};

/// The time that the page's listener goes by. In its first seconds it is not the clock's.
pub async fn page_time(page: &Join, token: &str) -> u64 {
    let asked = Asked {
        method: "GET",
        target: "/v1/admin/status",
        body: b"",
    };
    let header = seal::sign(
        &Signer::Token,
        &Sha256::digest(token).into(),
        1,
        Nonce::random(),
        asked,
    );
    let answer = send(page, asked.method, asked.target, &header, "").await;
    let error = answer.unwrap().error().unwrap();
    error.server_time.expect("1970 is too long ago")
}

/// As the admin's page asks: signed, never with the token, and with a look at the answer's code.
pub async fn ask_page(page: &Join, token: &str, method: &str, target: &str, body: &str) -> Answer {
    let hash = Sha256::digest(token).into();
    let mut time = now();
    loop {
        let nonce = Nonce::random();
        let asked = Asked {
            method,
            target,
            body: body.as_bytes(),
        };
        let header = seal::sign(&Signer::Token, &hash, time, nonce, asked);
        let answer = send(page, method, target, &header, body).await.unwrap();
        let proof = seal::proof(&hash, nonce, answer.status, &answer.body);
        assert_eq!(answer.proof, Some(proof), "{method} {target}");
        match answer.error().and_then(|error| error.server_time) {
            Some(server_time) => time = server_time,
            None => return answer,
        }
    }
}
