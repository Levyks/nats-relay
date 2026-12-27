//! Streams, consumers and messages, over the `$JS.API` subjects.
//!
//! The requests are written out as JSON rather than built from the types of
//! `async-nats`: a configuration that is read and sent back keeps the settings that
//! Relay does not know, which a typed configuration would drop.

mod api;
mod config;
mod consumers;
mod messages;
mod streams;
mod walk;

#[cfg(test)]
mod server_tests;
