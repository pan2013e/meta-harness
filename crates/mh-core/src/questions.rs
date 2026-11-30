use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    pub message: String,
    pub fields: Vec<QuestionField>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionField {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: QuestionFieldKind,
    pub required: bool,
    pub choices: Vec<QuestionChoice>,
    pub default: Option<Value>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionFieldKind {
    Text,
    Boolean,
    Number,
    Integer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionChoice {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionAction {
    Accept,
    Decline,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionResponse {
    pub action: QuestionAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<BTreeMap<String, Value>>,
}

impl Question {
    pub fn from_form(message: &str, schema: &Value) -> Result<Self, String> {
        let message = message.trim();
        if message.is_empty() || message.chars().count() > 2_000 {
            return Err("Questions must contain 1 to 2,000 characters.".into());
        }
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .filter(|fields| fields.len() <= 16 && schema["type"] == "object")
            .ok_or("Provide a flat form with up to 16 fields.")?;
        let required = schema.get("required").and_then(Value::as_array);
        let mut fields = Vec::with_capacity(properties.len());
        for (key, field) in properties {
            let kind = match field["type"].as_str() {
                Some("string") => QuestionFieldKind::Text,
                None if field.get("oneOf").is_some() => QuestionFieldKind::Text,
                Some("boolean") => QuestionFieldKind::Boolean,
                Some("number") => QuestionFieldKind::Number,
                Some("integer") => QuestionFieldKind::Integer,
                _ => return Err("This form field type is unsupported.".into()),
            };
            let choices = field
                .get("oneOf")
                .or_else(|| field.get("enum"))
                .map(|values| {
                    values
                        .as_array()
                        .filter(|values| !values.is_empty() && values.len() <= 32)
                        .and_then(|values| {
                            values
                                .iter()
                                .map(|item| {
                                    let value = item.as_str().or_else(|| item["const"].as_str())?;
                                    let label = item["title"].as_str().unwrap_or(value);
                                    Some(QuestionChoice {
                                        value: value.into(),
                                        label: label.chars().take(250).collect(),
                                    })
                                })
                                .collect::<Option<Vec<_>>>()
                        })
                        .filter(|choices| {
                            choices.iter().all(|choice| {
                                !choice.value.trim().is_empty()
                                    && choice.value.chars().count() <= 250
                            })
                        })
                        .ok_or("Provide up to 32 short text choices.")
                })
                .transpose()?
                .unwrap_or_default();
            if !choices.is_empty() && !matches!(kind, QuestionFieldKind::Text) {
                return Err("Only text fields can have choices.".into());
            }
            if key.is_empty() || key.chars().count() > 100 {
                return Err("Form field names must contain 1 to 100 characters.".into());
            }
            let min_length = field["minLength"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok());
            let max_length = field["maxLength"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok());
            if min_length.is_some_and(|min| min > max_length.unwrap_or(4_000).min(4_000)) {
                return Err("The form's text length limits cannot be satisfied.".into());
            }
            let mut input = QuestionField {
                key: key.clone(),
                label: field["title"]
                    .as_str()
                    .unwrap_or(key)
                    .chars()
                    .take(150)
                    .collect(),
                description: field["description"]
                    .as_str()
                    .map(|text| text.chars().take(500).collect()),
                kind,
                required: required.is_some_and(|keys| keys.iter().any(|item| item == key)),
                choices,
                min_length,
                max_length,
                minimum: field["minimum"].as_f64(),
                maximum: field["maximum"].as_f64(),
                default: None,
            };
            input.default = field
                .get("default")
                .filter(|value| input.accepts(value))
                .cloned();
            fields.push(input);
        }
        Ok(Self {
            message: message.into(),
            fields,
        })
    }

    pub fn validate(&self, response: &mut QuestionResponse) -> Result<(), String> {
        if response.action != QuestionAction::Accept {
            response.content = None;
            return Ok(());
        }
        let content = response.content.get_or_insert_with(BTreeMap::new);
        if content
            .keys()
            .any(|key| !self.fields.iter().any(|field| &field.key == key))
        {
            return Err("The answer contains an unknown field.".into());
        }
        for field in &self.fields {
            if let Some(value) = content.get(&field.key) {
                if !field.accepts(value) {
                    return Err(format!("Enter a valid answer for {}.", field.label));
                }
            } else if field.required {
                return Err(format!("Answer {} before sending.", field.label));
            }
        }
        Ok(())
    }
}

impl QuestionField {
    fn accepts(&self, value: &Value) -> bool {
        match self.kind {
            QuestionFieldKind::Text => value.as_str().is_some_and(|text| {
                let len = text.chars().count();
                len <= 4_000
                    && self.min_length.is_none_or(|min| len >= min)
                    && self.max_length.is_none_or(|max| len <= max)
                    && (self.choices.is_empty()
                        || self.choices.iter().any(|choice| choice.value == text))
            }),
            QuestionFieldKind::Boolean => value.is_boolean(),
            QuestionFieldKind::Integer | QuestionFieldKind::Number => {
                value.as_f64().is_some_and(|number| {
                    (!matches!(self.kind, QuestionFieldKind::Integer) || number.fract() == 0.0)
                        && self.minimum.is_none_or(|min| number >= min)
                        && self.maximum.is_none_or(|max| number <= max)
                })
            }
        }
    }
}
