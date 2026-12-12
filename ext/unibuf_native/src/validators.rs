//! Validators — a port of `lib/unibuf/validators/schema_validator.rb`
//! and `lib/unibuf/validators/type_validator.rb`.
//!
//! Both validators walk the same Ruby models the reference walks
//! (`Message`/`Field`, flattened into [`Field`]/[`Value`] by the
//! binding), so the error strings — including the `got #{value.class}`
//! suffix and the two-space nesting prefix — are byte-identical.

use crate::proto3::{FieldDef, MessageDef, Schema};
use crate::value::{Field, RbMap, Value};

/// `TypeValidator::VALID_TYPES`, keyed by Protocol Buffer type name.
fn valid_classes(expected_type: &str) -> Option<&'static [&'static str]> {
    match expected_type {
        "string" | "bytes" => Some(&["String"]),
        "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" | "fixed32" | "fixed64"
        | "sfixed32" | "sfixed64" => Some(&["Integer"]),
        "float" | "double" => Some(&["Float", "Integer"]),
        "bool" => Some(&["TrueClass", "FalseClass"]),
        _ => None,
    }
}

/// Whether a value is an instance of one of the reference's classes.
fn value_is_a(value: &Value, class: &str) -> bool {
    match class {
        "String" => value.is_string(),
        "Integer" => value.is_integer(),
        "Float" => value.is_float(),
        "TrueClass" => matches!(value, Value::Bool(true)),
        "FalseClass" => matches!(value, Value::Bool(false)),
        "Numeric" => value.is_numeric(),
        "Hash" => value.is_hash(),
        other => value.class_name() == other,
    }
}

/// `TypeValidator.numeric_type?`
fn numeric_type(expected_type: &str) -> bool {
    matches!(
        expected_type,
        "int32"
            | "int64"
            | "uint32"
            | "uint64"
            | "sint32"
            | "sint64"
            | "fixed32"
            | "fixed64"
            | "sfixed32"
            | "sfixed64"
            | "float"
            | "double"
    )
}

/// `TypeValidator.signed_type?`
pub fn signed_type(expected_type: &str) -> bool {
    matches!(
        expected_type,
        "int32" | "int64" | "sint32" | "sint64" | "sfixed32" | "sfixed64" | "float" | "double"
    )
}

/// `TypeValidator.unsigned_type?`
pub fn unsigned_type(expected_type: &str) -> bool {
    matches!(expected_type, "uint32" | "uint64" | "fixed32" | "fixed64")
}

/// `TypeValidator.validate_field` — `true`, or the reference's
/// `TypeValidationError`.
pub fn validate_field_type(
    field_name: &str,
    value: &Value,
    expected_type: &str,
) -> Result<bool, crate::error::EngineError> {
    use crate::error::EngineError;

    // Allow nil for optional fields
    if value.is_nil() {
        return Ok(true);
    }

    let Some(classes) = valid_classes(expected_type) else {
        return Err(EngineError::Validation(format!(
            "Unknown type '{expected_type}'"
        )));
    };

    if !classes.iter().any(|class| value_is_a(value, class)) {
        return Err(EngineError::Validation(format!(
            "Field '{field_name}' expected {expected_type}, got {}",
            value.class_name()
        )));
    }

    // Additional range validation for numeric types
    if numeric_type(expected_type) {
        validate_numeric_range(field_name, value, expected_type)?;
    }

    Ok(true)
}

/// `TypeValidator.validate_message` — the per-field errors, with the
/// reference's rescue-and-collect behaviour.
pub fn validate_message_types(fields: &[Field], type_schema: &RbMap) -> Vec<String> {
    let mut errors = Vec::new();

    for field in fields {
        // `next unless schema.key?(field.name)`
        let Some(expected) = type_schema.get_str(&field.name) else {
            continue;
        };

        let expected_type = match expected {
            Value::Symbol(name) => name.clone(),
            // A non-Symbol schema value reaches `VALID_TYPES[...]` as
            // itself and is reported as an unknown type.
            other => other.to_s(),
        };

        // The reference collects the exception's message, not its class.
        if let Err(error) = validate_field_type(&field.name, &field.value, &expected_type) {
            errors.push(error.message().to_string());
        }
    }

    errors
}

