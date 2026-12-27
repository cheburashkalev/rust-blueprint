use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::{
    compiler,
    dependencies::CargoSetup,
    extension::{Description, Reply, Request},
    graph::Graph,
};

#[derive(Default)]
pub struct Plugins {
    pub items: Vec<Plugin>,
    code: RefCell<Cache<compiler::Compilation>>,
    setup: RefCell<Cache<CargoSetup>>,
}

type Cache<T> = Option<(Graph, Result<T, String>)>;

pub struct Plugin {
    pub path: PathBuf,
    pub call: fn(&Path, Request) -> Result<Reply>,
    pub description: Description,
    pub enabled: bool,
}

impl Plugins {
    pub fn enabled(&self) -> impl Iterator<Item = &Plugin> {
        self.items.iter().filter(|plugin| plugin.enabled)
    }

    pub fn node_descriptions(
        &self,
    ) -> impl Iterator<Item = (&str, &crate::extension::NodeDescription)> {
        static HTTP: std::sync::OnceLock<Description> = std::sync::OnceLock::new();
        let builtin = HTTP.get_or_init(crate::http_api::describe);
        std::iter::once(builtin)
            .chain(self.enabled().map(|plugin| &plugin.description))
            .flat_map(|description| {
                description
                    .nodes
                    .iter()
                    .map(move |node| (description.group.as_str(), node))
            })
    }

    pub fn invalidate(&mut self) {
        *self.code.get_mut() = None;
        *self.setup.get_mut() = None;
    }

    fn for_graph(&self, graph: &Graph) -> Result<Option<&Plugin>> {
        let Some(id) = graph.plugin_id() else {
            return Ok(None);
        };
        let plugin = self
            .enabled()
            .find(|plugin| plugin.description.id == id)
            .with_context(|| format!("Install and enable the {id} plugin for this graph"))?;
        Ok(Some(plugin))
    }

    pub fn compile(&self, graph: &Graph) -> Result<String> {
        self.compile_mapped(graph).map(|compiled| compiled.code)
    }

    pub fn compile_mapped(&self, graph: &Graph) -> Result<compiler::Compilation> {
        cached(&self.code, graph, || {
            if graph.plugin_id() == Some("http") {
                return compiler::generate_mapped(
                    graph,
                    Some(&crate::http_api::compiler::HttpCompiler),
                );
            }
            let Some(plugin) = self.for_graph(graph)? else {
                return compiler::generate_mapped(graph, None);
            };
            if let Ok(Reply::Compilation(compiled)) =
                (plugin.call)(&plugin.path, Request::CompileMapped(graph.clone()))
            {
                return Ok(compiled);
            }
            match (plugin.call)(&plugin.path, Request::Compile(graph.clone()))? {
                Reply::Code(code) => Ok(compiler::Compilation {
                    code,
                    nodes: Default::default(),
                }),
                _ => anyhow::bail!("Plugin did not return Rust source"),
            }
        })
    }

    pub fn setup(&self, graph: &Graph) -> Result<CargoSetup> {
        cached(&self.setup, graph, || {
            if graph.plugin_id() == Some("http") || graph.uses_json_values() {
                return crate::http_api::dependencies::setup_for(graph);
            }
            let Some(plugin) = self.for_graph(graph)? else {
                return Ok(graph.cargo.clone());
            };
            match (plugin.call)(&plugin.path, Request::Dependencies(graph.clone()))? {
                Reply::Dependencies(setup) => Ok(setup),
                _ => anyhow::bail!("Plugin did not return dependencies"),
            }
        })
    }

    pub fn migrate(&self, mut graph: Graph) -> Result<Graph> {
        if graph.plugin_id() == Some("http") {
            crate::http_api::graph::migrate_http(&mut graph)?;
            return Ok(graph);
        }
        let Some(plugin) = self.for_graph(&graph)? else {
            return Ok(graph);
        };
        match (plugin.call)(&plugin.path, Request::Migrate(graph))? {
            Reply::Graph(graph) => Ok(graph),
            _ => anyhow::bail!("Plugin did not return a migrated graph"),
        }
    }
}

impl Plugin {
    pub fn sample(&self) -> Result<Graph> {
        match (self.call)(&self.path, Request::Sample)? {
            Reply::Graph(graph) => Ok(graph),
            _ => anyhow::bail!("Plugin did not return a sample graph"),
        }
    }
}

fn cached<T: Clone>(
    cache: &RefCell<Cache<T>>,
    graph: &Graph,
    compute: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let mut cache = cache.borrow_mut();
    if cache.as_ref().is_none_or(|(old, _)| old != graph) {
        *cache = Some((
            graph.clone(),
            compute().map_err(|error| format!("{error:#}")),
        ));
    }
    cache
        .as_ref()
        .context("Missing cached plugin result")?
        .1
        .clone()
        .map_err(anyhow::Error::msg)
}
