use super::*;
use crate::graph::{ArgumentEdit, LocalBinding, Operator, RustAction};
use crate::project::{RunEvent, run_cargo};
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

struct Builder<'a> {
    graph: Graph,
    palette: &'a mut Editor,
    ctx: &'a egui::Context,
}

impl Builder<'_> {
    fn add(&mut self, label: &str, inputs: &[NodeId]) -> Result<NodeId> {
        let node = from_empty_palette(self.palette, self.ctx, label)?;
        let id = self.graph.add(node.kind, [0.0; 2])?;
        self.graph.nodes.insert(id, node);
        for (slot, &source) in inputs.iter().enumerate() {
            self.link(source, id, slot)?;
        }
        Ok(id)
    }
    fn link(&mut self, source: NodeId, target: NodeId, slot: usize) -> Result<()> {
        self.graph.connect(Link {
            from: Pin {
                node: source,
                slot: 0,
            },
            to: Pin { node: target, slot },
        })
    }
    fn call(&mut self, path: &str, inputs: &[NodeId]) -> Result<NodeId> {
        let method = path.starts_with('.');
        let id = self.add(
            if method {
                "Method result"
            } else {
                "Function call result"
            },
            &[],
        )?;
        self.graph
            .nodes
            .get_mut(&id)
            .and_then(|n| n.syntax.as_mut())
            .context("Missing call properties")?
            .set_call_path(path.trim_start_matches('.'));
        let first = usize::from(method);
        if inputs.len() == first {
            self.graph.edit_arguments(id, ArgumentEdit::Remove(first))?;
        }
        for (slot, &input) in inputs.iter().enumerate() {
            if slot > first {
                self.graph.edit_arguments(id, ArgumentEdit::Add)?;
            }
            self.link(input, id, slot)?;
        }
        Ok(id)
    }
    fn value(&mut self, label: &str, value: &str) -> Result<NodeId> {
        let id = self.add(label, &[])?;
        self.graph
            .nodes
            .get_mut(&id)
            .context("Missing value")?
            .value = value.into();
        Ok(id)
    }
    fn wait(&mut self, call: NodeId) -> Result<NodeId> {
        let wait = self.add(Operator::Await.label(), &[call])?;
        self.add(Operator::Try.label(), &[wait])
    }
}

#[test]
#[ignore = "compiles an Axum project and starts a local HTTP server"]
fn palette_server_survives_reopen_and_serves_health() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("src"))?;
    let path = dir.path().join("src/main.rs");
    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[package]
metadata.rust-blueprint.format=1
name = "blueprint-palette-server"
version = "0.1.0"
edition = "2024"
[dependencies]
axum = "0.8"
tokio = { version="1", features=["macros","rt-multi-thread","net"] }
"#,
    )?;
    let source = "async fn health() -> axum::Json<bool> { axum::Json(true) }\nfn main() {}\n";
    let functions = Functions::parse(source)?;
    let main = functions.items.last().context("missing main")?;
    let original = main.settings(source)?;
    let mut settings = original.clone();
    settings.tokio_main = true;
    settings.output = "Result<(), Box<dyn std::error::Error>>".into();
    fs::write(
        &path,
        main.replace_settings(source.into(), (&original, &settings))?,
    )?;
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.0);
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut editor = Editor::new(&creation);
    editor.open_rust_path(path.clone());
    let mut palette = Editor::new(&creation);
    let mut b = Builder {
        graph: Graph::empty(),
        palette: &mut palette,
        ctx: &ctx,
    };
    let start = NodeId(0);
    let router = b.call("axum::Router::new", &[])?;
    let handler = b.value("Rust path", "health")?;
    let get = b.call("axum::routing::get", &[handler])?;
    let route = b.value("Literal", "\"/health\"")?;
    let router = b.call(".route", &[router, route, get])?;
    let address = b.value("Literal", "\"127.0.0.1:0\"")?;
    let bind = b.call("tokio::net::TcpListener::bind", &[address])?;
    let listener = b.wait(bind)?;
    let set = b.add("let", &[start, listener])?;
    if let Some(LocalBinding::Named { name, .. }) = &mut b
        .graph
        .nodes
        .get_mut(&set)
        .context("Missing let")?
        .local_binding
    {
        *name = "listener".into();
    }
    let read = b.value("Variable", "listener")?;
    let addr = b.call(".local_addr", &[read])?;
    let addr = b.add(Operator::Try.label(), &[addr])?;
    let print = b.add("Print", &[set, addr])?;
    let server = b.call("axum::serve", &[read, router])?;
    let served = b.wait(server)?;
    let eval = b.add("Evaluate", &[print, served])?;
    b.graph
        .set_function_output(Some("Result<(), Box<dyn std::error::Error>>"))?;
    let end = b
        .graph
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.kind, Kind::RustAction(RustAction::FunctionReturn { .. })))
        .context("Missing return")?
        .0
        .to_owned();
    let unit = b.add("Unit · ()", &[])?;
    let ok = b.add("Ok", &[unit])?;
    b.link(eval, end, 0)?;
    b.link(ok, end, 1)?;
    editor.graph = b.graph;
    editor.canvas = crate::canvas::Canvas::arrange_imported(&mut editor.graph);
    editor.save_rust(false)?;
    let mut reopened = Editor::new(&creation);
    reopened.open_rust_path(path);
    assert_eq!(editor.graph, reopened.graph);

    let cargo = |subcommand| {
        let mut command = Command::new("cargo");
        command.current_dir(dir.path()).arg(subcommand);
        command
            .arg("--target-dir")
            .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/palette-server"));
        command
    };
    let check = cargo("check").output()?;
    anyhow::ensure!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let job = run_cargo(cargo("run"), dir.path().into(), None, ctx)?;
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut log = String::new();
    let address = loop {
        match job
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
        {
            RunEvent::Output(text) => log.push_str(&text),
            RunEvent::Finished(result) => anyhow::bail!("Server exited: {}\n{log}", result?),
            RunEvent::Problem(_) => continue,
        }
        if let Some(addr) = log
            .lines()
            .find_map(|line| line.trim().parse::<std::net::SocketAddr>().ok())
        {
            break addr;
        }
    };
    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?
        .get(format!("http://{address}/health"))
        .send()?
        .error_for_status()?;
    assert!(response.json::<bool>()?);
    job.stop()?;
    Ok(())
}
