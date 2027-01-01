// SPDX-License-Identifier: Apache-2.0

//! Reads the YAML header of a definition file.
//!
//! The header uses the same YAML syntax as Claude Code, so a file copied from
//! Claude Code reads the same way in both tools. Input that YAML would read
//! two ways, or that a definition cannot use as text, is refused here.

use std::collections::BTreeMap;

use saphyr::{LoadableYamlNode, Scalar, Yaml};

const TAB: char = '\t';
const NOT_A_MAPPING: &str = "the header must be `key: value` lines";
const KEY_NOT_TEXT: &str = "every header key must be text";
const ONE_DOCUMENT: &str = "the header must hold one YAML document";
const TAB_INDENT: &str = "a tab cannot indent a header line; use spaces";

/// One header value, reduced to what a definition can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    /// A key with no value, as in `tools:` followed by nothing.
    Empty,
    Text(String),
    Flag(bool),
    /// A YAML list whose items are all text.
    List(Vec<String>),
    /// Any other value. The name says what it is, for an error message.
    Other(&'static str),
}

impl Value {
    /// What the value is, in words, for an error message.
    pub(crate) const fn kind(&self) -> &'static str {
        match self {
            Self::Empty => "nothing",
            Self::Text(_) => "text",
            Self::Flag(_) => "true or false",
            Self::List(_) => "a list of text",
            Self::Other(kind) => kind,
        }
    }
}

/// The keys and values of one header.
#[derive(Debug, Default)]
pub(crate) struct Header(BTreeMap<String, Value>);

impl Header {
    /// Removes `key` and returns its value, so a key is read at most once.
    pub(crate) fn take(&mut self, key: &str) -> Option<Value> {
        self.0.remove(key)
    }

    /// The keys no reader took, in alphabetical order.
    pub(crate) fn into_keys(self) -> impl Iterator<Item = String> {
        self.0.into_keys()
    }
}

/// Reads the header text.
///
/// # Errors
/// Returns a message naming what to fix when the text is not one YAML mapping
/// with text keys, or when it has a tab indent, a tag Coda cannot read, or a
/// duplicate key.
pub(crate) fn read(text: &str) -> Result<Header, String> {
    if text.lines().any(indented_with_tab) {
        return Err(TAB_INDENT.to_owned());
    }
    let documents = Yaml::load_from_str(text).map_err(|error| error.to_string())?;
    match documents.as_slice() {
        [] => Ok(Header::default()),
        [document] => mapping(document),
        _ => Err(ONE_DOCUMENT.to_owned()),
    }
}

fn indented_with_tab(line: &str) -> bool {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .any(|c| c == TAB)
}

fn mapping(document: &Yaml) -> Result<Header, String> {
    let Yaml::Mapping(entries) = document else {
        return Err(NOT_A_MAPPING.to_owned());
    };
    let mut header = Header::default();
    for (key, value) in entries {
        let Yaml::Value(Scalar::String(key)) = key else {
            return Err(KEY_NOT_TEXT.to_owned());
        };
        header.0.insert(key.to_string(), value_of(value));
    }
    Ok(header)
}

fn value_of(value: &Yaml) -> Value {
    match value {
        Yaml::Value(Scalar::Null) => Value::Empty,
        Yaml::Value(Scalar::String(text)) => Value::Text(text.to_string()),
        Yaml::Value(Scalar::Boolean(flag)) => Value::Flag(*flag),
        Yaml::Value(Scalar::Integer(_) | Scalar::FloatingPoint(_)) => Value::Other("a number"),
        Yaml::Sequence(items) => list_of(items),
        Yaml::Mapping(_) => Value::Other("a mapping"),
        Yaml::Tagged(..) => Value::Other("a value with a tag"),
        _ => Value::Other("a value Coda cannot read"),
    }
}

fn list_of(items: &[Yaml]) -> Value {
    let texts: Option<Vec<String>> = items
        .iter()
        .map(|item| match item {
            Yaml::Value(Scalar::String(text)) => Some(text.to_string()),
            _ => None,
        })
        .collect();
    match texts {
        Some(texts) => Value::List(texts),
        None => Value::Other("a list with a value that is not text"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scalar_reads_as_text() {
        // Arrange
        let text = "name: scout\n";

        // Act
        let mut header = read(text).unwrap();

        // Assert
        assert_eq!(header.take("name"), Some(Value::Text("scout".to_owned())));
    }

    #[test]
    fn a_plain_list_reads_as_a_list_of_text() {
        // Arrange
        let text = "tools: [Read, \"Edit\"]\n";

        // Act
        let mut header = read(text).unwrap();

        // Assert
        assert_eq!(
            header.take("tools"),
            Some(Value::List(vec!["Read".to_owned(), "Edit".to_owned()]))
        );
    }

    #[test]
    fn a_key_with_nothing_after_it_is_empty() {
        // Arrange
        let text = "tools:\n";

        // Act
        let mut header = read(text).unwrap();

        // Assert
        assert_eq!(header.take("tools"), Some(Value::Empty));
    }

    #[test]
    fn a_taken_key_is_gone() {
        // Arrange
        let mut header = read("name: scout\n").unwrap();

        // Act
        header.take("name");

        // Assert
        assert_eq!(header.take("name"), None);
    }

    #[test]
    fn a_header_that_is_not_a_mapping_is_refused() {
        // Act
        let result = read("just words\n");

        // Assert
        assert_eq!(result.unwrap_err(), NOT_A_MAPPING);
    }

    #[test]
    fn a_tab_that_indents_a_line_is_refused() {
        // Act
        let result = read("name: scout\n\tdescription: x\n");

        // Assert
        assert_eq!(result.unwrap_err(), TAB_INDENT);
    }

    #[test]
    fn a_header_with_two_documents_is_refused() {
        // Act
        let result = read("a: 1\n---\nb: 2\n");

        // Assert
        assert_eq!(result.unwrap_err(), ONE_DOCUMENT);
    }

    #[test]
    fn a_deeply_nested_value_does_not_overflow_the_stack() {
        // Arrange
        const DEPTH: usize = 30_000;
        let text = format!("name: {}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));

        // Act
        let header = read(&text);

        // Assert
        let refused = match header {
            Err(_) => true,
            Ok(mut header) => matches!(header.take("name"), Some(Value::Other(_))),
        };
        assert!(refused);
    }
}
