//! SSH: one persistent connection per host (russh), OpenSSH-compatible
//! configuration, and every prompt (host key, passphrase, password, Duo)
//! routed to the app through a [`client::Prompter`].

pub mod client;
pub mod config;
