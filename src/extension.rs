use serde::{Deserialize, Serialize};

use crate::{
    dependencies::CargoSetup,
    graph::{Graph, Kind},
};

pub const VERSION: u32 = 2;

#[derive(Clone, Serialize, Deserialize)]
pub struct Description {
    pub id: String,
    pub name: String,
    pub group: String,
    pub nodes: Vec<NodeDescription>,
    pub sample: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NodeDescription {
    pub kind: Kind,
    pub default_value: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Field {
    Choice {
        label: String,
        options: Vec<(String, Kind)>,
    },
    Text {
        label: String,
        multiline: bool,
    },
    Number {
        label: String,
        min: u16,
        max: u16,
        initial: u16,
    },
    Help(String),
    JsonFields,
}

#[derive(Deserialize, Serialize)]
pub enum Request {
    Describe,
    Compile(Graph),
    CompileMapped(Graph),
    Dependencies(Graph),
    Sample,
    Migrate(Graph),
}

#[derive(Deserialize, Serialize)]
pub enum Reply {
    Description(Description),
    Code(String),
    Compilation(crate::compiler::Compilation),
    Dependencies(CargoSetup),
    Graph(Graph),
    Error(String),
}

#[derive(Deserialize, Serialize)]
pub struct Message<T> {
    pub version: u32,
    pub payload: T,
}
