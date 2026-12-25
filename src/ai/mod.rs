//! The AI agent: lets a language model explore the connected database and
//! run SQL on the user's behalf, under two modes (read-only and free).
//!
//! Protection of the read-only mode has two layers: the [`guard`] decides
//! which statements the agent may send (layer 1) and the database session
//! itself is opened read-only (layer 2). Later modules of the feature
//! (provider, tools, agent loop, conversation) build on top of these.

pub mod agent;
pub mod anthropic;
pub mod conversation;
pub mod fates;
pub mod guard;
pub mod http;
pub mod ollama;
pub mod openrouter;
pub mod prompt;
pub mod provider;
pub mod responses;
pub mod sse;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tools;
pub mod types;
