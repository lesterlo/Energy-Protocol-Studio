//! Session-local SCL catalog. No device or profile operations are available here.
mod mapping;
mod parse;
mod xml;

use serde::Serialize;
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct Store(Mutex<Snapshot>);

#[derive(Clone, Default)]
pub struct Snapshot {
    pub generation: u64,
    pub selected: Option<usize>,
    pub catalog: Option<Arc<Catalog>>,
}

impl Store {
    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap().clone()
    }

    pub fn replace(&self, catalog: Catalog) {
        self.update(Some(Arc::new(catalog)));
    }

    pub fn unload(&self) {
        self.update(None);
    }

    fn update(&self, catalog: Option<Arc<Catalog>>) {
        let mut state = self.0.lock().unwrap();
        *state = Snapshot {
            generation: state.generation + 1,
            selected: None,
            catalog,
        };
    }

    pub fn select(&self, generation: u64, index: usize) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        if generation != state.generation
            || state
                .catalog
                .as_ref()
                .and_then(|c| c.access_points.get(index))
                .is_none()
        {
            return Err("SCL selection no longer available".into());
        }
        state.selected = Some(index);
        Ok(())
    }
}

impl Snapshot {
    pub fn access_point(&self) -> Option<&AccessPoint> {
        self.catalog.as_ref()?.access_points.get(self.selected?)
    }
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub access_points: Vec<AccessPoint>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Default)]
pub struct AccessPoint {
    pub ied: String,
    pub name: String,
    pub devices: Vec<String>,
    pub datasets: Vec<Dataset>,
    pub goose: Vec<Control>,
    pub reports: Vec<Report>,
    pub ambiguous: bool,
}

#[derive(Debug, Serialize)]
pub struct Dataset {
    pub reference: String,
    pub members: Vec<Member>,
    pub resolved: bool,
}

#[derive(Debug, Serialize)]
pub struct Member {
    pub label: String,
    pub resolved: bool,
}

#[derive(Debug, Serialize)]
pub struct Control {
    pub reference: String,
    pub dataset: String,
    pub conf_rev: Option<u32>,
    pub go_id: String,
    pub transport: Option<Transport>,
    pub problem: Option<String>,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct Transport {
    pub app_id: Option<u16>,
    pub mac: Option<[u8; 6]>,
    pub vlan: Option<u16>,
    pub priority: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub reference: String,
    pub dataset: String,
    pub conf_rev: Option<u32>,
    pub rpt_id: String,
    pub indexed: bool,
    pub max: u8,
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err("Choose a local SCL file".into());
        }
        let mut xml = String::new();
        File::open(path)
            .and_then(|f| f.take(xml::MAX_BYTES as u64 + 1).read_to_string(&mut xml))
            .map_err(|e| e.to_string())?;
        Self::parse(&xml)
    }

    pub fn parse(source: &str) -> Result<Self, String> {
        Ok(parse::catalog(&xml::read(source)?))
    }
}

#[cfg(test)]
mod tests;
