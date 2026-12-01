use crate::config::ThinkingLevel;
use serde_json::{json, Value};
use url::Url;

pub(super) fn apply(body: &mut Value, url: &Url, level: ThinkingLevel) {
    let effort = match level {
        ThinkingLevel::Off => "none",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::ServiceDefault => return,
    };
    let host = url.host_str().unwrap_or_default();
    // Select a gateway's documented request format by its endpoint. Model
    // names on custom servers can be arbitrary aliases.
    match host {
        "openrouter.ai" => body["reasoning"] = json!({"effort": effort}),
        "open.bigmodel.cn" | "api.z.ai" | "api.deepseek.com" => {
            if level == ThinkingLevel::Off {
                body["thinking"] = json!({"type": "disabled"});
            } else {
                body["thinking"] = json!({"type": "enabled"});
                body["reasoning_effort"] = json!(effort);
            }
        }
        "dashscope.aliyuncs.com" | "dashscope-intl.aliyuncs.com" | "dashscope-us.aliyuncs.com"
            if level == ThinkingLevel::Off =>
        {
            body["enable_thinking"] = json!(false)
        }
        host if level == ThinkingLevel::Off && host.ends_with(".maas.aliyuncs.com") => {
            body["enable_thinking"] = json!(false);
        }
        "api.openai.com" => body["reasoning_effort"] = json!(effort),
        host if host.ends_with(".openai.azure.com") => body["reasoning_effort"] = json!(effort),
        _ if level == ThinkingLevel::Off => {
            // Custom chat-template endpoints can accept reasoning_effort=none
            // and still produce reasoning tokens. Switch off the template itself.
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        _ => body["reasoning_effort"] = json!(effort),
    }
}

pub(super) fn matches_rejection(bytes: &[u8]) -> bool {
    let message = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    [
        "reasoning_effort",
        "chat_template_kwargs",
        "enable_thinking",
        "reasoning.effort",
        "thinking.type",
        "\"thinking\"",
        "\"reasoning\"",
        "thinking mode",
        "思考模式",
        "思考强度",
    ]
    .iter()
    .any(|field| message.contains(field))
}

pub(super) fn reported_usage(reply: &Value) -> bool {
    reply
        .pointer("/usage/completion_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 0)
        || ["reasoning_content", "reasoning"].iter().any(|field| {
            reply["choices"][0]["message"][field]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sends_only_the_settings_for_the_selected_gateway() {
        for (host, off, high) in [
            (
                "example.test",
                json!({"chat_template_kwargs":{"enable_thinking":false}}),
                json!({"reasoning_effort":"high"}),
            ),
            (
                "api.openai.com",
                json!({"reasoning_effort":"none"}),
                json!({"reasoning_effort":"high"}),
            ),
            (
                "openrouter.ai",
                json!({"reasoning":{"effort":"none"}}),
                json!({"reasoning":{"effort":"high"}}),
            ),
            (
                "open.bigmodel.cn",
                json!({"thinking":{"type":"disabled"}}),
                json!({"thinking":{"type":"enabled"},"reasoning_effort":"high"}),
            ),
            (
                "dashscope.aliyuncs.com",
                json!({"enable_thinking":false}),
                json!({"reasoning_effort":"high"}),
            ),
            (
                "tenant.cn-beijing.maas.aliyuncs.com",
                json!({"enable_thinking":false}),
                json!({"reasoning_effort":"high"}),
            ),
            (
                "openrouter.ai.example.test",
                json!({"chat_template_kwargs":{"enable_thinking":false}}),
                json!({"reasoning_effort":"high"}),
            ),
        ] {
            let url = Url::parse(&format!("https://{host}/v1/chat/completions")).unwrap();
            for (level, expected) in [
                (ThinkingLevel::Off, off),
                (ThinkingLevel::High, high),
                (ThinkingLevel::ServiceDefault, json!({})),
            ] {
                let mut body = json!({});
                apply(&mut body, &url, level);
                assert_eq!(body, expected, "{host} {level:?}");
            }
        }
    }
}
