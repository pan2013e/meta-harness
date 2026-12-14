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
    #[serde(default)]
    pub allow_custom: bool,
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
                None if field.get("oneOf").is_some() || field.get("anyOf").is_some() => {
                    QuestionFieldKind::Text
                }
                Some("boolean") => QuestionFieldKind::Boolean,
                Some("number") => QuestionFieldKind::Number,
                Some("integer") => QuestionFieldKind::Integer,
                _ => return Err("This form field type is unsupported.".into()),
            };
            let mut allow_custom = field["x-allow-custom"].as_bool().unwrap_or(false);
            let choices = field
                .get("oneOf")
                .or_else(|| field.get("anyOf"))
                .or_else(|| field.get("enum"))
                .map(|values| {
                    let array = values
                        .as_array()
                        .filter(|values| !values.is_empty())
                        .ok_or("Provide up to 32 short text choices.")?;
                    let mut parsed = Vec::new();
                    for item in array {
                        if let Some(value) = item.as_str().or_else(|| item["const"].as_str()) {
                            let label = item["title"].as_str().unwrap_or(value);
                            parsed.push(QuestionChoice {
                                value: value.into(),
                                label: label.chars().take(250).collect(),
                            });
                        } else if let Some(sub_enum) = item.get("enum").and_then(Value::as_array) {
                            for entry in sub_enum {
                                let value = entry
                                    .as_str()
                                    .ok_or("Provide up to 32 short text choices.")?;
                                parsed.push(QuestionChoice {
                                    value: value.into(),
                                    label: value.chars().take(250).collect(),
                                });
                            }
                        } else if item["type"].as_str() == Some("string") {
                            allow_custom = true;
                        } else {
                            return Err("Provide up to 32 short text choices.");
                        }
                    }
                    if parsed.is_empty()
                        || parsed.len() > 32
                        || !parsed.iter().all(|choice| {
                            !choice.value.trim().is_empty() && choice.value.chars().count() <= 250
                        })
                    {
                        return Err("Provide up to 32 short text choices.");
                    }
                    Ok(parsed)
                })
                .transpose()?
                .unwrap_or_default();
            if !choices.is_empty() && !matches!(kind, QuestionFieldKind::Text) {
                return Err("Only text fields can have choices.".into());
            }
            if choices.is_empty() {
                allow_custom = false;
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
            let minimum = field["minimum"].as_f64();
            let maximum = field["maximum"].as_f64();
            if matches!(kind, QuestionFieldKind::Number | QuestionFieldKind::Integer)
                && minimum.zip(maximum).is_some_and(|(min, max)| min > max)
            {
                return Err("The form's numeric range limits cannot be satisfied.".into());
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
                allow_custom,
                min_length,
                max_length,
                minimum,
                maximum,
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
                        || self.allow_custom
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn from_form_rejects_impossible_bounds_and_filters_invalid_defaults() {
        let bad_len = json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "minLength": 10, "maxLength": 5 }
            }
        });
        assert!(Question::from_form("Choose", &bad_len).is_err());

        let bad_range = json!({
            "type": "object",
            "properties": {
                "count": { "type": "integer", "minimum": 10, "maximum": 2 }
            }
        });
        assert!(Question::from_form("Choose", &bad_range).is_err());

        let valid = json!({
            "type": "object",
            "required": ["env"],
            "properties": {
                "env": {
                    "type": "string",
                    "minimum": 10,
                    "maximum": 2,
                    "oneOf": [
                        { "const": "dev", "title": "Development" },
                        { "const": "prod", "title": "Production" }
                    ],
                    "default": "staging"
                },
                "retries": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 5,
                    "default": 3
                }
            }
        });
        let q = Question::from_form("Deploy config", &valid).unwrap();
        let env = q.fields.iter().find(|f| f.key == "env").unwrap();
        assert!(env.required);
        assert_eq!(env.choices.len(), 2);
        assert_eq!(env.default, None);
        let retries = q.fields.iter().find(|f| f.key == "retries").unwrap();
        assert_eq!(retries.default, Some(json!(3)));
    }

    #[test]
    fn validate_enforces_required_bounds_and_non_accept_clears_content() {
        let schema = json!({
            "type": "object",
            "required": ["mode"],
            "properties": {
                "mode": { "type": "string", "enum": ["fast", "safe"] },
                "limit": { "type": "integer", "minimum": 1, "maximum": 10 }
            }
        });
        let q = Question::from_form("Settings", &schema).unwrap();

        let mut missing_required = QuestionResponse {
            action: QuestionAction::Accept,
            content: Some(BTreeMap::new()),
        };
        assert!(q.validate(&mut missing_required).is_err());

        let mut bad_fraction = QuestionResponse {
            action: QuestionAction::Accept,
            content: Some(BTreeMap::from([
                ("mode".into(), json!("fast")),
                ("limit".into(), json!(2.5)),
            ])),
        };
        assert!(q.validate(&mut bad_fraction).is_err());

        let mut out_of_range = QuestionResponse {
            action: QuestionAction::Accept,
            content: Some(BTreeMap::from([
                ("mode".into(), json!("fast")),
                ("limit".into(), json!(20)),
            ])),
        };
        assert!(q.validate(&mut out_of_range).is_err());

        let mut declined = QuestionResponse {
            action: QuestionAction::Decline,
            content: Some(BTreeMap::from([("mode".into(), json!("fast"))])),
        };
        q.validate(&mut declined).unwrap();
        assert_eq!(declined.content, None);
    }

    #[test]
    fn allow_custom_accepts_choice_or_free_text_and_respects_bounds() {
        let schema = json!({
            "type": "object",
            "required": ["strategy"],
            "properties": {
                "strategy": {
                    "type": "string",
                    "enum": ["canary", "blue-green"],
                    "x-allow-custom": true,
                    "minLength": 1
                },
                "region": {
                    "anyOf": [
                        { "const": "us-east", "title": "US East" },
                        { "const": "eu-west", "title": "EU West" },
                        { "type": "string" }
                    ]
                }
            }
        });
        let q = Question::from_form("Rollout", &schema).unwrap();
        let strategy = q.fields.iter().find(|f| f.key == "strategy").unwrap();
        assert!(strategy.allow_custom);
        assert_eq!(strategy.choices.len(), 2);
        let region = q.fields.iter().find(|f| f.key == "region").unwrap();
        assert!(region.allow_custom);
        assert_eq!(region.choices.len(), 2);

        let mut custom = QuestionResponse {
            action: QuestionAction::Accept,
            content: Some(BTreeMap::from([
                ("strategy".into(), json!("staged-by-team")),
                ("region".into(), json!("ap-northeast")),
            ])),
        };
        q.validate(&mut custom).unwrap();

        let mut empty_custom = QuestionResponse {
            action: QuestionAction::Accept,
            content: Some(BTreeMap::from([("strategy".into(), json!(""))])),
        };
        assert!(q.validate(&mut empty_custom).is_err());
    }
}
