//! Natural-language ops agent: tools, remote execution, safety and runtime.

pub mod audit;
pub mod config;
pub mod exec;
pub mod redact;
pub mod risk;
pub mod snapshot;
pub mod tools;
pub mod llm;
pub mod runtime;

#[cfg(test)]
mod live_tests;
