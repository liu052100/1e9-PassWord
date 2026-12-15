use rmcp::{model::CallToolRequestParams, transport::TokioChildProcess, ServiceExt};
use serde_json::{json, Value};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut cmd = tokio::process::Command::new(std::env::var("PW_BIN").unwrap());
    assert!(std::env::var("PW_PIPE_NAME").unwrap().contains("pw-it-"));
    cmd.arg("mcp").env("PW_AGENT_AUTOSTART", "0");
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(
        names,
        ["create", "get", "get_ref", "list", "run", "search", "totp", "update"]
    );
    let call = |name: &'static str, args: Value, denied: bool| {
        let client = &client;
        async move {
            let req =
                CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
            let r = client.call_tool(req).await.unwrap();
            assert_eq!(r.is_error.unwrap_or(false), denied, "{name}");
            let text = &r.content[0].as_text().unwrap().text;
            if name != "get" || denied {
                assert!(!text.contains("fixture-password") && !text.contains("fixture-token"));
            }
            if denied {
                assert!(text.contains("AI 可读"));
                println!("MCP {name} denied");
                return Value::Null;
            }
            println!("MCP {name} ok");
            serde_json::from_str(text).unwrap()
        }
    };
    for (tool, args) in [("list", json!({})), ("search", json!({"query":"ItLogin"}))] {
        let r = call(tool, args, false).await;
        assert!(r["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["title"] == "ItLogin"));
        let text = r.to_string();
        for forbidden in [
            "\"value\"",
            "\"urls\"",
            "\"notes\"",
            "\"tags\"",
            "fixture-user",
        ] {
            assert!(!text.contains(forbidden));
        }
    }
    let r = call("get_ref", json!({"item":"ItLogin","field":"密码"}), false).await;
    assert!(r["reference"] == "pw://个人/ItLogin/密码");
    call("get", json!({"target":"ItToken","field":"密钥"}), true).await;
    let r = call("get", json!({"target":"ItLogin","field":"密码"}), false).await;
    assert!(r["fields"][0]["value"] == "fixture-password");
    let r = call("totp", json!({"target":"ItLogin"}), false).await;
    let code = r["code"].as_str().unwrap();
    assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
    call("create", json!({"group":"个人","title":"McpNew","fields":[{"label":"用户名","value":"fixture-user"}]}), false).await;
    call(
        "update",
        json!({"item":"McpNew","title":"McpEdited"}),
        false,
    )
    .await;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let r = call("run", json!({"command":argv}), false).await;
    assert!(
        r["exit_code"] == 0
            && r["stdout"].as_str().unwrap().trim() == "***"
            && r["stderr"].as_str().unwrap().trim() == "***"
    );
    client.cancel().await.unwrap();
}
