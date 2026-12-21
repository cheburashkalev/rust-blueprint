use super::*;

#[test]
#[ignore = "starts a loopback HTTP server and builds its Cargo project"]
fn generated_api_serves_requests_and_stops() -> Result<()> {
    let plugins = installed_plugin()?;
    let mut graph = crate::http_api::graph::api_demo()?;
    for node in graph
        .nodes
        .values_mut()
        .filter(|node| node.kind == crate::graph::Kind::HttpBind)
    {
        node.value = "0".into();
    }
    let disconnected = graph.add(
        crate::graph::Kind::HttpRoute(crate::graph::HttpMethod::Get),
        [0.0, 0.0],
    )?;
    graph
        .nodes
        .get_mut(&disconnected)
        .context("Missing unregistered route")?
        .value = "/unregistered".into();
    configure_json_echo(&mut graph)?;
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("original.blueprint");
    save(&graph, &source)?;
    let original = std::fs::read(&source)?;
    let manifest = migrate_http_project(&source, directory.path(), &plugins)?;
    let root = manifest.parent().context("Missing migration directory")?;
    assert_eq!(std::fs::read(&source)?, original);
    let mut handlers = 0;
    for entry in std::fs::read_dir(root.join("src"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "rs") {
            let sidecar = root.join("src/.rust-blueprint").join(format!(
                "{}.json",
                path.file_name()
                    .context("Missing filename")?
                    .to_string_lossy()
            ));
            if !sidecar.is_file() {
                continue;
            }
            let code = std::fs::read_to_string(&path)?;
            let functions = reverse::Functions::parse(&code)?;
            handlers += functions
                .items
                .iter()
                .filter(|function| function.name.starts_with("endpoint_"))
                .count();
            let views: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar)?)?;
            let saved: Graph = serde_json::from_value(views["views"][0]["graph"].clone())?;
            assert!(
                saved
                    .nodes
                    .values()
                    .any(|node| matches!(node.kind, crate::graph::Kind::HttpAction(_)))
            );
            assert_eq!(
                views["views"][0]["source"].as_str(),
                Some(&code[functions.items[0].item_range.clone()])
            );
            crate::compiler::generate_body_mapped(&saved)?;
        }
    }
    assert_eq!(handlers, 2);
    let main = root.join("src/main.rs");
    let main_source = std::fs::read_to_string(&main)?;
    let startup = "let listener =";
    anyhow::ensure!(
        main_source.contains(startup),
        "Missing generated listener startup"
    );
    let task_startup = "let _task_id = crate::tasks::spawn_service_task(|token| async move { let _token = token; std::future::pending::<Result<(), String>>().await }).expect(\"start service task\");\n    let listener =";
    std::fs::write(&main, main_source.replacen(startup, task_startup, 1))?;
    let mut command = cargo_command(root);
    command.arg("run").arg("--quiet");
    let job = run_cargo(command, root.to_owned(), None, ())?;
    let deadline = Instant::now() + Duration::from_secs(100);
    let mut console = String::new();
    let url = loop {
        let timeout = deadline.saturating_duration_since(Instant::now());
        match job
            .events
            .recv_timeout(timeout)
            .with_context(|| format!("HTTP server did not start\n{console}"))?
        {
            RunEvent::Output(text) => console.push_str(&text),
            RunEvent::Problem(problem) => anyhow::bail!(
                "Unexpected Cargo check diagnostic while running the server: {}",
                problem.message
            ),
            RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
            RunEvent::Finished(outcome) => {
                anyhow::bail!("Server exited: {}\n{console}", outcome?)
            }
        }
        if let Some(url) = console
            .lines()
            .find_map(|line| line.strip_prefix("Listening on "))
            && console.ends_with('\n')
        {
            break url.to_owned();
        }
    };
    let client = Client::builder().timeout(Duration::from_secs(3)).build()?;
    let health = client.get(format!("{url}/health")).send()?;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(
        health
            .headers()
            .get(CONTENT_TYPE)
            .context("Missing content type")?,
        "application/json"
    );
    assert_eq!(health.text()?, r#"{"ok":true}"#);
    let echo = client
        .post(format!("{url}/echo"))
        .json(&serde_json::json!({
            "message": "from the graph", "count": 7, "enabled": true, "extra": {"nested": 1}
        }))
        .send()?;
    assert_eq!(echo.status(), StatusCode::OK);
    let body: serde_json::Value = echo.json()?;
    assert_eq!(
        body,
        serde_json::json!({
            "text": "from the graph", "total": 7, "active": true, "metadata": {"nested": 1}
        })
    );
    for invalid in [
        "not JSON",
        "[]",
        r#"{"message":"ok","count":"7","enabled":true,"extra":null}"#,
    ] {
        assert_eq!(
            client
                .post(format!("{url}/echo"))
                .body(invalid)
                .send()?
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        client.get(format!("{url}/echo")).send()?.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        client.get(format!("{url}/unregistered")).send()?.status(),
        StatusCode::NOT_FOUND
    );

    job.stop()?;
    loop {
        match job.events.recv_timeout(Duration::from_secs(15))? {
            RunEvent::Output(text) => console.push_str(&text),
            RunEvent::Finished(outcome) => {
                assert_eq!(outcome?, "Stopped");
                assert!(
                    console.contains("Background tasks remaining after shutdown: 0"),
                    "HTTP stop did not drain migrated service tasks:\n{console}"
                );
                break;
            }
            RunEvent::Problem(problem) => {
                anyhow::bail!("Unexpected problem while stopping: {}", problem.message)
            }
            RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
        }
    }
    assert!(client.get(format!("{url}/health")).send().is_err());
    println!(
        "Migrated native function views reopen; original unchanged; GET health and POST typed JSON echo pass; invalid JSON=400, wrong method=405, unregistered route=404; stopped listener rejects connections."
    );
    Ok(())
}
