use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub fuel: u64,
    pub memory_mib: u64,
    pub seconds: u64,
    pub max_script_depth: usize,
    pub max_host_calls: usize,
    pub max_output_kib: usize,
    pub max_file_kib: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 2_000_000,
            memory_mib: 64,
            seconds: 10,
            max_script_depth: 5,
            max_host_calls: 256,
            max_output_kib: 256,
            max_file_kib: 1024,
        }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.fuel > 0, "limits.fuel 必须大于 0");
        ensure!(
            (1..=1024).contains(&self.memory_mib),
            "limits.memory_mib 必须为 1–1024"
        );
        ensure!(
            (1..=600).contains(&self.seconds),
            "limits.seconds 必须为 1–600"
        );
        ensure!(
            (1..=16).contains(&self.max_script_depth),
            "limits.max_script_depth 必须为 1–16"
        );
        ensure!(
            (1..=65535).contains(&self.max_host_calls),
            "limits.max_host_calls 必须为 1–65535"
        );
        ensure!(
            (1..=8192).contains(&self.max_output_kib),
            "limits.max_output_kib 必须为 1–8192"
        );
        ensure!(
            (1..=4096).contains(&self.max_file_kib),
            "limits.max_file_kib 必须为 1–4096"
        );
        Ok(())
    }
    pub fn file_bytes(self) -> usize {
        self.max_file_kib << 10
    }
    pub fn output_bytes(self) -> usize {
        self.max_output_kib << 10
    }
    pub fn memory_bytes(self) -> u64 {
        self.memory_mib << 20
    }
}

#[test]
fn partial_config_and_bounds() {
    use crate::ai::Config;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"limits":{"fuel":123}}"#).unwrap();
    let limits = Config::load(dir.path()).unwrap().limits;
    assert_eq!(limits.fuel, 123);
    assert_eq!(limits.file_bytes(), 1 << 20);
    for field in [
        "fuel",
        "memory_mib",
        "seconds",
        "max_script_depth",
        "max_host_calls",
        "max_output_kib",
        "max_file_kib",
        "unknown",
    ] {
        std::fs::write(&path, serde_json::json!({"limits":{(field):0}}).to_string()).unwrap();
        assert!(Config::load(dir.path()).is_err(), "{field}");
    }
}
