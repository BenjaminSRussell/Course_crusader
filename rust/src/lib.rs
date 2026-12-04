//! Rust port of the parsing core of `coursecrusader`.
//!
//! Mirrors `coursecrusader/parsers/prerequisites.py` and the text helpers it
//! depends on from `coursecrusader/parsers/text_utils.py`.

pub mod prerequisites;
pub mod text_utils;

pub use prerequisites::{Node, PrerequisiteParser};
