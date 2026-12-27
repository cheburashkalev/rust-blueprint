use anyhow::Result;
use semver::Version;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver},
    thread,
};
pub const PAGE_SIZE: usize = 24;
pub enum Request {
    Search { query: String, page: usize },
    Versions(String),
}

pub enum Reply {
    Search(SearchResults),
    Versions {
        name: String,
        versions: Vec<Release>,
    },
}

#[derive(Deserialize)]
pub struct SearchResults {
    pub crates: Vec<Package>,
    pub meta: SearchMeta,
}

#[derive(Deserialize)]
pub struct SearchMeta {
    pub total: usize,
}

#[derive(Deserialize)]
pub struct Package {
    pub id: String,
    pub description: Option<String>,
}

#[derive(Deserialize)]
pub struct Release {
    #[serde(rename = "num")]
    pub version: Version,
    pub yanked: bool,
    pub features: BTreeMap<String, Vec<String>>,
}

impl Request {
    pub fn spawn(self, fetch: fn(Request) -> Result<Reply>) -> Result<Receiver<Result<Reply>>> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("crates-io".into())
            .spawn(move || {
                let _ = tx.send(fetch(self));
            })?;
        Ok(rx)
    }
}
