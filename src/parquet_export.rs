//! Parquet export (port of `CourseDatabase.export_to_parquet`).
//!
//! Column types follow pyarrow's inference from the row values so the written
//! schema matches the Python original: strings -> `string`, SQLite ints ->
//! `int64`, reals -> `double`, all-NULL columns -> `null`.

use crate::database::{CourseDatabase, Row};
use anyhow::Result;
use arrow_array::{ArrayRef, Float64Array, Int64Array, NullArray, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

const COLUMNS: [&str; 16] = [
    "university",
    "course_id",
    "title",
    "description",
    "credits",
    "level",
    "department",
    "prerequisites_text",
    "prerequisites_json",
    "prerequisites_parsed",
    "corequisites_json",
    "restrictions",
    "offerings_json",
    "catalog_url",
    "last_updated",
    "notes",
];

fn infer(rows: &[&Row], col: &str) -> DataType {
    let mut dt = DataType::Null;
    for r in rows {
        match r.get(col) {
            Some(Value::String(_)) => return DataType::Utf8,
            Some(Value::Number(n)) if n.is_i64() => {
                if dt == DataType::Null {
                    dt = DataType::Int64;
                }
            }
            Some(Value::Number(_)) => dt = DataType::Float64,
            _ => {}
        }
    }
    dt
}

fn build(
    rows: &[&Row],
    cols: &[&str],
    empty_schema: bool,
    types: &BTreeMap<String, DataType>,
) -> Result<RecordBatch> {
    let mut fields = Vec::new();
    let mut arrays: Vec<ArrayRef> = Vec::new();
    for col in cols {
        let dt = if empty_schema {
            if *col == "prerequisites_parsed" {
                DataType::Boolean
            } else {
                DataType::Utf8
            }
        } else {
            types.get(*col).cloned().unwrap_or_else(|| infer(rows, col))
        };
        let arr: ArrayRef = match &dt {
            DataType::Utf8 => Arc::new(StringArray::from(
                rows.iter()
                    .map(|r| r.get(*col).and_then(Value::as_str))
                    .collect::<Vec<_>>(),
            )),
            DataType::Int64 => Arc::new(Int64Array::from(
                rows.iter()
                    .map(|r| r.get(*col).and_then(Value::as_i64))
                    .collect::<Vec<_>>(),
            )),
            DataType::Float64 => Arc::new(Float64Array::from(
                rows.iter()
                    .map(|r| r.get(*col).and_then(Value::as_f64))
                    .collect::<Vec<_>>(),
            )),
            DataType::Boolean => {
                Arc::new(arrow_array::BooleanArray::from(Vec::<Option<bool>>::new()))
            }
            _ => Arc::new(NullArray::new(rows.len())),
        };
        fields.push(Field::new(*col, dt, true));
        arrays.push(arr);
    }
    Ok(RecordBatch::try_new(Arc::new(Schema::new(fields)), arrays)?)
}

fn write(path: &Path, batch: &RecordBatch) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut w = ArrowWriter::try_new(File::create(path)?, batch.schema(), None)?;
    w.write(batch)?;
    w.close()?;
    Ok(())
}

/// Percent-encode like pyarrow's hive partition directory names.
fn quote(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn export(
    db: &CourseDatabase,
    output: &str,
    university: Option<&str>,
    partition: bool,
) -> Result<usize> {
    let mut rows = db.export_rows(university)?;
    for r in &mut rows {
        r.shift_remove("id");
    }
    let refs: Vec<&Row> = rows.iter().collect();
    let out = Path::new(output);
    if partition && university.is_none() {
        std::fs::create_dir_all(out)?;
        let mut groups: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
        for r in &refs {
            groups
                .entry(
                    r.get("university")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                )
                .or_default()
                .push(r);
        }
        let cols: Vec<&str> = COLUMNS
            .iter()
            .copied()
            .filter(|c| *c != "university")
            .collect();
        // pyarrow infers the schema over the whole table before partitioning
        let types: BTreeMap<String, DataType> = cols
            .iter()
            .map(|c| (c.to_string(), infer(&refs, c)))
            .collect();
        for (uni, grp) in groups {
            let batch = build(&grp, &cols, false, &types)?;
            write(
                &out.join(format!("university={}", quote(&uni)))
                    .join("part-0.parquet"),
                &batch,
            )?;
        }
    } else {
        let batch = build(&refs, &COLUMNS, refs.is_empty(), &BTreeMap::new())?;
        write(out, &batch)?;
    }
    Ok(rows.len())
}
