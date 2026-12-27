//! Reads message bodies. Nothing here talks to NATS or to the database, so all of it
//! can be tested with bytes alone.
//!
//! [`schema`] compiles `.proto` files, [`rules`] says which type a subject carries,
//! [`payload`] turns bytes into what a screen shows, [`encode`] goes the other way
//! and [`calls`] puts the messages of remote calls together.

pub mod calls;
pub mod encode;
mod json;
pub mod payload;
pub mod rules;
pub mod schema;
pub mod subject;

pub use schema::{SchemaError, Schemas};
