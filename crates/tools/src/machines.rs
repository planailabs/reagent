//! The person's other machines that are connected now.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use reagent_machine::Remote;

use crate::app::App;

#[derive(Default)]
pub struct Machines(Mutex<HashMap<String, Arc<Remote>>>);

impl Machines {
    pub fn get(&self, name: &str) -> Option<Arc<Remote>> {
        self.0.lock().unwrap().get(name).filter(|r| r.alive()).cloned()
    }
}

impl App {
    /// A machine connected; an earlier connection of it ends (it came back before that was noticed).
    pub fn machine_connected(&self, r: Arc<Remote>) {
        tracing::info!(machine = %r.name, version = %r.hello.version, os = %r.hello.os, arch = %r.hello.arch, "machine connected");
        let name = r.name.clone();
        if let Some(old) = self.machines.0.lock().unwrap().insert(name.clone(), r) {
            old.stop.cancel();
        }
        self.emit_machine(&name);
    }

    /// Its connection ended (nothing changes when another one took its place).
    pub fn machine_gone(&self, r: &Arc<Remote>) {
        let mut all = self.machines.0.lock().unwrap();
        if all.get(&r.name).is_some_and(|now| Arc::ptr_eq(now, r)) {
            all.remove(&r.name);
            drop(all);
            tracing::info!(machine = %r.name, "machine disconnected");
            self.emit_machine(&r.name);
        }
    }

    /// Ends a machine's connection, if there is one.
    pub fn disconnect_machine(&self, name: &str) {
        if let Some(r) = self.machines.get(name) {
            r.stop.cancel();
        }
    }

    fn emit_machine(&self, name: &str) {
        let _ = self.events.send(serde_json::json!({"kind": "machine", "machine": name}));
    }
}
