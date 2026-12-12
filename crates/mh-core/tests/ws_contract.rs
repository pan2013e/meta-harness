use mh_core::WsEvent;
use serde_json::Value;
use std::collections::BTreeSet;

#[test]
fn websocket_contract() {
    let file = include_str!("../../../web/src/types/wsContract.fixture.ts");
    let json = file
        .split_once("export const contract = ")
        .unwrap()
        .1
        .split_once(" satisfies ")
        .unwrap()
        .0;
    let contract: Value = serde_json::from_str(json).unwrap();
    let expected = contract["names"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let domain = include_str!("../src/domain.rs");
    let variants = domain
        .split_once("pub enum WsEvent {")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let names = variants
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix(r#"#[serde(rename = ""#)?
                .split_once('"')
                .map(|(name, _)| name)
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(names, expected);
    // Every variant must have an explicit wire name, including unit variants.
    assert_eq!(
        names.len(),
        variants
            .lines()
            .filter(|line| line
                .strip_prefix("    ")
                .is_some_and(|s| s.starts_with(char::is_uppercase)))
            .count()
    );
    for sample in contract["events"].as_array().unwrap() {
        let event: WsEvent = serde_json::from_value(sample.clone()).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap(), *sample);
    }
}
