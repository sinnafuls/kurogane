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

fn ask(method: &str, input: Value, panel: &mut Panel) -> Value {
    let request = json!({
        "kind": "call", "method": method, "input": input, "server": null,
        "person": { "admin": false, "permissions": [] },
    });
    serde_json::from_slice(&answer(request.to_string().as_bytes(), panel)).expect("JSON")
}

#[test]
fn a_budget_left_empty_is_refused_and_no_limit_is_said() {
    let mut panel = Panel::default();
    let mut form = json!({
        "user_id": "u", "servers": "2", "memory": "", "cpu": "1.5", "disk": "20",
        "node_ids": ["n"], "group_ids": null,
    });
    let answered = ask("save", form.clone(), &mut panel);
    assert!(answered["ok"]["errors"]["memory"].is_string());
    assert!(panel.0.is_empty());

    form["memory_unlimited"] = true.into();
    ask("save", form, &mut panel);
    let budget = &panel.0[0]["budget"];
    assert_eq!(budget["memory_bytes"], Value::Null);
    assert_eq!(budget["cpu_percent"], 150);
    assert_eq!(budget["disk_bytes"], 20_i64 << 30);
    assert_eq!(budget["may_delete"], false);
}

#[test]
fn a_server_gets_what_was_typed_and_never_no_limit() {
    let mut panel = Panel::default();
    let form = json!({
        "name": "a", "template_id": "t", "node_id": "n", "key": "k",
        "memory": "0,5", "cpu": "-1", "disk": "1e30",
    });
    let answered = ask("create", form, &mut panel);
    let errors = answered["ok"]["errors"].as_object().expect("errors");
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["cpu", "disk"]);
    assert!(panel.0.is_empty());

    ask("resize", json!({ "id": "s", "memory": "0,5" }), &mut panel);
    assert_eq!(panel.0[0]["limits"], json!({ "memory_bytes": 1_i64 << 29 }));
}
