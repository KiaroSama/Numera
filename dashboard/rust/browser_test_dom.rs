use super::*;

pub(super) fn node(selector: &str) -> Element {
    document()
        .query_selector(selector)
        .unwrap()
        .unwrap_or_else(|| {
            panic!(
                "missing {selector}; {}",
                document().get_element_by_id("root").unwrap().inner_html()
            )
        })
}
pub(super) fn exists(selector: &str) -> bool {
    document().query_selector(selector).unwrap().is_some()
}
pub(super) fn visible() -> String {
    document()
        .get_element_by_id("root")
        .unwrap()
        .text_content()
        .unwrap()
}
pub(super) async fn click(selector: &str) {
    node(selector).dyn_into::<HtmlElement>().unwrap().click();
    for _ in 0..3 {
        delay().await;
    }
}
pub(super) fn input(selector: &str, value: &str) {
    let target = node(selector);
    let select = target.dyn_ref::<HtmlSelectElement>();
    if let Some(input) = target.dyn_ref::<HtmlInputElement>() {
        input.set_value(value)
    } else if let Some(input) = target.dyn_ref::<HtmlTextAreaElement>() {
        input.set_value(value)
    } else if let Some(input) = select {
        input.set_value(value)
    }
    let event = web_sys::EventInit::new();
    event.set_bubbles(true);
    target
        .dispatch_event(
            &Event::new_with_event_init_dict(
                if select.is_some() { "change" } else { "input" },
                &event,
            )
            .unwrap(),
        )
        .unwrap();
}
pub(super) async fn open() {
    click("[data-action=edit][data-id=alpha]").await;
    until(|| exists(".ps-editor")).await;
}
pub(super) fn writes(h: &Harness) -> Vec<Recorded> {
    h.engine
        .borrow()
        .calls
        .iter()
        .filter(|c| c.method == "PUT" && c.path.starts_with("/api/profiles/"))
        .cloned()
        .collect()
}
