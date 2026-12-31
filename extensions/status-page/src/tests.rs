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

#[test]
fn only_an_admin_is_answered() {
    let mut panel = Panel::default();
    let answered = ask("load", json!({}), false, &mut panel);
    assert!(answered["error"].is_string());
    assert!(panel.0.is_empty());
}

#[test]
fn a_server_without_a_label_or_with_anothers_is_not_stored() {
    let mut panel = Panel::default();
    let choice = json!({ "servers": [
        { "id": "a", "label": "  " },
        { "id": "b", "label": "Lobby" },
        { "id": "c", "label": "lobby " },
    ] });
    let answered = ask("servers", choice, true, &mut panel);
    let errors = answered["ok"]["errors"].as_object().expect("errors");
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["a", "c"]);
    assert!(panel.0.is_empty());

    let choice = json!({ "servers": [{ "id": "a", "label": " Lobby " }] });
    ask("servers", choice, true, &mut panel);
    assert_eq!(
        panel.0[0]["servers"],
        json!([{ "id": "a", "label": "Lobby" }])
    );
}

#[test]
fn an_incident_needs_a_title_and_a_text() {
    let mut panel = Panel::default();
    let empty = json!({ "title": "", "state": "investigating", "text": " " });
    let answered = ask("incident", empty, true, &mut panel);
    assert!(answered["ok"]["errors"]["title"].is_string());
    assert!(answered["ok"]["errors"]["text"].is_string());
    assert!(panel.0.is_empty());

    let update = json!({ "id": "x", "title": "Down", "state": "resolved", "text": "Fixed." });
    ask("incident", update, true, &mut panel);
    assert_eq!(panel.0[0]["call"], "status.incident");
    assert_eq!(panel.0[0]["id"], "x");
}