/// `TypeValidator#validate_numeric_range`
fn validate_numeric_range(
    field_name: &str,
    value: &Value,
    expected_type: &str,
) -> Result<(), crate::error::EngineError> {
    // `return unless value.is_a?(Numeric)`
    if !value.is_numeric() {
        return Ok(());
    }

    match expected_type {
        "int32" | "sint32" | "sfixed32" => {
            validate_range(field_name, value, -(2i128.pow(31)), 2i128.pow(31) - 1)
        }
        "int64" | "sint64" | "sfixed64" => {
            validate_range(field_name, value, -(2i128.pow(63)), 2i128.pow(63) - 1)
        }
        "uint32" | "fixed32" => validate_range(field_name, value, 0, 2i128.pow(32) - 1),
        "uint64" | "fixed64" => validate_range(field_name, value, 0, 2i128.pow(64) - 1),
        _ => Ok(()),
    }
}

/// `TypeValidator#validate_range`
fn validate_range(
    field_name: &str,
    value: &Value,
    min: i128,
    max: i128,
) -> Result<(), crate::error::EngineError> {
    use crate::error::EngineError;

    let number = match value {
        Value::Int(number) => *number,
        Value::Float(float) => {
            // A Float never lands outside these integer ranges in the
            // way the reference's `between?` reports, except for
            // non-finite values.
            if float.is_finite() {
                return Ok(());
            }
            return Err(EngineError::Validation(format!(
                "Field '{field_name}' value {float} out of range [{min}, {max}]"
            )));
        }
        _ => return Ok(()),
    };

    if (min..=max).contains(&number) {
        return Ok(());
    }

    Err(EngineError::Validation(format!(
        "Field '{field_name}' value {number} out of range [{min}, {max}]"
    )))
}

/// `Models::FieldDefinition#valid_value?`
fn valid_value(field_def: &FieldDef, value: &Value) -> bool {
    // `return true if value.nil? && optional?`
    if value.is_nil() && field_def.optional() {
        return true;
    }

    let in_range = |min: i128, max_exclusive: i128| match value {
        Value::Int(number) => *number >= min && *number < max_exclusive,
        _ => false,
    };

    match field_def.type_.as_str() {
        "string" => value.is_string(),
        "int32" | "sint32" | "sfixed32" => {
            value.is_integer() && in_range(-(2i128.pow(31)), 2i128.pow(31))
        }
        "int64" | "sint64" | "sfixed64" => in_range(-(2i128.pow(63)), 2i128.pow(63)),
        "uint32" | "fixed32" => in_range(0, 2i128.pow(32)),
        "uint64" | "fixed64" => in_range(0, 2i128.pow(64)),
        "float" | "double" => value.is_numeric(),
        "bool" => value.is_bool(),
        "bytes" => value.is_string(),
        // Message type - allow a Hash or a Message object
        _ => value.is_hash(),
    }
}

/// Validates Protocol Buffer messages against proto3 schemas
/// (`Validators::SchemaValidator`).
#[derive(Debug, Clone, Copy)]
pub struct SchemaValidator<'a> {
    schema: &'a Schema,
}

