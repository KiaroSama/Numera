use super::{Duration, Map, hint_site, json};

pub(super) fn assert_html_snapshot(
    adapter: &mut numera_core::browser::adapter::Adapter,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut site = hint_site::HintSite::new()?;
    let origin = site.url("")?;
    assert_eq!(
        adapter.call(
            "navigate",
            Map::from_iter([("url".into(), site.url("/extract")?.into())]),
            Duration::from_secs(35),
        )?["navigated"],
        true,
    );
    let prepared = adapter.call(
        "evaluate",
        Map::from_iter([("expression".into(), r#"() => {
            document.body.innerHTML = '<main id="extraction-fixture"><p class="selected" data-snapshot-only="attribute">selected-value</p><span hidden>hidden-markup</span><pre id="snapshot-tail"></pre></main>';
            document.querySelector('#snapshot-tail').textContent = '🙂ع'.repeat(2048);
            return document.documentElement.outerHTML;
        }"#.into())]),
        Duration::from_secs(10),
    )?;
    let expected = prepared["value"]
        .as_str()
        .ok_or("Snapshot fixture HTML missing")?;
    let snapshot =
        |adapter: &mut numera_core::browser::adapter::Adapter, origin: &str, max: usize| {
            adapter.call(
                "html-snapshot",
                Map::from_iter([
                    ("origin".into(), origin.into()),
                    ("max_bytes".into(), max.into()),
                ]),
                Duration::from_secs(10),
            )
        };
    let full = snapshot(
        adapter,
        &origin,
        numera_core::integrations::worker_protocol::MAX_HTML,
    )?;
    assert_eq!(full["html"], expected);
    assert_eq!(full["truncated"], false);
    assert!(expected.starts_with("<html"));
    assert!(
        expected
            .contains(r#"<p class="selected" data-snapshot-only="attribute">selected-value</p>"#)
    );
    assert!(expected.contains("<span hidden"));
    assert!(expected.contains("hidden-markup"));
    // Cut inside a four-byte character as well as at small ASCII budgets.
    // The RPC must return HTML bytes, not an ARIA tree or a lossy UTF-8 prefix.
    let unicode = expected
        .find('🙂')
        .ok_or("Snapshot Unicode fixture missing")?;
    for max in [1, 128, unicode + 1] {
        let bounded = snapshot(adapter, &origin, max)?;
        let html = bounded["html"]
            .as_str()
            .ok_or("Bounded snapshot HTML missing")?;
        assert!(html.len() <= max);
        assert_eq!(html, &expected[..expected.floor_char_boundary(max)]);
        assert_eq!(bounded["truncated"], true);
    }
    let refused = snapshot(adapter, "https://outside-authorized-origin.invalid", 1024)?;
    assert_eq!(refused["failure_code"], "page_not_found");
    let listing = adapter.call("list-pages", Map::new(), Duration::from_secs(5))?;
    let pages = listing["pages"].as_array().ok_or("Missing owned pages")?;
    let reference = pages
        .iter()
        .find(|page| page["origin"] == origin && page["active"] == true)
        .and_then(|page| page["page_ref"].as_str())
        .ok_or("Missing active page ref for the fixture origin")?;
    let exact = adapter.call(
        "html-snapshot",
        Map::from_iter([
            ("origin".into(), json!(origin)),
            ("page_ref".into(), json!(reference)),
            ("max_bytes".into(), json!(128)),
        ]),
        Duration::from_secs(5),
    )?;
    assert_eq!(exact["page_ref"], reference);
    assert_eq!(
        exact["html"],
        &expected[..expected.floor_char_boundary(128)]
    );
    if let Some(other) = pages.iter().find(|page| page["origin"] != origin) {
        let denied = adapter.call(
            "html-snapshot",
            Map::from_iter([
                ("origin".into(), json!(origin)),
                ("page_ref".into(), other["page_ref"].clone()),
                ("max_bytes".into(), json!(128)),
            ]),
            Duration::from_secs(5),
        )?;
        assert_eq!(denied["failure_code"], "origin_denied");
        assert!(denied.get("html").is_none());
    }
    let stale = adapter.call(
        "html-snapshot",
        Map::from_iter([
            ("origin".into(), json!(origin)),
            (
                "page_ref".into(),
                json!("p-0-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            ),
            ("max_bytes".into(), json!(128)),
        ]),
        Duration::from_secs(5),
    )?;
    assert_eq!(stale["failure_code"], "page_stale");
    assert!(refused.get("html").is_none());
    let usable = adapter.call(
        "evaluate",
        Map::from_iter([(
            "expression".into(),
            "() => [location.origin, document.querySelector('p.selected').textContent]".into(),
        )]),
        Duration::from_secs(10),
    )?;
    assert_eq!(usable["value"], json!([origin, "selected-value"]));
    assert_eq!(snapshot(adapter, &origin, 128)?["truncated"], true);
    assert_eq!(
        adapter.call(
            "navigate",
            Map::from_iter([
                ("url".into(), site.url("/second")?.into()),
                ("new_page".into(), true.into()),
            ]),
            Duration::from_secs(10)
        )?["navigated"],
        true
    );
    assert_eq!(
        snapshot(adapter, &origin, 128)?["failure_code"],
        "page_ambiguous"
    );
    let selected_again = adapter.call(
        "html-snapshot",
        Map::from_iter([
            ("origin".into(), json!(origin)),
            ("page_ref".into(), json!(reference)),
            ("max_bytes".into(), json!(128)),
        ]),
        Duration::from_secs(5),
    )?;
    assert_eq!(selected_again["html"], exact["html"]);
    assert_eq!(
        adapter.call(
            "navigate",
            Map::from_iter([("url".into(), "about:blank".into())]),
            Duration::from_secs(10)
        )?["navigated"],
        true
    );
    site.finish()?;
    Ok(())
}
