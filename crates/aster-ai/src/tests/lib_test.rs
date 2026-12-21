use super::*;
use reqwest::StatusCode;

#[test]
fn the_stream_withholds_its_tail_until_flushed() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = std::rc::Rc::clone(&seen);
    let mut held = HoldBack::new(move |s: &str| sink.borrow_mut().push_str(s));
    held.push(&"a".repeat(300));
    assert_eq!(seen.borrow().len(), 300 - STREAM_HOLD_BACK);
    held.flush();
    assert_eq!(seen.borrow().len(), 300);
}

#[test]
fn format_api_error_prefers_openrouter_upstream_message() {
    let body = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"kimi is temporarily rate-limited upstream. Please retry shortly.","provider_name":"Moonshot AI"}}}"#;
    let msg = format_api_error(StatusCode::TOO_MANY_REQUESTS, body);
    assert_eq!(
        msg,
        "rate limited (429): kimi is temporarily rate-limited upstream. Please retry shortly."
    );
}

#[test]
fn format_api_error_falls_back_to_error_message() {
    let body = r#"{"error":{"message":"invalid model id"}}"#;
    assert_eq!(
        format_api_error(StatusCode::BAD_REQUEST, body),
        "bad request (400): invalid model id"
    );
}

#[test]
fn format_api_error_labels_auth_failures() {
    let msg = format_api_error(StatusCode::UNAUTHORIZED, "");
    assert_eq!(msg, "authentication failed (check your API key) (401)");
}

#[test]
fn format_api_error_reads_the_cloudflare_envelope() {
    let body = r#"{"result":null,"success":false,"errors":[{"code":10000,"message":"Authentication error"}],"messages":[]}"#;
    assert_eq!(
        format_api_error(StatusCode::UNAUTHORIZED, body),
        "authentication failed (check your API key) (401): Authentication error"
    );
}

#[test]
fn format_api_error_uses_raw_body_when_not_json() {
    let msg = format_api_error(StatusCode::INTERNAL_SERVER_ERROR, "upstream down");
    assert_eq!(msg, "provider error (500): upstream down");
}

#[tokio::test]
async fn a_dns_failure_becomes_one_plain_sentence() {
    let err = reqwest::Client::new()
        .post("http://nonexistent.invalid/v1/chat/completions")
        .send()
        .await
        .expect_err(".invalid never resolves");
    assert!(err.is_connect());
    let msg = network_error("http://nonexistent.invalid", err.into()).to_string();
    assert_eq!(
        msg,
        "Couldn't reach nonexistent.invalid. Check your internet connection and try again."
    );
}

#[test]
fn a_catalog_entry_without_an_architecture_says_nothing_about_images() {
    let entry: ModelEntry = serde_json::from_str(r#"{"id":"local/model"}"#).unwrap();
    assert_eq!(ModelInfo::from(entry).takes_images, None);
}

#[test]
fn a_catalog_entry_reports_the_modalities_it_declares() {
    let body = r#"{"id":"openai/gpt-4o","architecture":{"input_modalities":["text","image"]}}"#;
    let entry: ModelEntry = serde_json::from_str(body).unwrap();
    assert_eq!(ModelInfo::from(entry).takes_images, Some(true));

    let body = r#"{"id":"deepseek/deepseek-chat","architecture":{"input_modalities":["text"]}}"#;
    let entry: ModelEntry = serde_json::from_str(body).unwrap();
    assert_eq!(ModelInfo::from(entry).takes_images, Some(false));
}

#[test]
fn an_empty_modality_list_is_a_declaration_of_nothing() {
    let body = r#"{"id":"x/y","architecture":{"input_modalities":[]}}"#;
    let entry: ModelEntry = serde_json::from_str(body).unwrap();
    assert_eq!(ModelInfo::from(entry).takes_images, None);
}

#[test]
fn only_an_error_that_names_the_images_is_worth_retrying_without_them() {
    assert!(rejected_images(&anyhow::anyhow!(
        "bad request (400): image exceeds 5 MB maximum"
    )));
    assert!(!rejected_images(&anyhow::anyhow!(
        "rate limited (429): slow down"
    )));
}

fn detail(kind: &str, index: u32) -> ReasoningDetail {
    ReasoningDetail {
        kind: kind.into(),
        format: Some("anthropic-claude-v1".into()),
        text: None,
        summary: None,
        data: None,
        signature: None,
        id: None,
        index: Some(index),
    }
}

#[test]
fn reasoning_fragments_without_index_merge_into_last_block() {
    let mut out = Vec::new();
    let kind = |text: &str, index: Option<u32>| ReasoningDetail {
        kind: "reasoning.text".into(),
        format: Some("anthropic-claude-v1".into()),
        text: Some(text.into()),
        summary: None,
        data: None,
        signature: None,
        id: None,
        index,
    };

    merge_reasoning(&mut out, kind("first block ", Some(0)));

    merge_reasoning(&mut out, kind("fragment a ", None));
    merge_reasoning(&mut out, kind("fragment b", None));

    assert_eq!(out.len(), 2, "indexed block and unindexed merged block");
    assert_eq!(out[0].text.as_deref(), Some("first block "));
    assert_eq!(out[1].text.as_deref(), Some("fragment a fragment b"));
}

#[test]
fn streamed_reasoning_fragments_sharing_an_index_rejoin_in_order() {
    let mut out = Vec::new();
    for chunk in ["the ", "config ", "is inert"] {
        merge_reasoning(
            &mut out,
            ReasoningDetail {
                text: Some(chunk.into()),
                ..detail("reasoning.text", 0)
            },
        );
    }
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].text.as_deref(), Some("the config is inert"));
}

