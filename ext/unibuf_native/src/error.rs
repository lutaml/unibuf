//! The error contract, mirrored from the Ruby reference implementation
//! in `lib/unibuf/errors.rb`.
//!
//! The engines return [`EngineError`] values; the magnus binding in
//! `lib.rs` maps each variant onto the Ruby exception class the Ruby
//! implementation raises for the same condition, so both tiers share
//! one observable contract.

/// A failed engine operation. The payload is the Ruby exception's
/// message, verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// `ArgumentError` — a precondition the Ruby entry point checks.
    Argument(String),
    /// `Unibuf::ParseError` — malformed binary input.
    Parse(String),
    /// `Unibuf::SerializationError` — data that cannot be encoded.
    Serialization(String),
    /// `Unibuf::TypeCoercionError` — a value of the wrong shape.
    TypeCoercion(String),
    /// `Unibuf::TypeValidationError` — a field value out of contract.
    Validation(String),
    /// `TypeError` — a Ruby value that cannot convert.
    Type(String),
    /// `NoMethodError` — a Ruby value missing the method the
    /// reference implementation calls on it.
    NoMethod(String),
    /// `RuntimeError` — the reference implementation's bare `raise`.
    Runtime(String),
}

impl EngineError {
    /// The Ruby exception's message, without the class name.
    pub fn message(&self) -> &str {
        match self {
            EngineError::Argument(message)
            | EngineError::Parse(message)
            | EngineError::Serialization(message)
            | EngineError::TypeCoercion(message)
            | EngineError::Validation(message)
            | EngineError::Type(message)
            | EngineError::NoMethod(message)
            | EngineError::Runtime(message) => message,
        }
    }

    /// Build a [`EngineError::Parse`] message.
    pub fn parse(message: impl Into<String>) -> Self {
        EngineError::Parse(message.into())
    }

    /// Build a [`EngineError::Serialization`] message.
    pub fn serialization(message: impl Into<String>) -> Self {
        EngineError::Serialization(message.into())
    }
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, message) = match self {
            EngineError::Argument(m) => ("ArgumentError", m),
            EngineError::Parse(m) => ("Unibuf::ParseError", m),
            EngineError::Serialization(m) => ("Unibuf::SerializationError", m),
            EngineError::TypeCoercion(m) => ("Unibuf::TypeCoercionError", m),
            EngineError::Validation(m) => ("Unibuf::TypeValidationError", m),
            EngineError::Type(m) => ("TypeError", m),
            EngineError::NoMethod(m) => ("NoMethodError", m),
            EngineError::Runtime(m) => ("RuntimeError", m),
        };
        write!(f, "{kind}: {message}")
    }
}

impl std::error::Error for EngineError {}

#[cfg(test)]
mod tests {
    use super::EngineError;

    #[test]
    fn displays_the_ruby_class_and_message() {
        let err = EngineError::parse("Unsupported wire type: 3");
        assert_eq!(
            err.to_string(),
            "Unibuf::ParseError: Unsupported wire type: 3"
        );
    }
}
