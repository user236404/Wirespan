// Copyright (c) 2026 Brandon LaRocque
// Copyright (c) 2026 user236404
// Licensed under the MIT License. See LICENSE in the project root for details.

//! In a file of its own because it changes the process's environment. Windows
//! keeps its certificates in a store of its own, which no variable points to.
#![cfg(not(windows))]

#[test]
fn clients_build_when_there_is_no_certificate_to_trust() {
    // SAFETY: the only test in this process, and it has started no thread.
    unsafe {
        std::env::set_var("SSL_CERT_FILE", "/nonexistent/certificates.pem");
        std::env::remove_var("SSL_CERT_DIR");
    }
    assert!(
        reqwest::Client::builder().build().is_err(),
        "the setup no longer has that effect"
    );
    wirespan_core::network::http::build_default_client().expect("the feed client");
    wirespan_core::network::http::build_api_client().expect("the account client");
}