impl<'a> SchemaValidator<'a> {
    /// `SchemaValidator.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        SchemaValidator { schema }
    }

    /// `#validate(message, message_type = nil)` — the list of errors.
    pub fn validate(
        &self,
        fields: &[Field],
        message_type: Option<&str>,
    ) -> Result<Vec<String>, crate::error::EngineError> {
        let mut errors = Vec::new();

        // Find the message definition
        let msg_def = match self.find_message_definition(message_type) {
            Some(msg_def) => msg_def,
            None => {
                return Ok(vec![format!(
                    "Unknown message type: {}",
                    message_type.unwrap_or_default()
                )])
            }
        };

        // Validate each field in the message
        for field in fields {
            errors.extend(self.validate_field(field, msg_def)?);
        }

        // Check for required fields
        errors.extend(self.check_required_fields(fields, msg_def));

        Ok(errors)
    }

    /// `#find_message_definition`
    fn find_message_definition(&self, type_name: Option<&str>) -> Option<&MessageDef> {
        if type_name.is_none() && self.schema.messages.len() == 1 {
            return Some(&self.schema.messages[0]);
        }

        self.schema.find_message(type_name)
    }

    /// `#validate_field`
    fn validate_field(
        &self,
        field: &Field,
        msg_def: &MessageDef,
    ) -> Result<Vec<String>, crate::error::EngineError> {
        let mut errors = Vec::new();

        // Check if the field exists in the schema
        let Some(field_def) = msg_def.find_field(&field.name) else {
            errors.push(format!(
                "Unknown field '{}' in message '{}'",
                field.name, msg_def.name
            ));
            return Ok(errors);
        };

        // Validate the field value type
        if !valid_value(field_def, &field.value) {
            errors.push(format!(
                "Invalid value for field '{}': expected {}, got {}",
                field.name,
                field_def.type_,
                field.value.class_name()
            ));
        }

        // Validate nested messages recursively
        if field.message_field() && field_def.message_type() {
            let nested_msg = field.as_message()?;

            if let Some(nested_def) = self.schema.find_message(Some(&field_def.type_)) {
                let _ = nested_def;
                let nested_errors = self.validate(nested_msg, Some(&field_def.type_))?;
                errors.extend(
                    nested_errors
                        .into_iter()
                        .map(|error| format!("  {}.{}", field.name, error)),
                );
            }
        }

        Ok(errors)
    }

    /// `#check_required_fields`
    fn check_required_fields(&self, fields: &[Field], msg_def: &MessageDef) -> Vec<String> {
        let mut errors = Vec::new();

        // In proto3 all fields are optional unless explicitly marked.
        for field_def in &msg_def.fields {
            if !field_def.required() {
                continue;
            }

            if Field::find(fields, &field_def.name).is_none() {
                errors.push(format!(
                    "Required field '{}' missing in {}",
                    field_def.name, msg_def.name
                ));
            }
        }

        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::EngineError;
    use crate::proto3::Schema as Proto3Schema;
    use crate::value::{Enc, MapKey};

    fn field_def(name: &str, type_: &str, label: Option<&str>) -> FieldDef {
        FieldDef {
            name: name.to_string(),
            number: Some(1),
            type_: type_.to_string(),
            label: label.map(str::to_string),
            map: false,
        }
    }

    fn schema(fields: Vec<FieldDef>) -> Proto3Schema {
        Proto3Schema {
            messages: vec![MessageDef {
                name: "Person".to_string(),
                fields,
            }],
        }
    }

    #[test]
    fn a_valid_message_has_no_errors() {
        let schema = schema(vec![
            field_def("id", "int32", None),
            field_def("name", "string", None),
        ]);
        let message = vec![
            Field::new("id", Value::Int(1)),
            Field::new("name", Value::Str(b"a".to_vec(), Enc::Utf8)),
        ];

        assert!(SchemaValidator::new(&schema)
            .validate(&message, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn errors_carry_the_reference_wording() {
        let schema = schema(vec![field_def("id", "int32", None)]);
        let message = vec![
            Field::new("unknown", Value::Int(1)),
            Field::new("id", Value::Str(b"x".to_vec(), Enc::Utf8)),
        ];

        assert_eq!(
            SchemaValidator::new(&schema)
                .validate(&message, None)
                .unwrap(),
            vec![
                "Unknown field 'unknown' in message 'Person'".to_string(),
                "Invalid value for field 'id': expected int32, got String".to_string(),
            ]
        );
    }

    #[test]
    fn an_unknown_message_type_reports_the_name() {
        let schema = Schema::default();
        assert_eq!(
            SchemaValidator::new(&schema)
                .validate(&[], Some("Nope"))
                .unwrap(),
            vec!["Unknown message type: Nope".to_string()]
        );
    }

    #[test]
    fn required_fields_are_checked() {
        let schema = schema(vec![field_def("id", "int32", Some("required"))]);
        assert_eq!(
            SchemaValidator::new(&schema).validate(&[], None).unwrap(),
            vec!["Required field 'id' missing in Person".to_string()]
        );
    }

    #[test]
    fn nested_errors_are_prefixed_with_the_field_name() {
        let schema = Proto3Schema {
            messages: vec![
                MessageDef {
                    name: "Outer".to_string(),
                    fields: vec![field_def("inner", "Inner", None)],
                },
                MessageDef {
                    name: "Inner".to_string(),
                    fields: vec![field_def("id", "int32", None)],
                },
            ],
        };

        let message = vec![Field::new(
            "inner",
            Value::Message(vec![Field::new("bogus", Value::Int(1))]),
        )];

        assert_eq!(
            SchemaValidator::new(&schema)
                .validate(&message, Some("Outer"))
                .unwrap(),
            vec!["  inner.Unknown field 'bogus' in message 'Inner'".to_string()]
        );
    }

    #[test]
    fn scalar_ranges_match_the_reference() {
        let int32 = field_def("id", "int32", None);
        assert!(valid_value(&int32, &Value::Int(0)));
        assert!(valid_value(&int32, &Value::Int(2i128.pow(31) - 1)));
        assert!(!valid_value(&int32, &Value::Int(2i128.pow(31))));
        assert!(!valid_value(&int32, &Value::Int(-2i128.pow(31) - 1)));

        let uint64 = field_def("big", "uint64", None);
        assert!(valid_value(&uint64, &Value::Int(2i128.pow(64) - 1)));
        assert!(!valid_value(&uint64, &Value::Int(2i128.pow(64))));
        assert!(!valid_value(&uint64, &Value::Int(-1)));

        let float = field_def("ratio", "double", None);
        assert!(valid_value(&float, &Value::Float(1.5)));
        assert!(valid_value(&float, &Value::Int(1)));
        assert!(!valid_value(&float, &Value::Str(b"1".to_vec(), Enc::Utf8)));

        let flag = field_def("on", "bool", None);
        assert!(valid_value(&flag, &Value::Bool(false)));
        assert!(!valid_value(&flag, &Value::Int(0)));

        let message = field_def("nested", "Inner", None);
        assert!(valid_value(&message, &Value::Message(Vec::new())));
        assert!(valid_value(&message, &Value::Map(RbMap::default())));
        assert!(!valid_value(&message, &Value::Int(1)));

        // A nil value passes only when the field is optional.
        assert!(valid_value(&int32, &Value::Nil));
        let required = field_def("id", "int32", Some("required"));
        assert!(!valid_value(&required, &Value::Nil));
    }

    #[test]
    fn type_validation_accepts_the_documented_classes() {
        assert!(validate_field_type("f", &Value::Nil, "int32").unwrap());
        assert!(validate_field_type("f", &Value::Int(5), "int32").unwrap());
        assert!(validate_field_type("f", &Value::Float(5.0), "float").unwrap());
        assert!(validate_field_type("f", &Value::Int(5), "float").unwrap());
        assert!(validate_field_type("f", &Value::Bool(false), "bool").unwrap());
        assert!(validate_field_type("f", &Value::Str(b"x".to_vec(), Enc::Utf8), "bytes").unwrap());
    }

    #[test]
    fn type_validation_rejects_with_the_reference_messages() {
        assert_eq!(
            validate_field_type("f", &Value::Str(b"x".to_vec(), Enc::Utf8), "int32")
                .unwrap_err()
                .to_string(),
            "Unibuf::TypeValidationError: Field 'f' expected int32, got String"
        );
        assert_eq!(
            validate_field_type("f", &Value::Int(5), "nope").unwrap_err(),
            EngineError::Validation("Unknown type 'nope'".to_string())
        );
        assert_eq!(
            validate_field_type("count", &Value::Int(2i128.pow(31)), "int32")
                .unwrap_err()
                .to_string(),
            "Unibuf::TypeValidationError: Field 'count' value 2147483648 out of range [-2147483648, 2147483647]"
        );
        assert_eq!(
            validate_field_type("count", &Value::Int(-1), "uint32")
                .unwrap_err()
                .to_string(),
            "Unibuf::TypeValidationError: Field 'count' value -1 out of range [0, 4294967295]"
        );
    }

    #[test]
    fn type_classification_matches_the_reference() {
        assert!(numeric_type("float"));
        assert!(!numeric_type("bool"));
        assert!(signed_type("int8".to_string().as_str()) == false);
        assert!(signed_type("sfixed64"));
        assert!(unsigned_type("fixed32"));
        assert!(!unsigned_type("int32"));
    }

    #[test]
    fn validate_message_collects_errors_and_skips_unlisted_fields() {
        let mut type_schema = RbMap::default();
        type_schema.entries.push((
            MapKey::Str("id".to_string()),
            Value::Symbol("int32".to_string()),
        ));

        let fields = vec![
            Field::new("id", Value::Str(b"x".to_vec(), Enc::Utf8)),
            Field::new("unlisted", Value::Str(b"x".to_vec(), Enc::Utf8)),
        ];

        assert_eq!(
            validate_message_types(&fields, &type_schema),
            vec!["Field 'id' expected int32, got String".to_string()]
        );
    }

    #[test]
    fn the_error_message_is_the_exception_text() {
        // Ruby only ever sees the message: the class is carried by the
        // exception the binding raises.
        let error = validate_field_type("f", &Value::Int(1), "nope").unwrap_err();
        assert_eq!(error.message(), "Unknown type 'nope'");
    }
}
