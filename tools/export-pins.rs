use rust_blueprint::graph::{Graph, HttpAction, HttpMethod, Kind, NODE_TEMPLATES, Node, OutputType, ResponseFormat, Signal};
use serde_json::{Value, json};

fn p_is_composite_type(s: &str) -> bool {
    (s.contains('<') || s.contains("::") || s.starts_with('&') || s.starts_with('('))
        && syn::parse_str::<syn::Type>(s).is_ok()
}

#[test]
fn export_pages_pin_schema() -> anyhow::Result<()> {
    let mut catalogue = Vec::new();
    for (group,kinds) in Kind::PALETTE {
        for &kind in kinds { catalogue.push((group,kind.name(),Node::palette(kind))); }
    }
    for action in [
        HttpAction::CreateServer,HttpAction::AddRoute(HttpMethod::Get),HttpAction::Serve,
        HttpAction::ReadJson,HttpAction::MakeJson,HttpAction::Respond(ResponseFormat::Json),
    ] {
        let kind=Kind::HttpAction(action);
        catalogue.push(("HTTP API",kind.name(),Node::new(kind)));
    }
    for t in NODE_TEMPLATES.as_ref().map_err(|e| anyhow::anyhow!("{e}"))? {
        catalogue.push((t.group,t.label,t.node.clone()));
    }
    let shape = catalogue.into_iter().map(|(group,title,node)| -> anyhow::Result<Value> {
        let mut graph=Graph::empty();
        let id=graph.place(node,[40.,60.])?;
        let node=&graph.nodes[&id];
        let ports = |out| -> anyhow::Result<Vec<Value>> {
            (0..node.pin_count(out)).map(|slot| {
                let (name,signal)=node.pin(slot,out).ok_or_else(|| anyhow::anyhow!("missing {title} port {slot}"))?;
                let rust_type=if out && signal!=Signal::Flow {OutputType::from_node(node,slot).map(|t| t.label).filter(|&t| {
                    let primitive = matches!(t,"bool"|"char"|"str"|"String"|"usize"|"isize"|"u8"|"u16"|"u32"|"u64"|"u128"|"i8"|"i16"|"i32"|"i64"|"i128"|"f32"|"f64");
                    t!=name || primitive || p_is_composite_type(t)
                })} else if !out {node.input_type(slot)} else {None};
                Ok(json!({"name":name,"signal":format!("{signal:?}"),"engineType":rust_type,
                    "default":if out {None}else{node.default_at(slot)}}))
            }).collect()
        };
        Ok(json!({"group":group,"title":title,"editorTitle":node.name(),"inputs":ports(false)?,"outputs":ports(true)?,
            "initialValue": if node.value.is_empty(){None}else{Some(&node.value)},
            "httpStatus":node.http_status,
            "variadic":node.syntax.as_ref().is_some_and(|s|s.variadic.is_some())}))
    }).collect::<anyhow::Result<Vec<_>>>()?;
    let dest=std::env::var_os("RBP_EXPORT_PATH").ok_or_else(||anyhow::anyhow!("missing RBP_EXPORT_PATH"))?;
    let commit=std::env::var("RBP_EXPORT_COMMIT")?;
    anyhow::ensure!(commit.len()==40 && commit.chars().all(|c|c.is_ascii_hexdigit()),"expected full commit SHA");
    let mut text=serde_json::to_string_pretty(&json!({"commit":commit,"nodes":shape}))?;
    text.push('\n');
    std::fs::write(dest,text)?;
    Ok(())
}
