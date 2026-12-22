//! A store of devices.

use crag_crypto::PublicKey;
use crag_principal::server::{Device, DeviceStore, JoinGrant, StoreError};
use std::collections::HashMap;
use std::sync::Mutex;

/// A store as a server's database is one: what it keeps, it keeps as text.
#[derive(Default)]
pub struct Store(pub Mutex<Tables>);

#[derive(Default)]
pub struct Tables {
    pub grants: HashMap<[u8; 32], String>,
    pub devices: HashMap<PublicKey, String>,
    pub broken: bool,
}

impl Store {
    pub fn add_grant(&self, token: [u8; 32], grant: &JoinGrant) {
        let text = serde_json::to_string(grant).unwrap();
        self.0.lock().unwrap().grants.insert(token, text);
    }

    pub fn put_device(&self, device: &Device) {
        let text = serde_json::to_string(device).unwrap();
        self.0.lock().unwrap().devices.insert(device.key, text);
    }

    /// How many grants and devices there are.
    pub fn count(&self) -> (usize, usize) {
        let tables = self.0.lock().unwrap();
        (tables.grants.len(), tables.devices.len())
    }

    pub fn tables(&self) -> Result<std::sync::MutexGuard<'_, Tables>, String> {
        let tables = self.0.lock().unwrap();
        match tables.broken {
            true => Err("the disk is full".into()),
            false => Ok(tables),
        }
    }
}

impl DeviceStore for Store {
    fn grant(&self, token: &[u8; 32]) -> Result<Option<JoinGrant>, StoreError> {
        let tables = self.tables()?;
        let grant = tables.grants.get(token);
        Ok(grant.map(|text| serde_json::from_str(text).unwrap()))
    }

    fn enroll(&self, token: &[u8; 32], device: &Device) -> Result<bool, StoreError> {
        let mut tables = self.tables()?;
        let there = tables.devices.contains_key(&device.key);
        if there || tables.grants.remove(token).is_none() {
            return Ok(false);
        }
        let text = serde_json::to_string(device).unwrap();
        tables.devices.insert(device.key, text);
        Ok(true)
    }

    fn device(&self, key: &PublicKey) -> Result<Option<Device>, StoreError> {
        let tables = self.tables()?;
        let device = tables.devices.get(key);
        Ok(device.map(|text| serde_json::from_str(text).unwrap()))
    }
}
