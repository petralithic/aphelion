//! The start-up processor check as a crate of its own, which `build.rs` compiles for any x86-64.
#![no_std]

#[path = "../src/cpu_check.rs"]
mod cpu_check;
