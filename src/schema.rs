//! JSON Schema for the unified course record (port of `schema.py`).

use serde_json::Value;
use std::sync::LazyLock;

pub const COURSE_SCHEMA_JSON: &str = include_str!("course_schema.json");

pub static COURSE_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(COURSE_SCHEMA_JSON).expect("embedded schema is valid JSON")
});

/// Is the schema itself a valid Draft-07 schema?
pub fn validate_course_schema() -> bool {
    match jsonschema::draft7::meta::validate(&COURSE_SCHEMA) {
        Ok(()) => true,
        Err(e) => {
            println!("Schema validation error: {e}");
            false
        }
    }
}

/// Validate an instance against the course schema; `Err` carries the first error message.
pub fn validate_course(instance: &Value) -> Result<(), String> {
    let v = jsonschema::draft7::new(&COURSE_SCHEMA).map_err(|e| e.to_string())?;
    v.validate(instance).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({"university":"UConn","course_id":"CSE 2100","title":"Data Structures",
               "description":"Intro","credits":3,"level":"Undergraduate","department":"CSE"})
    }

    #[test]
    fn schema_valid_and_required() {
        assert!(validate_course_schema());
        let req: Vec<&str> = COURSE_SCHEMA["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for f in [
            "university",
            "course_id",
            "title",
            "description",
            "credits",
            "level",
            "department",
        ] {
            assert!(req.contains(&f), "{f}");
        }
    }

    #[test]
    fn valid_and_invalid_instances() {
        assert!(validate_course(&base()).is_ok());
        let mut missing = base();
        missing.as_object_mut().unwrap().remove("title");
        assert!(validate_course(&missing).is_err());
        let mut bad = base();
        bad["level"] = json!("InvalidLevel");
        assert!(validate_course(&bad).is_err());
        let mut pre = base();
        pre["prerequisites"] = json!({"and": ["CSE 1010", {"or": ["MATH 1131Q", "MATH 1151Q"]}]});
        pre["prerequisites_text"] = json!("CSE 1010 and (MATH 1131Q or MATH 1151Q)");
        pre["prerequisites_parsed"] = json!(true);
        assert!(validate_course(&pre).is_ok());
    }
}