#[test]
fn reasoning_blocks_at_different_indexes_stay_separate() {
    let mut out = Vec::new();
    merge_reasoning(
        &mut out,
        ReasoningDetail {
            text: Some("first".into()),
            ..detail("reasoning.text", 0)
        },
    );
    merge_reasoning(
        &mut out,
        ReasoningDetail {
            text: Some("second".into()),
            ..detail("reasoning.text", 1)
        },
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].text.as_deref(), Some("second"));
}

#[test]
fn a_late_signature_attaches_to_the_block_it_seals() {
    let mut out = Vec::new();
    merge_reasoning(
        &mut out,
        ReasoningDetail {
            text: Some("thinking".into()),
            ..detail("reasoning.text", 0)
        },
    );
    merge_reasoning(
        &mut out,
        ReasoningDetail {
            signature: Some("CAIS...".into()),
            ..detail("reasoning.text", 0)
        },
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].signature.as_deref(), Some("CAIS..."));
}

#[test]
fn only_unsealed_reasoning_survives_a_model_switch() {
    let plain = ReasoningDetail {
        text: Some("open reasoning".into()),
        ..detail("reasoning.text", 0)
    };
    let signed = ReasoningDetail {
        text: Some("open reasoning".into()),
        signature: Some("CAIS...".into()),
        ..detail("reasoning.text", 0)
    };
    let sealed = ReasoningDetail {
        data: Some("opaque".into()),
        ..detail("reasoning.encrypted", 0)
    };
    assert!(plain.portable());
    assert!(
        !signed.portable(),
        "a signature binds the block to its model"
    );
    assert!(!sealed.portable());
}

#[test]
fn a_sealed_block_reads_as_nothing_in_the_text_only_paths() {
    let sealed = ReasoningDetail {
        data: Some("opaque".into()),
        ..detail("reasoning.encrypted", 0)
    };
    assert_eq!(sealed.plain(), None);
    let summarized = ReasoningDetail {
        summary: Some("  checked the config  ".into()),
        ..detail("reasoning.summary", 0)
    };
    assert_eq!(summarized.plain(), Some("checked the config"));
}

fn fragment(
    index: usize,
    id: Option<&str>,
    name: Option<&str>,
    args: Option<&str>,
) -> ToolCallDelta {
    ToolCallDelta {
        index,
        id: id.map(str::to_string),
        extra_content: None,
        function: Some(crate::models::ToolCallFunctionDelta {
            name: name.map(str::to_string),
            arguments: args.map(str::to_string),
        }),
    }
}

#[test]
fn tool_call_fragments_with_the_same_index_and_id_merge_into_one() {
    let mut partials: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    merge_tool_call(
        &mut partials,
        fragment(0, Some("call_1"), Some("read"), Some("{\"a\"")),
    );
    merge_tool_call(&mut partials, fragment(0, None, None, Some(":1}")));
    assert_eq!(partials.len(), 1);
    let (index, slot) = partials.iter().next().unwrap();
    assert_eq!(*index, 0);
    assert_eq!(slot.id, "call_1");
    assert_eq!(slot.name, "read");
    assert_eq!(slot.arguments, "{\"a\":1}");
}

#[test]
fn a_resent_full_argument_string_replaces_the_partial_instead_of_doubling_it() {
    let mut partials: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    merge_tool_call(
        &mut partials,
        fragment(0, Some("call_1"), Some("read"), Some("{\"path\"")),
    );
    merge_tool_call(&mut partials, fragment(0, None, None, Some(":\"a.rs\"}")));
    merge_tool_call(
        &mut partials,
        fragment(0, Some("call_1"), None, Some("{\"path\":\"a.rs\"}")),
    );
    assert_eq!(partials[&0].arguments, "{\"path\":\"a.rs\"}");
}

