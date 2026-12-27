//! cargo test --release -p ur-gateway --test runtime_bench -- --ignored --nocapture
use std::{hint::black_box, time::Instant};
use ur_core::{
    ProviderAccountConfig, RoutingRule, RuleCondition, RuleMatchKind, RuleOperator, WireFormat,
};
use ur_providers::configured_model_providers;
use ur_routing::rules::{RouteContext, evaluate_rules};
use ur_translators::SseStreamTranslator;

fn measure(label: &str, repeats: usize, mut run: impl FnMut()) {
    run();
    let mut samples = [0.; 21];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..repeats {
            run();
        }
        *sample = start.elapsed().as_secs_f64() * 1e6 / repeats as f64;
    }
    samples.sort_by(f64::total_cmp);
    println!("{label}: {:.3} µs median", samples[10]);
}

#[test]
#[ignore = "manual performance measurements"]
fn runtime_paths() {
    let ctx = RouteContext {
        model: "openai/gpt-5-mini".into(),
        ..Default::default()
    };
    let rules = [RoutingRule {
        id: "coding".into(),
        name: "Coding".into(),
        enabled: true,
        priority: 1,
        match_kind: RuleMatchKind::Condition,
        conditions: vec![RuleCondition {
            field: "model".into(),
            operator: RuleOperator::Regex,
            value: r"^(openai|codex)/gpt-[0-9]+(-mini)?$".into(),
            case_insensitive: true,
        }],
        model_prefix: None,
        script: None,
        target: "openai/gpt-5-mini".into(),
        fallback_targets: vec![],
        rewrite_ops: vec![],
    }];
    measure("rule match", 100, || {
        black_box(evaluate_rules(&rules, black_box(&ctx)).unwrap());
    });
    for count in [187, 1000, 3000] {
        let account = ProviderAccountConfig {
            enabled: true,
            provider_id: "custom".into(),
            models: (0..count).map(|i| format!("family/model-{i:04}")).collect(),
            ..Default::default()
        };
        let accounts = [account.clone(), account];
        measure(&format!("2 accounts x {count} models"), 1, || {
            let result = configured_model_providers(black_box(&accounts), |_| None);
            assert_eq!(result[0].models.len(), count);
            black_box(result);
        });
    }
    for (len, chunk) in [
        (4096, 1024),
        (262144, 1024),
        (1048576, 1024),
        (1048576, 16384),
    ] {
        let data = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\r\n\r\n",
            "x".repeat(len)
        );
        measure(&format!("SSE {len} bytes / {chunk} chunks"), 1, || {
            let mut stream =
                SseStreamTranslator::new(WireFormat::OpenAiChat, WireFormat::OpenAiChat, "example");
            for bytes in data.as_bytes().chunks(chunk) {
                black_box(stream.feed_chunk(bytes).unwrap());
            }
            black_box(stream.finish());
            assert_eq!(stream.accumulated_text().len(), len);
        });
    }
}
