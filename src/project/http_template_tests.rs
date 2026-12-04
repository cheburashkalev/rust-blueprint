use std::{fs, time::Duration};

use anyhow::{Context, Result};

use crate::{
    graph::{Graph, HttpAction, HttpMethod, Kind, Link, Pin},
    project::{self, CargoProject, ProjectKind, RunEvent},
};

#[test]
fn http_template_serves_health_and_post_json_and_stops() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let manifest =
        project::create_cargo_project(temporary.path(), "http-test", ProjectKind::HttpApi)?;
    let root = manifest.parent().context("Project directory")?;
    let project = CargoProject::open(&manifest)?;
    assert!(project.packages[0].is_http_api());
    let ordinary =
        project::create_cargo_project(temporary.path(), "ordinary", ProjectKind::Binary)?;
    assert!(!CargoProject::open(&ordinary)?.packages[0].is_http_api());

    let mut main = Graph::http_main()?;
    let serve = main
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::HttpAction(HttpAction::Serve))
        .map(|(id, _)| *id)
        .context("Serve node")?;
    main.nodes.get_mut(&serve).context("Serve node")?.value = "127.0.0.1:0".into();
    let route = main.add(
        Kind::HttpAction(HttpAction::AddRoute(HttpMethod::Post)),
        [600.0, 0.0],
    )?;
    let node = main.nodes.get_mut(&route).context("POST route")?;
    node.value = "/echo".into();
    node.http_handler = "echo::echo".into();
    let incoming = main
        .links
        .iter()
        .filter(|link| link.to.node == serve)
        .cloned()
        .collect::<Vec<_>>();
    main.links.retain(|link| link.to.node != serve);
    for link in incoming {
        main.connect(Link {
            from: link.from,
            to: Pin {
                node: route,
                slot: link.to.slot,
            },
        })?;
    }
    for slot in [0, 1] {
        main.connect(Link {
            from: Pin { node: route, slot },
            to: Pin { node: serve, slot },
        })?;
    }
    super::write_function(&root.join("src"), "main", main)?;
    let mut health = Graph::http_health()?;
    let response = *health
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.kind, Kind::HttpAction(HttpAction::Respond(_))))
        .context("Missing HTTP response")?
        .0;
    let body = Pin {
        node: response,
        slot: 1,
    };
    let object = health
        .links
        .iter()
        .find(|link| link.to == body)
        .context("Missing JSON body")?
        .from;
    let set = health.add(Kind::JsonOp(crate::graph::JsonOp::Set), [650., 300.])?;
    health.nodes.get_mut(&set).context("Set Field")?.value = "revision".into();
    let revision = health.add(Kind::Integer, [400., 400.])?;
    health.nodes.get_mut(&revision).context("Integer")?.value = "2".into();
    health.connect(Link {
        from: object,
        to: Pin { node: set, slot: 0 },
    })?;
    health.connect(Link {
        from: Pin {
            node: revision,
            slot: 0,
        },
        to: Pin { node: set, slot: 2 },
    })?;
    health.connect(Link {
        from: Pin { node: set, slot: 0 },
        to: body,
    })?;
    super::write_function(&root.join("src"), "health", health)?;
    let main_path = root.join("src/main.rs");
    fs::write(
        &main_path,
        format!("mod echo;\n{}", fs::read_to_string(&main_path)?),
    )?;
    fs::write(
        root.join("src/echo.rs"),
        format!(
            "pub async fn echo(body: String) -> axum::response::Response {{\n{}}}\n",
            crate::compiler::generate_body(&Graph::http_echo()?)?
        ),
    )?;

    let exported = project::export_cargo_project(root, temporary.path())?;
    let mut command = project::cargo_command(&exported);
    command.arg("run");
    let job = project::run_cargo(command, exported, None, ())?;
    let address = loop {
        match job.events.recv_timeout(Duration::from_secs(180))? {
            RunEvent::Output(line) => {
                print!("{line}");
                if let Some((_, address)) = line.split_once("Listening on http://") {
                    break address.trim().to_owned();
                }
            }
            RunEvent::Finished(result) => {
                anyhow::bail!("Server exited before readiness: {}", result?)
            }
            RunEvent::Problem(_) => {}
        }
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let health = client.get(format!("http://{address}/health")).send()?;
    assert_eq!(health.status(), 200);
    assert_eq!(
        health.json::<serde_json::Value>()?,
        serde_json::json!({"status": "ok", "revision": 2})
    );
    let invalid = client
        .post(format!("http://{address}/echo"))
        .body("not-json")
        .send()?;
    assert_eq!(invalid.status(), 400);
    for body in [
        serde_json::json!({"message": 1, "count": 2, "enabled": true}),
        serde_json::json!({"message": "x", "count": "two", "enabled": true}),
        serde_json::json!({"message": "x", "count": 2, "enabled": "true"}),
        serde_json::json!({"message": "x"}),
    ] {
        let invalid = client
            .post(format!("http://{address}/echo"))
            .json(&body)
            .send()?;
        assert_eq!(invalid.status(), 400, "{body}");
    }
    std::thread::scope(|scope| -> Result<()> {
        let jobs = (0..8).map(|index| {
            let client = &client;
            let address = &address;
            scope.spawn(move || -> Result<()> {
                let response = client.post(format!("http://{address}/echo")).json(&serde_json::json!({"message": format!("request-{index}"), "count": index, "enabled": index % 2 == 0})).send()?;
                assert_eq!(response.status(), 200);
                assert_eq!(response.json::<serde_json::Value>()?, serde_json::json!({"message": format!("request-{index}"), "count": index, "enabled": index % 2 == 0}));
                Ok(())
            })
        }).collect::<Vec<_>>();
        for job in jobs {
            job.join()
                .map_err(|_| anyhow::anyhow!("HTTP request thread panicked"))??;
        }
        Ok(())
    })?;
    job.stop()?;
    loop {
        if let RunEvent::Finished(result) = job.events.recv_timeout(Duration::from_secs(15))? {
            assert_eq!(result?, "Stopped");
            break;
        }
    }
    assert!(
        client
            .get(format!("http://{address}/health"))
            .send()
            .is_err()
    );
    println!(
        "PASS health GET, invalid JSON 400, eight independent concurrent POST responses, RunJob Stop releases server"
    );
    Ok(())
}
