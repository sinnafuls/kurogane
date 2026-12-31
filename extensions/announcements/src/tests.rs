use super::*;

/// Keeps what it was asked, and answers with `1`.
#[derive(Default)]
struct Panel(Vec<Value>);

impl Host for Panel {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        self.0.push(request);
        Ok(json!(1))
    }
}

fn ask(method: &str, input: Value, admin: bool, panel: &mut Panel) -> Value {
    let request = json!({
        "kind": "call", "method": method, "input": input, "server": null,
        "person": { "admin": admin, "permissions": [] },
    });
    serde_json::from_slice(&answer(request.to_string().as_bytes(), panel)).expect("JSON")
}

fn form() -> Value {
    json!({
        "audience": { "to": "all" }, "kind": "info", "title": "  Hello  ", "text": "**a**\nb",
        "from": "2030-01-01T10:00:00.000Z", "until": "2030-01-01T11:00:00.000Z", "notify": true,
    })
}

#[test]
fn a_new_and_a_changed_banner_reach_the_panel() {
    let mut panel = Panel::default();
    let answered = ask("save", form(), true, &mut panel);
    assert_eq!(answered, json!({ "ok": { "id": 1 } }));
    assert_eq!(panel.0[0]["call"], "banner.set");
    assert_eq!(panel.0[0]["title"], "Hello");
    assert_eq!(panel.0[0]["notify"], true);
    assert!(panel.0[0].get("id").is_none());

    let mut changed = form();
    changed["id"] = json!("abc");
    ask("save", changed, true, &mut panel);
    assert_eq!(panel.0[1]["id"], "abc");

    ask("remove", json!({ "id": "abc" }), true, &mut panel);
    assert_eq!(panel.0[2], json!({ "call": "banner.remove", "id": "abc" }));
}

#[test]
fn what_is_wrong_comes_back_by_field_and_nothing_is_stored() {
    let mut panel = Panel::default();
    let mut bad = form();
    bad["title"] = json!("   ");
    bad["text"] = json!("x".repeat(1001));
    bad["from"] = json!("");
    bad["until"] = json!("");
    let answered = ask("save", bad, true, &mut panel);
    let errors = answered["ok"]["errors"].as_object().expect("errors");
    assert_eq!(
        errors.keys().collect::<Vec<_>>(),
        ["from", "text", "title", "until"]
    );
    for title in ["x".repeat(101), "two\nlines".into()] {
        let mut bad = form();
        bad["title"] = json!(title);
        let answered = ask("save", bad, true, &mut panel);
        assert!(answered["ok"]["errors"]["title"].is_string(), "{answered}");
    }
    assert!(panel.0.is_empty());
}

#[test]
fn only_an_admin_without_a_server_is_answered() {
    let mut panel = Panel::default();
    assert!(ask("load", json!({}), false, &mut panel)["error"].is_string());
    let request = json!({
        "kind": "call", "method": "load", "server": { "id": "s" }, "person": { "admin": true },
    });
    let answered = answer(request.to_string().as_bytes(), &mut panel);
    assert!(answered.starts_with(br#"{"error""#));
    assert!(panel.0.is_empty());
}
