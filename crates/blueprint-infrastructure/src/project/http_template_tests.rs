use std::{fs, time::Duration};

use anyhow::{Context, Result};

use crate::{
    graph::{Graph, HttpAction, HttpMethod, Kind, Link, Pin},
    project::{self, CargoProject, ProjectKind, RunEvent},
};

#[test]
fn bp00_run_reference_projects() -> Result<()> {
    let fixtures = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("tests/fixtures/bp00");
    let temp = tempfile::tempdir()?;
    for name in ["discount", "handlers", "http-health"] {
        let fixture = fixtures.join(name);
        let root = project::export_cargo_project(&fixture, temp.path())?;
        let mut command = project::cargo_command(&root);
        command.arg("run").arg("--quiet");
        let started = std::time::Instant::now();
        if name != "http-health" {
            let output = command.output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout)?.replace("\r\n", "\n"),
                fs::read_to_string(fixture.join("expected.txt"))?.replace("\r\n", "\n"),
                "{name}"
            );
        } else {
            // Only the exported copy may be changed. Let the OS choose a free port.
            let path = root.join("src/main.rs");
            let source = fs::read_to_string(&path)?;
            assert_eq!(source.matches("127.0.0.1:3000").count(), 1);
            fs::write(&path, source.replace("127.0.0.1:3000", "127.0.0.1:0"))?;
            let job = project::run_cargo(command, root, None, ())?;
            let address = wait_for_server(&job)?;
            let cases: Vec<serde_json::Value> =
                serde_json::from_slice(&fs::read(fixture.join("expected.json"))?)?;
            assert_eq!(cases.len(), 3);
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()?;
            for case in cases {
                let url = format!("http://{address}{}", case["path"].as_str().context("path")?);
                let response = match case["method"].as_str() {
                    Some("GET") => client.get(url),
                    Some("POST") => client.post(url).json(&case["input"]),
                    _ => anyhow::bail!("Unsupported fixture method"),
                }
                .send()?;
                assert_eq!(case["status"], response.status().as_u16());
                if let Some(body) = case.get("body") {
                    assert_eq!(&response.json::<serde_json::Value>()?, body);
                }
            }
            job.stop()?;
            wait_for_stop(&job)?;
        }
        println!("{name}: Cargo + execution {:?}", started.elapsed());
    }
    Ok(())
}

#[test]
fn http_template_serves_health_and_post_json_and_stops() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let manifest =
        project::artifacts::create_cargo_project(temporary.path(), "http-test", ProjectKind::HttpApi)?;
    let root = manifest.parent().context("Project directory")?;
    let project = CargoProject::open(&manifest)?;
    assert!(project.packages[0].is_http_api());
    let ordinary =
        project::artifacts::create_cargo_project(temporary.path(), "ordinary", ProjectKind::Binary)?;
    assert!(!CargoProject::open(&ordinary)?.packages[0].is_http_api());

    let mut main = Graph::http_main()?;
    let create_server = main
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::HttpAction(HttpAction::CreateServer))
        .map(|(id, _)| *id)
        .context("Create server node")?;
    let startup = main
        .links
        .iter()
        .find(|link| link.from.node == crate::graph::NodeId(0) && link.to.node == create_server)
        .copied()
        .context("Startup link")?;
    main.links.retain(|link| *link != startup);
    let background_task = main.add(Kind::RustStatement, [80.0, 300.0])?;
    main.nodes
        .get_mut(&background_task)
        .context("Background task node")?
        .value = "let _task_id = crate::tasks::spawn_service_task(|token| async move { let _token = token; std::future::pending::<Result<(), String>>().await }).expect(\"start background task\");".into();
    main.connect(Link {
        from: Pin {
            node: crate::graph::NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: background_task,
            slot: 0,
        },
    })?;
    main.connect(Link {
        from: Pin {
            node: background_task,
            slot: 0,
        },
        to: startup.to,
    })?;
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
    super::http_template::write_function(&root.join("src"), "main", main)?;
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
    super::http_template::write_function(&root.join("src"), "health", health)?;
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
    super::install_runtime_modules(root, "main.rs", true)?;

    let exported = project::export_cargo_project(root, temporary.path())?;
    let mut command = project::cargo_command(&exported);
    command.arg("run");
    let job = project::run_cargo(command, exported, None, ())?;
    let address = wait_for_server(&job)?;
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
    let shutdown_output = wait_for_stop(&job)?;
    assert!(
        shutdown_output.contains("Background tasks remaining after shutdown: 0"),
        "HTTP Stop did not gracefully drain service tasks:\n{shutdown_output}"
    );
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

fn wait_for_server(job: &project::RunJob) -> Result<String> {
    loop {
        match job.events.recv_timeout(Duration::from_secs(180))? {
            RunEvent::Output(line) => {
                print!("{line}");
                if let Some((_, address)) = line.split_once("Listening on http://") {
                    return Ok(address.trim().to_owned());
                }
            }
            RunEvent::Finished(result) => {
                anyhow::bail!("Server exited before readiness: {}", result?)
            }
            RunEvent::Problem(_) => {}
            RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
        }
    }
}

fn wait_for_stop(job: &project::RunJob) -> Result<String> {
    let mut output = String::new();
    loop {
        match job.events.recv_timeout(Duration::from_secs(15))? {
            RunEvent::Output(line) => output.push_str(&line),
            RunEvent::Problem(problem) => anyhow::bail!(
                "Unexpected problem while stopping the HTTP service: {}",
                problem.message
            ),
            RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
            RunEvent::Finished(result) => {
                assert_eq!(result?, "Stopped");
                return Ok(output);
            }
        }
    }
}
