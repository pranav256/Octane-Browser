use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub tool: String,
    #[serde(default = "empty_args")]
    pub arguments: Value,
}

fn empty_args() -> Value {
    serde_json::json!({})
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Read,
    Confirm,
    Deny,
}

pub fn classify(tool: &str) -> Decision {
    match tool {
        "browser_tabs" | "browser_read" | "browser_switch_tab" | "browser_scroll"
        | "browser_wait" => Decision::Read,
        "browser_navigate" | "browser_new_tab" | "browser_click" | "browser_fill"
        | "browser_select" | "browser_close_tab" => Decision::Confirm,
        _ => Decision::Deny,
    }
}

pub fn validate(action: &Action) -> Result<(), String> {
    if classify(&action.tool) == Decision::Deny {
        return Err("This tool is not permitted.".into());
    }
    let args = action
        .arguments
        .as_object()
        .ok_or("Arguments must be an object.")?;
    let allowed: &[&str] = match action.tool.as_str() {
        "browser_switch_tab" | "browser_close_tab" => &["tabId"],
        "browser_navigate" | "browser_new_tab" => &["url"],
        "browser_click" => &["reference"],
        "browser_fill" => &["reference", "text"],
        "browser_select" => &["reference", "value"],
        "browser_scroll" => &["direction", "pages"],
        "browser_wait" => &["url", "text", "timeoutMs"],
        _ => &[],
    };
    if args.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Unexpected tool argument.".into());
    }
    match action.tool.as_str() {
        "browser_navigate" | "browser_new_tab" => {
            crate::engine::web_url(
                args.get("url")
                    .and_then(Value::as_str)
                    .ok_or("url is required.")?,
            )?;
        }
        "browser_switch_tab" | "browser_close_tab" => {
            if args
                .get("tabId")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
                .is_none()
            {
                return Err("tabId must be a positive integer.".into());
            }
        }
        "browser_click" | "browser_fill" => {
            let reference = args
                .get("reference")
                .and_then(Value::as_str)
                .ok_or("reference is required; read the page first.")?;
            if reference.len() > 80
                || !reference.starts_with("o-")
                || !reference
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                return Err("Invalid element reference.".into());
            }
            if action.tool == "browser_fill" {
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("text is required.")?;
                if text.len() > 4000 {
                    return Err("Text exceeds the 4,000 byte limit.".into());
                }
            }
        }
        "browser_select" => {
            let reference = args
                .get("reference")
                .and_then(Value::as_str)
                .ok_or("reference is required; read the page first.")?;
            if reference.len() > 80
                || !reference.starts_with("o-")
                || !reference
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                return Err("Invalid element reference.".into());
            }
            let value = args
                .get("value")
                .and_then(Value::as_str)
                .ok_or("value is required.")?;
            if value.len() > 1000 {
                return Err("Option value exceeds the 1,000 byte limit.".into());
            }
        }
        "browser_scroll" => {
            let direction = args
                .get("direction")
                .and_then(Value::as_str)
                .ok_or("direction is required.")?;
            if !matches!(direction, "up" | "down") {
                return Err("direction must be up or down.".into());
            }
            if let Some(pages) = args.get("pages") {
                let pages = pages.as_f64().ok_or("pages must be a number.")?;
                if !(0.25..=3.0).contains(&pages) {
                    return Err("pages must be between 0.25 and 3.".into());
                }
            }
        }
        "browser_wait" => {
            let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
            let url = args.get("url").and_then(Value::as_str).unwrap_or_default();
            if text.is_empty() && url.is_empty() {
                return Err("Provide text or url to wait for.".into());
            }
            if text.len() > 1000 || url.len() > 8192 {
                return Err("Wait condition is too long.".into());
            }
            if let Some(timeout) = args.get("timeoutMs") {
                let timeout = timeout.as_u64().ok_or("timeoutMs must be an integer.")?;
                if !(100..=15_000).contains(&timeout) {
                    return Err("timeoutMs must be between 100 and 15000.".into());
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_and_consequential_actions_fail_closed() {
        assert_eq!(classify("shell"), Decision::Deny);
        assert_eq!(classify("browser_fill"), Decision::Confirm);
        assert_eq!(classify("browser_read"), Decision::Read);
        assert!(
            validate(&Action {
                tool: "browser_navigate".into(),
                arguments: serde_json::json!({"url":"file:///secret"})
            })
            .is_err()
        );
        assert!(
            validate(&Action {
                tool: "browser_read".into(),
                arguments: serde_json::json!({"script":"alert(1)"})
            })
            .is_err()
        );
        assert!(
            validate(&Action {
                tool: "browser_click".into(),
                arguments: serde_json::json!({"reference":"a');eval('x"})
            })
            .is_err()
        );
        assert!(
            validate(&Action {
                tool: "browser_scroll".into(),
                arguments: serde_json::json!({"direction":"sideways"})
            })
            .is_err()
        );
        assert!(
            validate(&Action {
                tool: "browser_wait".into(),
                arguments: serde_json::json!({"text":"ready","timeoutMs":15001})
            })
            .is_err()
        );
        assert!(
            validate(&Action {
                tool: "browser_switch_tab".into(),
                arguments: serde_json::json!({"tabId":0})
            })
            .is_err()
        );
        assert_eq!(classify("browser_select"), Decision::Confirm);
        assert_eq!(classify("browser_scroll"), Decision::Read);
    }
}