#[test]
fn a_reused_index_with_a_different_id_routes_to_a_fresh_slot() {
    let mut partials: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    merge_tool_call(
        &mut partials,
        fragment(0, Some("call_1"), Some("read"), Some("{\"a\":1}")),
    );
    merge_tool_call(
        &mut partials,
        fragment(0, Some("call_2"), Some("write"), Some("{\"b\":2}")),
    );
    assert_eq!(
        partials.len(),
        2,
        "reused index must not splice two distinct calls"
    );
    let by_id: std::collections::BTreeMap<&str, &PartialToolCall> =
        partials.values().map(|p| (p.id.as_str(), p)).collect();
    let first = by_id["call_1"];
    let second = by_id["call_2"];
    assert_eq!(first.name, "read");
    assert_eq!(first.arguments, "{\"a\":1}");
    assert_eq!(second.name, "write");
    assert_eq!(second.arguments, "{\"b\":2}");
}

#[test]
fn a_reused_index_with_only_a_different_name_routes_to_a_fresh_slot() {
    // Some providers never echo the id back in fragments; the name is the only
    // identity we get, so it alone has to be enough to detect a collision.
    let mut partials: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    merge_tool_call(
        &mut partials,
        fragment(0, None, Some("read"), Some("{\"a\":1}")),
    );
    merge_tool_call(
        &mut partials,
        fragment(0, None, Some("write"), Some("{\"b\":2}")),
    );
    assert_eq!(partials.len(), 2);
    let names: Vec<&str> = partials.values().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"read"));
    assert!(names.contains(&"write"));
}

#[test]
fn format_api_error_reads_fastapi_detail_shapes() {
    let body = r#"{"detail":"The 'stealth/ox-alpha' model is not supported when using Codex with a ChatGPT account."}"#;
    assert_eq!(
        format_api_error(StatusCode::BAD_REQUEST, body),
        "bad request (400): The 'stealth/ox-alpha' model is not supported when using Codex with a ChatGPT account."
    );
    let body = r#"{"detail":[{"loc":["body","model"],"msg":"field required"}]}"#;
    assert_eq!(
        format_api_error(StatusCode::BAD_REQUEST, body),
        "bad request (400): field required"
    );
}

#[test]
fn format_api_error_reads_a_bare_error_string() {
    let body = r#"{"error":"model \"qwen3\" not found, try pulling it first"}"#;
    assert_eq!(
        format_api_error(StatusCode::NOT_FOUND, body),
        "model or endpoint not found (404): model \"qwen3\" not found, try pulling it first"
    );
}

#[tokio::test]
async fn images_become_descriptions_when_the_model_takes_no_images() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/models"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{ "id": "mock-model", "architecture": { "input_modalities": ["text"] } }]
            })),
        )
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "a red square" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        )
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    assert!(!client.supports_images().await);
    let mut messages = vec![serde_json::json!({
        "role": "user",
        "content": [
            { "type": "text", "text": "what is this" },
            { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAA" } }
        ]
    })];
    assert!(!client.settle_images(&mut messages).await);
    let content = messages[0]["content"].as_array().unwrap();
    assert!(
        content
            .iter()
            .all(|p| p["type"].as_str() != Some("image_url"))
    );
    assert!(content.iter().any(|p| {
        p["text"]
            .as_str()
            .is_some_and(|t| t.contains("a red square"))
    }));
}

#[tokio::test]
async fn images_past_the_caption_cap_are_marked_omitted() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "a shape" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        )
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    let urls: Vec<String> = (0..6)
        .map(|i| format!("data:image/png;base64,{i}"))
        .collect();
    let descriptions = client.describe_all(&urls).await.unwrap();
    assert_eq!(descriptions.len(), 6);
    assert!(descriptions[3].contains("a shape"));
    assert_eq!(descriptions[4], IMAGE_OMITTED);
    assert_eq!(descriptions[5], IMAGE_OMITTED);
}

#[tokio::test]
async fn a_failed_description_leaves_the_images_in_place() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/models"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{ "id": "mock-model", "architecture": { "input_modalities": ["text"] } }]
            })),
        )
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(401).set_body_string("no access"))
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    let mut messages = vec![serde_json::json!({
        "role": "user",
        "content": [
            { "type": "text", "text": "what is this" },
            { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAA" } }
        ]
    })];
    // The vision model is unreachable, so nothing replaces the image: the
    // provider gets it and decides, instead of reading an omission note.
    assert!(client.settle_images(&mut messages).await);
    let content = messages[0]["content"].as_array().unwrap();
    assert!(
        content
            .iter()
            .any(|p| p["type"].as_str() == Some("image_url"))
    );
}

