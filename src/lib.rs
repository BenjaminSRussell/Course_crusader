//! Course Crusader: unified university course-catalog scraper (Rust port).

pub mod autothrottle;
pub mod cli;
pub mod crawler;
pub mod database;
pub mod explorer;
pub mod models;
pub mod parquet_export;
pub mod parsers_html;
pub mod pdf_layout;
pub mod pdf_parser;
pub mod pdf_tables;
pub mod prerequisites;
pub mod pyjson;
pub mod refresh;
pub mod robots;
pub mod schema;
pub mod scrapers;
pub mod text_utils;
pub mod validation;

pub const VERSION: &str = "0.1.0";