#[tokio::test]
async fn a_rejected_image_is_described_instead_of_dropped() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/models"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{ "id": "mock-model", "architecture": { "input_modalities": ["text", "image"] } }]
            })),
        )
        .mount(&server)
        .await;
    // The caption call names the vision model; the retried turn carries the
    // caption text; everything else is the rejected first attempt.
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .and(wiremock::matchers::body_string_contains(
            r#""model":"openai/gpt-4o-mini""#,
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "a red square" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .and(wiremock::matchers::body_string_contains(
            "image: a red square",
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "done" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": { "message": "image input is not supported for this model" }
            })),
        )
        .with_priority(3)
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    let message = client
        .complete_tools_with(
            "mock-model",
            vec![serde_json::json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "what is this" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAA" } }
                ]
            })],
            Vec::new(),
            0.0,
        )
        .await
        .expect("turn succeeds");
    assert_eq!(message.content.unwrap_or_default(), "done");
}

#[tokio::test]
async fn a_refused_max_tokens_is_resent_as_max_completion_tokens_once_per_model() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/models"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "data": [{ "id": "mock-model" }] })),
        )
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .and(|req: &wiremock::Request| {
            let body: serde_json::Value = req.body_json().unwrap_or_default();
            body.get("max_tokens").is_none() && body.get("max_completion_tokens").is_some()
        })
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "done" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        )
        .with_priority(1)
        .expect(2)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": { "message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead." }
            })),
        )
        .with_priority(2)
        .expect(1)
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model").with_max_tokens(Some(4_000));
    for _ in 0..2 {
        let message = client
            .complete_tools_with(
                "mock-model",
                vec![serde_json::json!({ "role": "user", "content": "hi" })],
                Vec::new(),
                0.0,
            )
            .await
            .expect("turn succeeds");
        assert_eq!(message.content.unwrap_or_default(), "done");
    }
}

fn client_knowing(window: Option<u32>) -> AiClient {
    let client = AiClient::new("https://example.test/v1", "test-key", "test-model");
    client
        .info
        .set(Some(ModelInfo {
            id: "test-model".to_string(),
            takes_images: None,
            context_window: window,
        }))
        .unwrap();
    client
}

#[tokio::test]
async fn the_output_cap_shrinks_to_what_the_context_window_leaves() {
    let client = client_knowing(Some(24_000));
    // ~16k tokens of prompt against a 24k window: the default no longer fits.
    let budget = client.output_budget(64_000).await;
    assert_eq!(budget, Some(24_000 - 16_000 - 512));
    // A short prompt leaves room for whatever was asked for.
    assert_eq!(client.output_budget(4_000).await, client.max_tokens);
}

#[tokio::test]
async fn a_prompt_that_fills_the_window_still_asks_for_an_answer_worth_reading() {
    let client = client_knowing(Some(24_000));
    assert_eq!(client.output_budget(200_000).await, Some(MIN_OUTPUT_TOKENS));
}

#[tokio::test]
async fn an_endpoint_that_declares_no_window_keeps_the_configured_cap() {
    let client = client_knowing(None);
    assert_eq!(client.output_budget(200_000).await, client.max_tokens);
}

/// Serve `part one ` (cut by `finish_reason: "length"`) once, then `part two`
/// for the continuation request. Mock A answers exactly once (`up_to_n_times`),
/// so the follow-up request falls through to mock B.
#[tokio::test]
async fn a_length_truncated_reply_is_continued_rather_than_cut() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "part one " },
                    "finish_reason": "length"
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 50 }
            })),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "part two" },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 12, "completion_tokens": 40 }
            })),
        )
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    let out = client.complete("sys", "user", 0.7).await.unwrap();
    assert_eq!(out, "part one part two");
}

#[tokio::test]
async fn a_reply_that_never_finishes_stops_after_the_continuation_cap() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "x" },
                    "finish_reason": "length"
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 50 }
            })),
        )
        .mount(&server)
        .await;

    let client = AiClient::new(server.uri(), "test-key", "mock-model");
    let out = client.complete("sys", "user", 0.7).await.unwrap();
    // MAX_CONTINUATION_PASSES (=3) continuations on top of the first call.
    assert_eq!(out, "xxxx");
}
